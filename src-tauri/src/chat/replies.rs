//! Answering from the chat (phase 2): approve or deny a tool, or answer a
//! waiting agent, from Telegram or a Slack or Discord bot. Teams and Google
//! Chat can't: they'd need a bot with a public address.
//!
//! Off unless the connection turns it on, and then only for **one** linked
//! user: Hangar posts «reply hangar to link», and whoever answers is the only
//! one listened to — everybody else is ignored.
//!
//! No public address and no new crate: Telegram is read with `getUpdates`,
//! Slack and Discord by asking every few seconds, and only while a message
//! waits for an answer.

use super::{ChatConfig, Message, Stored};
use crate::db::DbConnection;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Manager, Runtime};


/// How often the open threads are looked at.
pub const EVERY: Duration = Duration::from_secs(4);
/// An approval waits as long as Hangar does (`permission_bridge`).
pub const APPROVAL_LIFE: chrono::Duration = chrono::Duration::minutes(30);
/// An answer to a waiting agent is taken for a day.
pub const TEXT_LIFE: chrono::Duration = chrono::Duration::hours(24);
/// A link request lasts ten minutes.
pub const LINK_LIFE: chrono::Duration = chrono::Duration::minutes(10);
/// The word that links a user.
pub const LINK_WORD: &str = "hangar";

/// Created at start, idempotent (see `super::DDL`).
pub const DDL: &str = "CREATE TABLE IF NOT EXISTS chat_threads (
  id            TEXT PRIMARY KEY,
  connection_id TEXT NOT NULL REFERENCES chat_connections(id) ON DELETE CASCADE,
  external_id   TEXT NOT NULL,
  reply_kind    TEXT NOT NULL,
  reply_ref     TEXT NOT NULL DEFAULT '',
  title         TEXT NOT NULL DEFAULT '',
  last_seen     TEXT,
  created_at    TEXT NOT NULL,
  closed_at     TEXT
);
CREATE INDEX IF NOT EXISTS chat_threads_open ON chat_threads(connection_id, closed_at);";

/// What an answer goes to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum ReplyRef {
    /// A tool waiting for approval (`permission_bridge`), by request id.
    Approval(String),
    /// A session without a terminal, waiting: the text goes as its next message.
    Session(String),
    /// A terminal waiting: the text is typed into it.
    Terminal(String),
}

