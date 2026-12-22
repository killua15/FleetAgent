//! Announcing: a notification of Hangar goes to every enabled connection
//! that wants its kind of event, in the background, never more than once per
//! event and target in two minutes, and never breaking anything when a
//! service fails.

use super::{Message, Stored};
use crate::db::DbConnection;
use crate::notifications::Target;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, Runtime};

/// The same event for the same target isn't repeated within this.
pub const DEBOUNCE: Duration = Duration::from_secs(120);

static SENT: Mutex<Option<HashMap<(String, String), Instant>>> = Mutex::new(None);

pub fn footer(machine: &str) -> String {
    format!("Hangar · {machine}")
}

/// The chat category of a notification: its kind, or `factory` when its
/// target is the Factory's. `None`: not announced.
pub fn category(kind: &str, target: Option<&Target>) -> Option<&'static str> {
    if target.is_some_and(|t| t.kind == "factory") {
        return Some("factory");
    }
    super::CATEGORIES.iter().find(|c| **c == kind).copied()
}

/// Whether `(category, key)` may go now; remembers it if so.
pub fn first_in_a_while(sent: &mut HashMap<(String, String), Instant>, category: &str, key: &str, now: Instant) -> bool {
    let k = (category.to_string(), key.to_string());
    if sent.get(&k).is_some_and(|at| now.duration_since(*at) < DEBOUNCE) {
        return false;
    }
    sent.retain(|_, at| now.duration_since(*at) < DEBOUNCE);
    sent.insert(k, now);
    true
}

/// The connections a category goes to.
pub fn recipients(all: Vec<Stored>, category: &str) -> Vec<Stored> {
    all.into_iter().filter(|s| s.enabled && s.config.wants(category)).collect()
}

/// Announces one event. `key` tells targets apart for the debounce (the
/// title when there is no target).
pub fn announce<R: Runtime>(app: &AppHandle<R>, category: &str, title: &str, body: &str, key: Option<&str>) {
    let Some(db) = app.try_state::<DbConnection>() else { return };
    let targets = match db.0.lock().map_err(|e| e.to_string()).and_then(|conn| super::stored(&conn)) {
        Ok(all) => recipients(all, category),
        // No table (a test database) or no lock: nothing to announce to.
        Err(_) => return,
    };
    if targets.is_empty() {
        return;
    }
    let key = key.unwrap_or(title).to_string();
    let fresh = {
        let mut guard = SENT.lock().unwrap_or_else(|e| e.into_inner());
        first_in_a_while(guard.get_or_insert_with(HashMap::new), category, &key, Instant::now())
    };
    if !fresh {
        return;
    }
    let msg = Message { title: title.to_string(), body: body.to_string(), footer: footer(&crate::bridge::session::machine_name(&db)) };
    std::thread::spawn(move || {
        for s in targets {
            let secret = match crate::credential_vault::get(&s.credential_ref) {
                Ok(secret) => secret,
                Err(_) => {
                    log::warn!("chat: {} has no secret in the keychain any more", s.label);
                    continue;
                }
            };
            if let Err(e) = super::send(&s.kind, &s.config, &secret, &msg) {
                log::warn!("chat: couldn't announce on {} — {e}", s.label);
            }
        }
    });
}

/// From `notifications::record`.
pub fn announce_notification<R: Runtime>(app: &AppHandle<R>, kind: &str, title: &str, body: &str, target: Option<&Target>) {
    let Some(category) = category(kind, target) else { return };
    let key = target.map(|t| format!("{}:{}", t.kind, t.id.clone().unwrap_or_default()));
    announce(app, category, title, body, key.as_deref());
}
