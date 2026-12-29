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

/// The chat category of a notification, by who caused it. `chatting`: the
/// user wrote to the agent behind it a while ago (from a chat or from
/// Hangar), so what it says or asks answers them. `None`: not announced.
pub fn category(kind: &str, target: Option<&Target>, reply: Option<&super::replies::ReplyRef>, chatting: bool) -> Option<&'static str> {
    use super::replies::{approval_target, ApprovalTarget, ReplyRef};
    if target.is_some_and(|t| t.kind == "factory") {
        return Some("factory");
    }
    let yours = |c: &'static str| Some(if chatting { c } else { "auto" });
    if let Some(ReplyRef::Approval(id)) = reply {
        return match approval_target(id) {
            // Without it the terminal or agent stays stopped: always.
            ApprovalTarget::Permission => Some("approval"),
            // A proposal answers you only while you're talking to it.
            ApprovalTarget::Chief(_) | ApprovalTarget::Action(_) => yours("approval"),
            ApprovalTarget::Dep(_) => Some("auto"),
        };
    }
    match kind {
        "approval" => Some("approval"),
        // An agent's question or a decision it proposes.
        "question" | "decision" => yours("agent"),
        // «N terminals waiting» and the like stay on the Mac: a terminal's
        // own answer goes to its topic (`chat::terminals`).
        "agent" if target.is_some_and(|t| t.kind == "terminal") => None,
        // An agent's message, a round, «X did…».
        "agent" => yours("agent"),
        // A card's notices are the agents working on their own; the rest is
        // the tracker.
        "task" if target.is_some_and(|t| matches!(t.kind.as_str(), "agent" | "agents" | "deps")) => Some("auto"),
        _ => super::CATEGORIES.iter().find(|c| **c == kind).copied(),
    }
}

/// The user counts as at the Mac when it was touched this recently.
pub const AT_MAC: u64 = 5 * 60;

/// Whether an answer goes without a sound: it answers something typed at
/// the Mac, and the user is still there. What was written from a chat always
/// sounds.
pub fn silent(from_chat: bool, idle: Option<u64>) -> bool {
    !from_chat && idle.is_some_and(|s| s < AT_MAC)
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
    announce_to(app, category, title, body, key, reply, None, false, false);
}