impl ReplyRef {
    pub fn kind(&self) -> &'static str {
        match self {
            ReplyRef::Approval(_) => "approval",
            ReplyRef::Session(_) => "session",
            ReplyRef::Terminal(_) => "terminal",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            ReplyRef::Approval(id) | ReplyRef::Session(id) | ReplyRef::Terminal(id) => id,
        }
    }

    fn from_row(kind: &str, id: &str) -> Option<ReplyRef> {
        match kind {
            "approval" => Some(ReplyRef::Approval(id.into())),
            "session" => Some(ReplyRef::Session(id.into())),
            "terminal" => Some(ReplyRef::Terminal(id.into())),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- config

/// Whether a service can answer at all.
pub fn can_reply(kind: &str, config: &ChatConfig) -> bool {
    kind == "telegram" || (matches!(kind, "slack" | "discord") && config.mode == "bot")
}

pub fn replies_on(config: &ChatConfig) -> bool {
    config.extra.get("replies").and_then(Value::as_bool).unwrap_or(false)
}

pub fn linked_user(config: &ChatConfig) -> Option<String> {
    config.extra.get("linkedUser").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// A connection answers: it can, it's on, and someone is linked.
pub fn answers(s: &Stored) -> bool {
    s.enabled && can_reply(&s.kind, &s.config) && replies_on(&s.config) && linked_user(&s.config).is_some()
}

/// What the message adds so the user knows how to answer.
pub fn hint(kind: &str, reply: &ReplyRef) -> &'static str {
    match (kind, reply) {
        ("telegram", ReplyRef::Approval(_)) => "Pulsa un botón para decidir.",
        (_, ReplyRef::Approval(_)) => "Reacciona con ✅ para aprobar o ❌ para denegar.",
        ("telegram", _) => "Responde a este mensaje para contestarle.",
        _ => "Responde en el hilo de este mensaje para contestarle.",
    }
}

// ---------------------------------------------------------------- threads

#[derive(Debug, Clone, PartialEq)]
pub struct Thread {
    pub id: String,
    pub connection_id: String,
    pub external_id: String,
    pub kind: String,
    pub reply_ref: String,
    pub title: String,
    pub last_seen: Option<String>,
    pub created_at: String,
}

pub fn open_threads(conn: &Connection, connection_id: &str) -> Result<Vec<Thread>, String> {
    let mut stmt = conn
        .prepare("SELECT id, connection_id, external_id, reply_kind, reply_ref, title, last_seen, created_at FROM chat_threads WHERE connection_id = ?1 AND closed_at IS NULL ORDER BY created_at")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![connection_id], |r| {
            Ok(Thread { id: r.get(0)?, connection_id: r.get(1)?, external_id: r.get(2)?, kind: r.get(3)?, reply_ref: r.get(4)?, title: r.get(5)?, last_seen: r.get(6)?, created_at: r.get(7)? })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

pub fn record(conn: &Connection, id: &str, connection_id: &str, external_id: &str, kind: &str, reply_ref: &str, title: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO chat_threads (id, connection_id, external_id, reply_kind, reply_ref, title, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id, connection_id, external_id, kind, reply_ref, title, chrono::Utc::now().to_rfc3339()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

pub fn close(conn: &Connection, id: &str) -> Result<(), String> {
    conn.execute("UPDATE chat_threads SET closed_at = ?2 WHERE id = ?1", params![id, chrono::Utc::now().to_rfc3339()]).map(|_| ()).map_err(|e| e.to_string())
}

fn set_last_seen(conn: &Connection, id: &str, seen: &str) -> Result<(), String> {
    conn.execute("UPDATE chat_threads SET last_seen = ?2 WHERE id = ?1", params![id, seen]).map(|_| ()).map_err(|e| e.to_string())
}

/// Whether a thread is past its life at `now`.
pub fn expired(thread: &Thread, now: chrono::DateTime<chrono::Utc>) -> bool {
    let life = match thread.kind.as_str() {
        "approval" => APPROVAL_LIFE,
        "link" => LINK_LIFE,
        _ => TEXT_LIFE,
    };
    chrono::DateTime::parse_from_rfc3339(&thread.created_at).map(|t| now - t.with_timezone(&chrono::Utc) > life).unwrap_or(true)
}

// ---------------------------------------------------------------- what came in

/// One thing the linked user — or anybody — did in the chat.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// A Telegram button: its data, who pressed it, and the query to answer.
    Button { from: String, chat: String, data: String, query_id: String },
    /// A reaction on one of Hangar's messages (Slack, Discord).
    Reaction { from: String, thread: String, allow: bool },
    /// Text: a reply to one of Hangar's messages (`reply_to`), or loose.
    Text { from: String, name: String, chat: String, text: String, reply_to: Option<String> },
    /// Spec 14: loose text in a forum topic (Telegram), for that topic's agent.
    /// `reply_to` and `quoted` when the user answered one message of the
    /// topic (not its header) with «Reply».
    /// `message`: its own id, to answer it and react to it.
    TopicText { from: String, chat: String, text: String, topic: i64, reply_to: Option<String>, quoted: Option<String>, message: Option<i64> },
}

/// What to do with it, once checked.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Link { thread: String, user: String, name: String },
    Decide { thread: String, request_id: String, allow: bool },
    Answer { thread: String, to: ReplyRef, text: String },
    /// Spec 14: to the agent of a topic; topic 0 is the general one (the chief).
    /// `message`: the user's message there, when known.
    Topic { topic: i64, text: String, message: Option<i64> },
    /// A key under a terminal's view (`chat::terminals`).
    Terminals { data: String },
}

/// Turns what came in into what to do. Only the linked user counts (or, to
/// link, whoever says the word while a link request is open), and only in
/// the connection's own chat.
pub fn decide(incoming: &Incoming, config: &ChatConfig, threads: &[Thread]) -> Option<Action> {
    let linked = linked_user(config);
    let own_chat = |chat: &str| config.channel().is_none_or(|c| c == chat);
    match incoming {
        Incoming::Text { from, name, chat, text, reply_to } => {
            if !own_chat(chat) {
                return None;
            }
            if let Some(link) = threads.iter().find(|t| t.kind == "link") {
                let to_link = reply_to.as_deref().is_none_or(|r| r == link.external_id);
                if to_link && text.trim().eq_ignore_ascii_case(LINK_WORD) {
                    return Some(Action::Link { thread: link.id.clone(), user: from.clone(), name: name.clone() });
                }
            }
            if linked.as_deref() != Some(from.as_str()) {
                return None;
            }
            // Topics on: loose text in the general topic is for the chief.
            if reply_to.is_none() && super::topics::on("telegram", config) && !text.trim().is_empty() {
                return Some(Action::Topic { topic: 0, text: text.trim().to_string(), message: None });
            }
            let t = threads.iter().find(|t| Some(&t.external_id) == reply_to.as_ref() && matches!(t.kind.as_str(), "session" | "terminal"))?;
            let to = ReplyRef::from_row(&t.kind, &t.reply_ref)?;
            let text = text.trim();
            (!text.is_empty()).then(|| Action::Answer { thread: t.id.clone(), to, text: text.to_string() })
        }
        Incoming::TopicText { from, chat, text, topic, reply_to, quoted, message } => {
            if linked.as_deref() != Some(from.as_str()) || !own_chat(chat) || !super::topics::on("telegram", config) || text.trim().is_empty() {
                return None;
            }
            // An answer to a session or terminal waiting on one.
            if let Some(t) = threads.iter().find(|t| Some(&t.external_id) == reply_to.as_ref() && matches!(t.kind.as_str(), "session" | "terminal")) {
                let to = ReplyRef::from_row(&t.kind, &t.reply_ref)?;
                return Some(Action::Answer { thread: t.id.clone(), to, text: text.trim().to_string() });
            }
            Some(Action::Topic { topic: *topic, text: with_quote(text.trim(), quoted.as_deref()), message: *message })
        }
        Incoming::Button { from, chat, data, .. } => {
            if linked.as_deref() != Some(from.as_str()) || !own_chat(chat) {
                return None;
            }
            if super::terminals::press(data).is_some() {
                return Some(Action::Terminals { data: data.clone() });
            }
            let (allow, id) = match data.split_once(':') {
                Some(("y", id)) => (true, id),
                Some(("n", id)) => (false, id),
                _ => return None,
            };
            let t = threads.iter().find(|t| t.id == id && t.kind == "approval")?;
            Some(Action::Decide { thread: t.id.clone(), request_id: t.reply_ref.clone(), allow })
        }
        Incoming::Reaction { from, thread, allow } => {
            if linked.as_deref() != Some(from.as_str()) {
                return None;
            }
            let t = threads.iter().find(|t| &t.id == thread && t.kind == "approval")?;
            Some(Action::Decide { thread: t.id.clone(), request_id: t.reply_ref.clone(), allow: *allow })
        }
    }
}

// ---------------------------------------------------------------- Telegram

/// `getUpdates`: what came in, and the next offset.
pub fn telegram_updates(updates: &Value) -> (Vec<Incoming>, Option<i64>) {
    let mut out = Vec::new();
    let mut next = None;
    for u in updates.get("result").and_then(Value::as_array).into_iter().flatten() {
        if let Some(id) = u.get("update_id").and_then(Value::as_i64) {
            next = Some(next.map_or(id + 1, |n: i64| n.max(id + 1)));
        }
        let id_of = |v: Option<&Value>| v.map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()));
        if let Some(q) = u.get("callback_query") {
            let (Some(from), Some(chat), Some(data), Some(query_id)) = (
                id_of(q.get("from").and_then(|f| f.get("id"))),
                id_of(q.get("message").and_then(|m| m.get("chat")).and_then(|c| c.get("id"))),
                q.get("data").and_then(Value::as_str),
                q.get("id").and_then(Value::as_str),
            ) else {
                continue;
            };
            out.push(Incoming::Button { from, chat, data: data.to_string(), query_id: query_id.to_string() });
        } else if let Some(m) = u.get("message") {
            let (Some(from), Some(chat), Some(text)) = (id_of(m.get("from").and_then(|f| f.get("id"))), id_of(m.get("chat").and_then(|c| c.get("id"))), m.get("text").and_then(Value::as_str)) else {
                continue;
            };
            let name = m.get("from").and_then(|f| f.get("username").and_then(Value::as_str).map(|u| format!("@{u}")).or_else(|| f.get("first_name").and_then(Value::as_str).map(str::to_string))).unwrap_or_else(|| from.clone());
            let reply_to = id_of(m.get("reply_to_message").and_then(|r| r.get("message_id")));
            // In a forum every message of a topic "replies" to the topic's
            // first message: that is loose text for the topic's agent.
            let topic = m.get("message_thread_id").and_then(Value::as_i64).filter(|_| m.get("is_topic_message").and_then(Value::as_bool) == Some(true));
            if let Some(topic) = topic {
                let header = reply_to.as_deref().is_none_or(|r| r == topic.to_string());
                let quoted = (!header).then(|| m.get("reply_to_message").and_then(|r| r.get("text").or_else(|| r.get("caption"))).and_then(Value::as_str).map(str::to_string)).flatten();
                let message = m.get("message_id").and_then(Value::as_i64);
                out.push(Incoming::TopicText { from, chat, text: text.to_string(), topic, reply_to: if header { None } else { reply_to }, quoted, message });
                continue;
            }
            out.push(Incoming::Text { from, name, chat, text: text.to_string(), reply_to });
        }
    }
    (out, next)
}

// ---------------------------------------------------------------- Slack

/// `reactions.get`: who reacted ✅ (allow) or ❌ (deny).
pub fn slack_reactions(answer: &Value, thread: &str) -> Vec<Incoming> {
    let mut out = Vec::new();
    for r in answer.get("message").and_then(|m| m.get("reactions")).and_then(Value::as_array).into_iter().flatten() {
        let allow = match r.get("name").and_then(Value::as_str) {
            Some("white_check_mark" | "heavy_check_mark" | "+1") => true,
            Some("x" | "no_entry" | "-1") => false,
            _ => continue,
        };
        for user in r.get("users").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            out.push(Incoming::Reaction { from: user.to_string(), thread: thread.to_string(), allow });
        }
    }
    out
}

/// `conversations.replies`: the replies after `after` (a `ts`), as text
/// replies to `parent`, and the newest `ts` seen.
pub fn slack_replies(answer: &Value, parent: &str, chat: &str, after: Option<&str>) -> (Vec<Incoming>, Option<String>) {
    let after: f64 = after.and_then(|a| a.parse().ok()).unwrap_or(0.0);
    let mut newest = None;
    let mut out = Vec::new();
    for m in answer.get("messages").and_then(Value::as_array).into_iter().flatten() {
        let Some(ts) = m.get("ts").and_then(Value::as_str) else { continue };
        if ts == parent || ts.parse::<f64>().unwrap_or(0.0) <= after || m.get("bot_id").is_some() {
            continue;
        }
        newest = Some(ts.to_string());
        let (Some(user), Some(text)) = (m.get("user").and_then(Value::as_str), m.get("text").and_then(Value::as_str)) else { continue };
        out.push(Incoming::Text { from: user.into(), name: user.into(), chat: chat.into(), text: text.into(), reply_to: Some(parent.into()) });
    }
    (out, newest)
}

// ---------------------------------------------------------------- Discord

/// The users in a Discord reactions list.
pub fn discord_reactors(answer: &Value, thread: &str, allow: bool) -> Vec<Incoming> {
    answer.as_array().into_iter().flatten().filter_map(|u| u.get("id").and_then(Value::as_str)).map(|id| Incoming::Reaction { from: id.into(), thread: thread.into(), allow }).collect()
}

/// Channel messages after one: the ones replying to `parent`, and the newest id.
pub fn discord_replies(answer: &Value, parent: &str, chat: &str) -> (Vec<Incoming>, Option<String>) {
    let mut newest: Option<u64> = None;
    let mut out = Vec::new();
    for m in answer.as_array().into_iter().flatten() {
        let Some(id) = m.get("id").and_then(Value::as_str) else { continue };
        if let Ok(n) = id.parse::<u64>() {
            newest = Some(newest.map_or(n, |x| x.max(n)));
        }
        if m.get("author").and_then(|a| a.get("bot")).and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let refers = m.get("message_reference").and_then(|r| r.get("message_id")).and_then(Value::as_str);
        let (Some(from), Some(text)) = (m.get("author").and_then(|a| a.get("id")).and_then(Value::as_str), m.get("content").and_then(Value::as_str)) else { continue };
        let name = m.get("author").and_then(|a| a.get("username")).and_then(Value::as_str).unwrap_or(from);
        if refers == Some(parent) || refers.is_none() {
            out.push(Incoming::Text { from: from.into(), name: name.into(), chat: chat.into(), text: text.into(), reply_to: refers.map(str::to_string) });
        }
    }
    (out, newest.map(|n| n.to_string()))
}

// ---------------------------------------------------------------- sending and editing

fn auth(kind: &str, secret: &str) -> Vec<(String, String)> {
    match kind {
        "slack" => vec![("Authorization".into(), format!("Bearer {secret}"))],
        "discord" => vec![("Authorization".into(), format!("Bot {secret}"))],
        _ => vec![],
    }
}

/// Rewrites one of Hangar's messages: how it ended. Buttons go away.
pub fn edit(s: &Stored, secret: &str, external_id: &str, text: &str) -> Result<(), String> {
    let chat = s.config.channel().unwrap_or_default().to_string();
    let service = super::service_name(&s.kind);
    match s.kind.as_str() {
        "telegram" => super::http::post(
            service,
            &super::http::Request {
                url: format!("{}/bot{secret}/editMessageText", super::telegram::API),
                headers: vec![],
                body: json!({ "chat_id": chat, "message_id": external_id.parse::<i64>().unwrap_or(0), "text": super::telegram::escape(text), "parse_mode": "HTML" }),
            },
        )
        .map(|_| ()),
        "slack" => super::http::post(service, &super::http::Request { url: "https://slack.com/api/chat.update".into(), headers: auth("slack", secret), body: json!({ "channel": chat, "ts": external_id, "text": text }) }).map(|_| ()),
        "discord" => super::http::patch(
            service,
            &super::http::Request { url: format!("https://discord.com/api/v10/channels/{chat}/messages/{external_id}"), headers: auth("discord", secret), body: json!({ "content": text, "embeds": [], "allowed_mentions": { "parse": [] } }) },
        ),
        _ => Ok(()),
    }
}

/// Sends a message that waits for an answer, and records its thread.
pub fn send_waiting(conn_db: &DbConnection, s: &Stored, secret: &str, mut msg: Message, reply: &ReplyRef) -> Result<(), String> {
    let thread = uuid::Uuid::new_v4().to_string();
    msg.body = format!("{}\n\n{}", msg.body, hint(&s.kind, reply));
    if s.kind == "telegram" && matches!(reply, ReplyRef::Approval(_)) {
        msg.buttons = Some((format!("y:{thread}"), format!("n:{thread}")));
    }
    let title = msg.title.clone();
    let external = super::topics::post_in_topic(conn_db, s, secret, &msg)?.ok_or("the service gave the message no id")?;
    let conn = conn_db.0.lock().map_err(|e| e.to_string())?;
    record(&conn, &thread, &s.id, &external, reply.kind(), reply.id(), &title)?;
    drop(conn);
    // Slack and Discord: the reactions to press, already there.
    if matches!(reply, ReplyRef::Approval(_)) {
        let chat = s.config.channel().unwrap_or_default();
        let headers = auth(&s.kind, secret);
        for (slack, discord) in [("white_check_mark", "%E2%9C%85"), ("x", "%E2%9D%8C")] {
            let _ = match s.kind.as_str() {
                "slack" => super::http::post("Slack", &super::http::Request { url: "https://slack.com/api/reactions.add".into(), headers: headers.clone(), body: json!({ "channel": chat, "timestamp": external, "name": slack }) }).map(|_| ()),
                "discord" => put_reaction(&format!("https://discord.com/api/v10/channels/{chat}/messages/{external}/reactions/{discord}/@me"), &headers),
                _ => Ok(()),
            };
        }
    }
    Ok(())
}

fn put_reaction(url: &str, headers: &[(String, String)]) -> Result<(), String> {
    let client = reqwest::blocking::Client::builder().timeout(Duration::from_secs(10)).build().map_err(|e| e.to_string())?;
    let mut b = client.put(url).header("Content-Length", "0");
    for (k, v) in headers {
        b = b.header(k, v);
    }
    b.send().map(|_| ()).map_err(|e| e.without_url().to_string())
}

/// Posts the link request: whoever replies the word is the one listened to.
pub fn ask_link(db: &DbConnection, s: &Stored, secret: &str) -> Result<(), String> {
    let machine = crate::bridge::session::machine_name(db);
    let msg = Message {
        title: "Vincular Hangar".into(),
        body: format!("Responde «{LINK_WORD}» a este mensaje en los próximos 10 minutos. Solo quien responda podrá aprobar y contestar desde este chat."),
        footer: super::dispatch::footer(&machine),
        buttons: None,
        topic: None,
        silent: false,
    };
    // Telegram: what was written before this request can't link anybody.
    if s.kind == "telegram" {
        skip_old_updates(&s.id, secret);
    }
    let external = super::post(&s.kind, &s.config, secret, &msg)?.ok_or("the service gave the message no id")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    conn.execute("UPDATE chat_threads SET closed_at = ?2 WHERE connection_id = ?1 AND reply_kind = 'link' AND closed_at IS NULL", params![s.id, chrono::Utc::now().to_rfc3339()]).map_err(|e| e.to_string())?;
    record(&conn, &uuid::Uuid::new_v4().to_string(), &s.id, &external, "link", "", "Vincular Hangar")
}

// ---------------------------------------------------------------- the loop

/// Telegram's next update offset, per connection.
static OFFSETS: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);
/// Why a connection can't receive answers right now, per connection.
static TROUBLE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// Why the agents' topics couldn't be created, per connection (spec 14).
static TOPIC_TROUBLE: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
/// When each connection last tried to create the missing topics.
static TOPICS_TRIED: Mutex<Option<HashMap<String, std::time::Instant>>> = Mutex::new(None);
/// The connections whose topics were checked against Telegram in this run.
static TOPICS_VERIFIED: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
/// How often a connection retries the agents' missing topics.
const TOPICS_EVERY: std::time::Duration = std::time::Duration::from_secs(10 * 60);

