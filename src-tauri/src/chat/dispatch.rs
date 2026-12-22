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
    // An agent's question or a decision it proposes: an agent waiting on you.
    if matches!(kind, "question" | "decision") {
        return Some("agent");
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
    announce_reply(app, category, title, body, key, None);
}

/// Announces one event that can be answered from the chat (phase 2): where a
/// connection answers, the message waits for its linked user.
pub fn announce_reply<R: Runtime>(app: &AppHandle<R>, category: &str, title: &str, body: &str, key: Option<&str>, reply: Option<super::replies::ReplyRef>) {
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
    let msg = Message { title: title.to_string(), body: body.to_string(), footer: footer(&crate::bridge::session::machine_name(&db)), buttons: None };
    let app = app.clone();
    std::thread::spawn(move || {
        for s in targets {
            let secret = match crate::credential_vault::get(&s.credential_ref) {
                Ok(secret) => secret,
                Err(_) => {
                    log::warn!("chat: {} has no secret in the keychain any more", s.label);
                    continue;
                }
            };
            let sent = match (&reply, app.try_state::<DbConnection>()) {
                (Some(r), Some(db)) if super::replies::answers(&s) => super::replies::send_waiting(&db, &s, &secret, msg.clone(), r),
                _ => super::send(&s.kind, &s.config, &secret, &msg),
            };
            if let Err(e) = sent {
                log::warn!("chat: couldn't announce on {} — {e}", s.label);
            }
        }
    });
}

/// From `notifications::record`. A notification about one waiting terminal
/// can be answered by typing into it.
pub fn announce_notification<R: Runtime>(app: &AppHandle<R>, kind: &str, title: &str, body: &str, target: Option<&Target>, reply: Option<super::replies::ReplyRef>) {
    let Some(category) = category(kind, target) else { return };
    let reply = reply.or_else(|| target.filter(|t| t.kind == "terminal").and_then(|t| t.id.clone()).map(super::replies::ReplyRef::Terminal));
    // Each approval is its own: never held back behind another of the session.
    let key = match &reply {
        Some(super::replies::ReplyRef::Approval(id)) => Some(format!("approval:{id}")),
        _ => target.map(|t| format!("{}:{}", t.kind, t.id.clone().unwrap_or_default())),
    };
    announce_reply(app, category, title, body, key.as_deref(), reply);
}