/// `announce_reply`, for an agent's notice (spec 14): in its own topic where
/// a connection has topics, and — `presence` — by «¿Dónde te aviso?»: while
/// the user is at the Mac, the chats hear it only if it's still waiting
/// after the minutes set.
#[allow(clippy::too_many_arguments)]
pub fn announce_to<R: Runtime>(app: &AppHandle<R>, category: &str, title: &str, body: &str, key: Option<&str>, reply: Option<super::replies::ReplyRef>, agent: Option<(String, String)>, presence: bool, silent: bool) {
    let Some(db) = app.try_state::<DbConnection>() else { return };
    let mut delay = None;
    if presence {
        let notify = db.0.lock().map(|c| crate::agents::autonomy::load(&c).notify).unwrap_or_default();
        if notify.chat == "never" {
            return;
        }
        // A permission waits for the user with the terminal's dialog held
        // back (`channel::permission_hook`): it goes at once.
        let approval = matches!(reply, Some(super::replies::ReplyRef::Approval(_)));
        if !approval && !crate::agents::autonomy::chat_now(&notify, crate::agents::autonomy::idle_seconds()) {
            delay = Some(Duration::from_secs(notify.away_minutes.max(0) as u64 * 60));
        }
    }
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
    let msg = Message { title: title.to_string(), body: body.to_string(), footer: footer(&crate::bridge::session::machine_name(&db)), buttons: None, topic: None, silent };
    let app = app.clone();
    std::thread::spawn(move || {
        if let Some(wait) = delay {
            std::thread::sleep(wait);
            // Answered at the Mac meanwhile: the chats needn't hear it.
            if let Some(super::replies::ReplyRef::Approval(id)) = &reply {
                let pending = app.try_state::<crate::permission_bridge::PendingApprovals>().and_then(|p| p.0.lock().ok().map(|m| m.contains_key(id))).unwrap_or(false);
                if !pending {
                    return;
                }
            }
        }
        for s in targets {
            let mut msg = msg.clone();
            if let Some(db) = app.try_state::<DbConnection>().filter(|_| super::topics::on(&s.kind, &s.config)) {
                // An agent's notice goes to its topic; the rest of this PC's,
                // to this PC's topic (General only if neither exists).
                let own = agent.as_ref().and_then(|(agent_id, agent_name)| super::topics::ensure(&db, &s, &crate::credential_vault::get(&s.credential_ref).unwrap_or_default(), agent_id, agent_name));
                msg.topic = own.or_else(|| db.0.lock().ok().and_then(|c| super::topics::machine_thread(&c, &s.id)));
            }
            let secret = match crate::credential_vault::get(&s.credential_ref) {
                Ok(secret) => secret,
                Err(_) => {
                    log::warn!("chat: {} has no secret in the keychain any more", s.label);
                    continue;
                }
            };
            let sent = match (&reply, app.try_state::<DbConnection>()) {
                (Some(r), Some(db)) if super::replies::answers(&s) => super::replies::send_waiting(&db, &s, &secret, msg.clone(), r),
                (_, Some(db)) if msg.topic.is_some() => super::topics::post_in_topic(&db, &s, &secret, &msg).map(|_| ()),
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
    let behind = agent_behind(app, target);
    let origin = behind.as_deref().and_then(chat_origin);
    let Some(category) = category(kind, target, reply.as_ref(), origin.is_some()) else { return };
    let reply = reply.or_else(|| target.filter(|t| t.kind == "terminal").and_then(|t| t.id.clone()).map(super::replies::ReplyRef::Terminal));
    // Each approval is its own: never held back behind another of the session.
    let key = match &reply {
        Some(super::replies::ReplyRef::Approval(id)) => Some(format!("approval:{id}")),
        // An agent's messages are each their own: only the same one twice
        // waits out the debounce.
        _ => target.map(|t| {
            let id = t.id.clone().unwrap_or_default();
            if id.starts_with("talk:") { format!("{}:{id}:{}", t.kind, short_hash(&format!("{title}\n{body}"))) } else { format!("{}:{id}", t.kind) }
        }),
    };
    // Spec 14: an agent's notice goes to its topic, by «¿Dónde te aviso?» —
    // unless the user is talking to it right now: then at once.
    let presence = target.is_some_and(|t| t.kind == "agents") && origin.is_none();
    // The user's one door is this PC's topic: an agent's notice goes to its
    // own topic only while the user is talking to it.
    let agent = behind.filter(|id| is_chatting(id)).and_then(|id| {
        let db = app.try_state::<DbConnection>()?;
        let conn = db.0.lock().ok()?;
        // The chief speaks in this PC's topic.
        crate::agents::get(&conn, &id).ok().filter(|a| !a.is_chief()).map(|a| (a.id, a.name))
    });
    // A permission always sounds: something is stopped until you answer.
    let quiet = !matches!(reply, Some(super::replies::ReplyRef::Approval(_))) && origin.is_some_and(|from_chat| silent(from_chat, crate::agents::autonomy::idle_seconds()));
    announce_to(app, category, title, body, key.as_deref(), reply, agent, presence, quiet);
}

/// A short, stable fingerprint of a text (FNV-1a).
pub fn short_hash(text: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// How long after the user wrote to an agent its answers still count as
/// answering them: long enough for the end of a long job.
const CHATTING_FOR: Duration = Duration::from_secs(3 * 60 * 60);

/// When the user last wrote to each agent, and whether from a chat.
static CHATTING: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, bool)>>> = std::sync::LazyLock::new(Default::default);

/// The user just wrote to this agent from a chat.
pub fn chatting(agent_id: &str) {
    spoke(agent_id, true);
}

/// The user just wrote to this agent: from a chat (`from_chat`), or in
/// Hangar (its conversation, its terminal).
pub fn spoke(agent_id: &str, from_chat: bool) {
    if let Ok(mut m) = CHATTING.lock() {
        m.insert(agent_id.to_string(), (std::time::Instant::now(), from_chat));
    }
}

/// Whether the user wrote to it lately: `Some(from_chat)`.
pub fn chat_origin(agent_id: &str) -> Option<bool> {
    CHATTING.lock().ok().and_then(|m| m.get(agent_id).filter(|(at, _)| at.elapsed() < CHATTING_FOR).map(|(_, from_chat)| *from_chat))
}

pub fn is_chatting(agent_id: &str) -> bool {
    chat_origin(agent_id).is_some()
}

/// The agent a notice is about: said outright (`talk:`), or the one whose
/// terminal, session or question it is.
fn agent_behind<R: Runtime>(app: &AppHandle<R>, target: Option<&Target>) -> Option<String> {
    if let Some(id) = super::topics::agent_of_target(target) {
        return Some(id);
    }
    let t = target?;
    let id = t.id.as_deref()?;
    let badge = match t.kind.as_str() {
        "terminal" => crate::terminals::terminal_by_id(app, id).and_then(|i| i.agent),
        "session" => crate::terminals::terminal_for_session(app, id).and_then(|i| i.agent),
        "question" => {
            let db = app.try_state::<DbConnection>()?;
            let conn = db.0.lock().ok()?;
            return conn.query_row("SELECT agent_id FROM agent_questions WHERE id = ?1", [id], |r| r.get(0)).ok();
        }
        _ => None,
    };
    badge.map(|b| b.id)
}