pub fn trouble(connection_id: &str) -> Option<String> {
    let reply = TROUBLE.lock().ok().and_then(|t| t.as_ref()?.get(connection_id).cloned());
    reply.or_else(|| TOPIC_TROUBLE.lock().ok()?.as_ref()?.get(connection_id).cloned())
}

/// A connection was saved: its topics are tried again on the next pass
/// (the user may just have fixed the group or the chat id).
pub fn retry_topics(connection_id: &str) {
    if let Ok(mut t) = TOPICS_TRIED.lock() {
        t.get_or_insert_with(HashMap::new).remove(connection_id);
    }
    if let Ok(mut t) = TOPIC_TROUBLE.lock() {
        t.get_or_insert_with(HashMap::new).remove(connection_id);
    }
}

/// An agent was saved or deleted in Hangar: Telegram's topics follow now,
/// off the caller's thread.
pub fn topics_now<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    use tauri::Manager;
    let app = app.clone();
    std::thread::spawn(move || {
        let Some(db) = app.try_state::<DbConnection>() else { return };
        let all = match db.0.lock().map_err(|e| e.to_string()).and_then(|c| super::stored(&c)) {
            Ok(all) => all,
            Err(e) => return log::warn!("chat topics: couldn't read the connections — {e}"),
        };
        for s in all.into_iter().filter(|s| super::topics::on(&s.kind, &s.config)) {
            let Ok(secret) = crate::credential_vault::get(&s.credential_ref) else { continue };
            // A topic deleted in the group is made again with the rest.
            super::topics::verify(&db, &s, &secret);
            create_topics(&db, &s, &secret, true);
            // The user just saved an agent: if its topic couldn't be made,
            // say why where they are.
            if let Some(why) = TOPIC_TROUBLE.lock().ok().and_then(|t| t.as_ref()?.get(&s.id).cloned()) {
                crate::notifications::record(&app, crate::notifications::kind::AGENT, |_| true, "No se pudo crear el tema en Telegram", &why, crate::notifications::Target::new("agents", "autonomy"));
            }
        }
    });
}

/// Spec 14: the agents' topics up front, not only when one first speaks —
/// at most every [`TOPICS_EVERY`], or at once when `now` (a new link).
pub fn create_topics(db: &DbConnection, s: &Stored, secret: &str, now: bool) {
    if !super::topics::on(&s.kind, &s.config) || linked_user(&s.config).is_none() {
        return;
    }
    let due = TOPICS_TRIED.lock().map(|mut t| {
        let map = t.get_or_insert_with(HashMap::new);
        let due = now || map.get(&s.id).is_none_or(|at| at.elapsed() >= TOPICS_EVERY);
        if due {
            map.insert(s.id.clone(), std::time::Instant::now());
        }
        due
    });
    if !matches!(due, Ok(true)) {
        return;
    }
    let outcome = super::topics::sync(db, s, secret);
    if let Ok(mut t) = TOPIC_TROUBLE.lock() {
        let map = t.get_or_insert_with(HashMap::new);
        match outcome {
            Ok(_) => {
                map.remove(&s.id);
            }
            Err(why) => {
                log::warn!("chat topics: {} — {why}", s.label);
                map.insert(s.id.clone(), why);
            }
        }
    }
}

fn set_trouble(connection_id: &str, why: Option<String>) {
    if let Ok(mut t) = TROUBLE.lock() {
        let map = t.get_or_insert_with(HashMap::new);
        match why {
            Some(w) => {
                map.insert(connection_id.to_string(), w);
            }
            None => {
                map.remove(connection_id);
            }
        }
    }
}

/// One pass over every connection that answers (or is being linked).
pub fn tick(app: &AppHandle) {
    let Some(db) = app.try_state::<DbConnection>() else { return };
    let connections = match db.0.lock().map_err(|e| e.to_string()).and_then(|c| super::stored(&c)) {
        Ok(all) => all.into_iter().filter(|s| s.enabled && can_reply(&s.kind, &s.config) && replies_on(&s.config)).collect::<Vec<_>>(),
        Err(_) => return,
    };
    for s in connections {
        let threads = match db.0.lock().map_err(|e| e.to_string()).and_then(|c| open_threads(&c, &s.id)) {
            Ok(t) => t,
            Err(_) => continue,
        };
        // Topics on (spec 14): the agents' topics are read even with nothing
        // waiting, so the user can write to an agent any time.
        let topics = super::topics::on(&s.kind, &s.config) && linked_user(&s.config).is_some();
        if threads.is_empty() && !topics {
            continue;
        }
        let Ok(secret) = crate::credential_vault::get(&s.credential_ref) else { continue };
        if topics {
            // Once per run: topics deleted in the group while Hangar was off.
            let first = TOPICS_VERIFIED.lock().map(|mut v| v.get_or_insert_with(std::collections::HashSet::new).insert(s.id.clone())).unwrap_or(false);
            if first {
                super::topics::verify(&db, &s, &secret);
            }
            create_topics(&db, &s, &secret, first);
            // On launch everything is put right at once: the agents' topics
            // above, and each terminal's topic (in the background).
            if first {
                super::terminals::changed(app);
            }
        }
        // What the chief proposed before this run, with its ✅/❌ (once).
        if !PROPOSALS_TOLD.swap(true, std::sync::atomic::Ordering::SeqCst) {
            crate::agents::chief::announce_proposals(app);
        }
        let now = chrono::Utc::now();
        let (live, old): (Vec<Thread>, Vec<Thread>) = threads.into_iter().partition(|t| !expired(t, now));
        for t in old {
            if let Ok(c) = db.0.lock() {
                let _ = close(&c, &t.id);
            }
            if t.kind == "approval" {
                let _ = edit(&s, &secret, &t.external_id, &format!("⌛ {} — expiró; decide en Hangar", t.title));
            }
        }
        if live.is_empty() && !topics {
            continue;
        }
        match poll(&s, &secret, &live) {
            Ok(incoming) => {
                set_trouble(&s.id, None);
                for inc in incoming {
                    if let Incoming::Button { query_id, .. } = &inc {
                        let _ = super::http::post("Telegram", &super::http::Request { url: format!("{}/bot{secret}/answerCallbackQuery", super::telegram::API), headers: vec![], body: json!({ "callback_query_id": query_id }) });
                    }
                    let current = db.0.lock().ok().and_then(|c| super::stored(&c).ok()).and_then(|all| all.into_iter().find(|x| x.id == s.id)).unwrap_or_else(|| s.clone());
                    let open = db.0.lock().ok().and_then(|c| open_threads(&c, &s.id).ok()).unwrap_or_default();
                    if let Some(action) = decide(&inc, &current.config, &open) {
                        act(app, &db, &current, &secret, &open, action);
                    }
                }
            }
            Err(e) if e == "409" => set_trouble(&s.id, Some("otra máquina u otro programa lee este bot: solo uno puede recibir respuestas".into())),
            Err(e) => {
                log::warn!("chat replies: couldn't read {} — {e}", s.label);
                set_trouble(&s.id, Some(e));
            }
        }
    }
}

/// Where something written in a topic goes, before looking agents up.
#[derive(Debug, PartialEq)]
pub enum TopicRoute {
    /// This PC's chief: its own topic, or General when it has none yet.
    Chief,
    /// One of this PC's agents.
    Agent(String),
    /// Looked up: the agent to wake.
    To(Box<crate::agents::Agent>),
    /// This PC's topic, but it has no chief.
    NoChief,
    /// A terminal's topic: typed into that terminal.
    Terminal(String),
    /// Another PC's topic, or General once this PC has its own: with one
    /// bot per PC in a group, every bot reads them, so none answers.
    Ignore,
}

/// `topic` 0 is General. `machine` is this PC's topic, `owner` the agent
/// whose topic it is on this PC.
pub fn topic_route(topic: i64, machine: Option<i64>, owner: Option<&str>) -> TopicRoute {
    if topic == 0 {
        // Before this PC's topic exists (Telegram refused it), General is
        // the only place to talk.
        return if machine.is_none() { TopicRoute::Chief } else { TopicRoute::Ignore };
    }
    if machine == Some(topic) {
        return TopicRoute::Chief;
    }
    match owner {
        Some(id) if !id.starts_with('@') => TopicRoute::Agent(id.to_string()),
        _ => TopicRoute::Ignore,
    }
}

/// What an approval's id is for: a chief's proposal, an agent's proposal,
/// or a tool's permission.
#[derive(Debug, PartialEq)]
pub enum ApprovalTarget<'a> {
    Chief(&'a str),
    Action(&'a str),
    Dep(&'a str),
    Permission,
}

pub fn approval_target(id: &str) -> ApprovalTarget<'_> {
    if let Some(p) = id.strip_prefix("chief:") {
        ApprovalTarget::Chief(p)
    } else if let Some(a) = id.strip_prefix("action:") {
        ApprovalTarget::Action(a)
    } else if let Some(d) = id.strip_prefix("dep:") {
        ApprovalTarget::Dep(d)
    } else {
        ApprovalTarget::Permission
    }
}

/// A short answer reads with what it answers: «sí» to which message.
pub fn with_quote(text: &str, quoted: Option<&str>) -> String {
    match quoted.map(|q| q.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|q| !q.is_empty()) {
        Some(q) => {
            let q: String = if q.chars().count() > 300 { format!("{}…", q.chars().take(300).collect::<String>()) } else { q };
            format!("(respondiendo a «{q}») {text}")
        }
        None => text.to_string(),
    }
}

/// What came in for these threads.
fn poll(s: &Stored, secret: &str, threads: &[Thread]) -> Result<Vec<Incoming>, String> {
    let chat = s.config.channel().unwrap_or_default().to_string();
    match s.kind.as_str() {
        "telegram" => {
            let offset = OFFSETS.lock().ok().and_then(|o| o.as_ref().and_then(|m| m.get(&s.id).copied()));
            let mut url = format!("{}/bot{secret}/getUpdates?timeout=0&allowed_updates=%5B%22message%22%2C%22callback_query%22%5D", super::telegram::API);
            if let Some(o) = offset {
                url.push_str(&format!("&offset={o}"));
            }
            let answer = super::http::get("Telegram", &url)?;
            let (incoming, next) = telegram_updates(&answer);
            if let (Some(n), Ok(mut o)) = (next, OFFSETS.lock()) {
                o.get_or_insert_with(HashMap::new).insert(s.id.clone(), n);
            }
            Ok(incoming)
        }
        "slack" => {
            let headers = auth("slack", secret);
            let mut out = Vec::new();
            for t in threads {
                match t.kind.as_str() {
                    "approval" => {
                        let a = super::http::get_with("Slack", &format!("https://slack.com/api/reactions.get?channel={chat}&timestamp={}", t.external_id), &headers)?;
                        out.extend(slack_reactions(&a, &t.id));
                    }
                    _ => {
                        let a = super::http::get_with("Slack", &format!("https://slack.com/api/conversations.replies?channel={chat}&ts={}", t.external_id), &headers)?;
                        let (incoming, newest) = slack_replies(&a, &t.external_id, &chat, t.last_seen.as_deref());
                        remember_seen(&t.id, newest);
                        out.extend(incoming);
                    }
                }
            }
            Ok(out)
        }
        "discord" => {
            let headers = auth("discord", secret);
            let base = format!("https://discord.com/api/v10/channels/{chat}/messages");
            let mut out = Vec::new();
            for t in threads {
                match t.kind.as_str() {
                    "approval" => {
                        for (emoji, allow) in [("%E2%9C%85", true), ("%E2%9D%8C", false)] {
                            let a = super::http::get_with("Discord", &format!("{base}/{}/reactions/{emoji}", t.external_id), &headers)?;
                            out.extend(discord_reactors(&a, &t.id, allow));
                        }
                    }
                    _ => {
                        let after = t.last_seen.clone().unwrap_or_else(|| t.external_id.clone());
                        let a = super::http::get_with("Discord", &format!("{base}?after={after}&limit=50"), &headers)?;
                        let (incoming, newest) = discord_replies(&a, &t.external_id, &chat);
                        remember_seen(&t.id, newest);
                        out.extend(incoming);
                    }
                }
            }
            Ok(out)
        }
        _ => Ok(Vec::new()),
    }
}

static PROPOSALS_TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `last_seen` updates waiting to be written (`poll` holds no database).
static SEEN: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn remember_seen(thread: &str, newest: Option<String>) {
    if let (Some(n), Ok(mut s)) = (newest, SEEN.lock()) {
        s.push((thread.to_string(), n));
    }
}

fn flush_seen(conn: &Connection) {
    let pending: Vec<(String, String)> = SEEN.lock().map(|mut s| std::mem::take(&mut *s)).unwrap_or_default();
    for (thread, seen) in pending {
        let _ = set_last_seen(conn, &thread, &seen);
    }
}

fn act(app: &AppHandle, db: &DbConnection, s: &Stored, secret: &str, threads: &[Thread], action: Action) {
    let thread = |id: &str| threads.iter().find(|t| t.id == id).cloned();
    match action {
        Action::Link { thread: id, user, name } => {
            let mut config = s.config.clone();
            config.extra.insert("linkedUser".into(), json!(user));
            config.extra.insert("linkedName".into(), json!(name));
            if let Ok(c) = db.0.lock() {
                let _ = c.execute("UPDATE chat_connections SET config_json = ?2 WHERE id = ?1", params![s.id, serde_json::to_string(&config).unwrap_or_default()]);
                let _ = close(&c, &id);
            }
            if let Some(t) = thread(&id) {
                let _ = edit(s, secret, &t.external_id, &format!("✅ Vinculado: solo {name} puede aprobar y contestar desde aquí."));
            }
            // Spec 14: with topics on, every agent's topic appears now.
            let linked = Stored { config, ..s.clone() };
            create_topics(db, &linked, secret, true);
            let _ = tauri::Emitter::emit(app, "chat-connections-changed", ());
        }
        Action::Decide { thread: id, request_id, allow } => {
            let decided = match approval_target(&request_id) {
                ApprovalTarget::Chief(p) => crate::agents::chief::decide_from_chat(app, p, allow).map(Some),
                ApprovalTarget::Action(a) => crate::agents::toolbox::decide_from_chat(app, a, allow).map(Some),
                ApprovalTarget::Dep(d) => crate::agents::deps::decide_from_chat(app, d, allow).map(Some),
                ApprovalTarget::Permission => crate::permission_bridge::respond_to_permission_request_impl(app, &request_id, allow).map(|_| None),
            };
            let outcome = match decided {
                Ok(note) => format!("{}{}", if allow { "✅ Aprobado desde el chat" } else { "❌ Denegado desde el chat" }, note.map(|n| format!(" ({n})")).unwrap_or_default()),
                Err(_) => "Ya no estaba pendiente (se decidió en Hangar o expiró)".to_string(),
            };
            if let Ok(c) = db.0.lock() {
                let _ = close(&c, &id);
            }
            if let Some(t) = thread(&id) {
                let _ = edit(s, secret, &t.external_id, &format!("{outcome} — {}", t.title));
            }
        }
        Action::Topic { topic, text, message } => {
            let route = db.0.lock().ok().map(|c| {
                let machine = super::topics::machine_thread(&c, &s.id);
                let owner = if topic == 0 { None } else { super::topics::agent_of(&c, &s.id, topic) };
                if let Some(terminal) = (topic != 0).then(|| super::terminals::terminal_of_thread(&c, &s.id, topic)).flatten() {
                    return TopicRoute::Terminal(terminal);
                }
                match topic_route(topic, machine, owner.as_deref()) {
                    TopicRoute::Agent(id) => crate::agents::get(&c, &id).ok().map_or(TopicRoute::Ignore, |a| TopicRoute::To(Box::new(a))),
                    TopicRoute::Chief => crate::agents::chief::chief(&c).ok().flatten().map_or(TopicRoute::NoChief, |a| TopicRoute::To(Box::new(a))),
                    other => other,
                }
            });
            match route {
                Some(TopicRoute::To(agent)) => {
                    super::dispatch::chatting(&agent.id);
                    let from = crate::agents::autonomy::Party::user_chat(&super::kind_label(&s.kind));
                    if let Err(e) = crate::agents::channel::message_agent(app, &from, &agent, None, &text) {
                        log::warn!("chat topics: couldn't give {} the message — {e}", agent.name);
                    }
                }
                Some(TopicRoute::NoChief) => {
                    let machine = crate::bridge::session::machine_name(db);
                    let msg = Message {
                        title: format!("Hangar · {machine}"),
                        body: "Este PC no tiene jefe: crea un agente de tipo «jefe» en Hangar › Agentes y te responderá aquí.".into(),
                        footer: super::dispatch::footer(&machine),
                        buttons: None,
                        topic: (topic != 0).then_some(topic),
                        silent: false,
                    };
                    let _ = super::topics::post_in_topic(db, s, secret, &msg);
                }
                Some(TopicRoute::Terminal(terminal)) => super::terminals::on_text(app, s, secret, topic, &terminal, &text, message),
                _ => log::info!("chat topics: a message in a topic that isn't this PC's was left"),
            }
        }
        Action::Terminals { data } => super::terminals::on_button(app, s, secret, &data),
        Action::Answer { thread: _, to, text } => {
            let done = match &to {
                ReplyRef::Session(session) => crate::commands::sessions::send_message_blocking(app.clone(), session.clone(), text.clone()),
                ReplyRef::Terminal(terminal) => {
                    if let Some(agent) = crate::terminals::terminal_by_id(app, terminal).and_then(|i| i.agent) {
                        super::dispatch::chatting(&agent.id);
                    }
                    crate::agents::channel::deliver(app, terminal, &crate::agents::autonomy::Party::user(), &text).map(|_| ())
                }
                ReplyRef::Approval(_) => Ok(()),
            };
            if let Err(e) = done {
                log::warn!("chat replies: couldn't deliver an answer — {e}");
            }
        }
    }
    if let Ok(c) = db.0.lock() {
        flush_seen(&c);
    }
}

/// From the app's setup: the loop, forever (supervised by the caller).
pub fn pass(app: &AppHandle) {
    std::thread::sleep(EVERY);
    tick(app);
    if let Some(db) = app.try_state::<DbConnection>() {
        if let Ok(c) = db.0.lock() {
            flush_seen(&c);
        }
    }
}

/// Moves Telegram's offset past every update waiting now.
fn skip_old_updates(connection_id: &str, secret: &str) {
    let url = format!("{}/bot{secret}/getUpdates?timeout=0&offset=-1", super::telegram::API);
    let Ok(answer) = super::http::get("Telegram", &url) else { return };
    if let (Some(next), Ok(mut o)) = (telegram_updates(&answer).1, OFFSETS.lock()) {
        o.get_or_insert_with(HashMap::new).insert(connection_id.to_string(), next);
    }
}

/// The connection with that id, and its secret.
pub fn connection_and_secret(conn: &Connection, id: &str) -> Result<(Stored, String), String> {
    let s = super::stored(conn)?.into_iter().find(|s| s.id == id).ok_or("no such connection")?;
    let secret = crate::credential_vault::get(&s.credential_ref).map_err(|_| "its secret isn't in the keychain any more: paste it again".to_string())?;
    Ok((s, secret))
}

pub fn unlink(conn: &Connection, id: &str) -> Result<(), String> {
    let s = super::stored(conn)?.into_iter().find(|s| s.id == id).ok_or("no such connection")?;
    let mut config = s.config;
    config.extra.remove("linkedUser");
    config.extra.remove("linkedName");
    conn.execute("UPDATE chat_connections SET config_json = ?2 WHERE id = ?1", params![id, serde_json::to_string(&config).map_err(|e| e.to_string())?]).map_err(|e| e.to_string())?;
    conn.execute("UPDATE chat_threads SET closed_at = ?2 WHERE connection_id = ?1 AND closed_at IS NULL", params![id, chrono::Utc::now().to_rfc3339()]).map(|_| ()).map_err(|e| e.to_string())
}

/// An approval decided in Hangar: its messages in the chats say so and stop
/// waiting.
pub fn settled<R: Runtime>(app: &AppHandle<R>, request_id: &str, allow: bool) {
    let Some(db) = app.try_state::<DbConnection>() else { return };
    let pending: Vec<(Stored, Thread)> = {
        let Ok(conn) = db.0.lock() else { return };
        let Ok(all) = super::stored(&conn) else { return };
        all.into_iter()
            .flat_map(|s| open_threads(&conn, &s.id).unwrap_or_default().into_iter().filter(|t| t.kind == "approval" && t.reply_ref == request_id).map(move |t| (s.clone(), t)))
            .collect()
    };
    if pending.is_empty() {
        return;
    }
    if let Ok(conn) = db.0.lock() {
        for (_, t) in &pending {
            let _ = close(&conn, &t.id);
        }
    }
    std::thread::spawn(move || {
        for (s, t) in pending {
            if let Ok(secret) = crate::credential_vault::get(&s.credential_ref) {
                let _ = edit(&s, &secret, &t.external_id, &format!("{} en Hangar — {}", if allow { "✅ Aprobado" } else { "❌ Denegado" }, t.title));
            }
        }
    });
}

/// Whether any chat still waits on this ref (an approval announced before).
pub fn waiting_anywhere(conn: &Connection, reply: &ReplyRef) -> bool {
    conn.query_row("SELECT 1 FROM chat_threads WHERE reply_kind = ?1 AND reply_ref = ?2 AND closed_at IS NULL", params![reply.kind(), reply.id()], |_| Ok(()))
        .optional()
        .ok()
        .flatten()
        .is_some()
}

/// Whether a thread already exists for a ref (an approval announced once).
pub fn has_thread(conn: &Connection, connection_id: &str, reply: &ReplyRef) -> bool {
    conn.query_row("SELECT 1 FROM chat_threads WHERE connection_id = ?1 AND reply_kind = ?2 AND reply_ref = ?3 AND closed_at IS NULL", params![connection_id, reply.kind(), reply.id()], |_| Ok(()))
        .optional()
        .ok()
        .flatten()
        .is_some()
}

#[cfg(test)]
mod tests;
