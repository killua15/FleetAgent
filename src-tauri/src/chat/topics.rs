//! Spec 14: one Telegram topic per agent.
//!
//! In a supergroup with Topics on, where the bot is an admin that can manage
//! topics, each agent gets its own topic the first time it has something to
//! say (`createForumTopic`), and the general one keeps Hangar's and the
//! chief's. What the linked user writes in an agent's topic goes to that
//! agent: it wakes, or Hangar opens its desk.
//!
//! Off unless the connection turns it on (`topics`), and Telegram only.

use super::{ChatConfig, Stored};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub const DDL: &str = "CREATE TABLE IF NOT EXISTS chat_topics (
  connection_id TEXT NOT NULL REFERENCES chat_connections(id) ON DELETE CASCADE,
  agent_id      TEXT NOT NULL,
  thread_id     INTEGER NOT NULL,
  name          TEXT NOT NULL DEFAULT '',
  created_at    TEXT NOT NULL,
  PRIMARY KEY (connection_id, agent_id)
);";

pub fn on(kind: &str, config: &ChatConfig) -> bool {
    kind == "telegram" && config.extra.get("topics").and_then(Value::as_bool).unwrap_or(false)
}

pub fn thread_of(conn: &Connection, connection_id: &str, agent_id: &str) -> Option<i64> {
    conn.query_row("SELECT thread_id FROM chat_topics WHERE connection_id = ?1 AND agent_id = ?2", params![connection_id, agent_id], |r| r.get(0)).optional().ok().flatten()
}

pub fn agent_of(conn: &Connection, connection_id: &str, thread_id: i64) -> Option<String> {
    conn.query_row("SELECT agent_id FROM chat_topics WHERE connection_id = ?1 AND thread_id = ?2", params![connection_id, thread_id], |r| r.get(0)).optional().ok().flatten()
}

pub fn remember(conn: &Connection, connection_id: &str, agent_id: &str, thread_id: i64, name: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO chat_topics (connection_id, agent_id, thread_id, name, created_at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(connection_id, agent_id) DO UPDATE SET thread_id = ?3, name = ?4",
        params![connection_id, agent_id, thread_id, name, chrono::Utc::now().to_rfc3339()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// `createForumTopic`'s body: the agent's name, and a colour Telegram allows.
pub fn create_request(chat: &str, name: &str) -> Value {
    // The six icon colours Telegram accepts for a topic.
    const COLORS: [i64; 6] = [0x6FB9F0, 0xFFD67E, 0xCB86DB, 0x8EEE98, 0xFF93B2, 0xFB6F5F];
    let color = COLORS[name.bytes().map(usize::from).sum::<usize>() % COLORS.len()];
    json!({ "chat_id": chat, "name": name.chars().take(128).collect::<String>(), "icon_color": color })
}

/// The agent's topic, created the first time. `None` when topics are off or
/// Telegram refused (not a forum, the bot can't manage topics): the message
/// then goes to the general topic.
pub fn ensure(db: &crate::db::DbConnection, s: &Stored, secret: &str, agent_id: &str, agent_name: &str) -> Option<i64> {
    if !on(&s.kind, &s.config) {
        return None;
    }
    if let Some(id) = db.0.lock().ok().and_then(|c| thread_of(&c, &s.id, agent_id)) {
        return Some(id);
    }
    let chat = s.config.channel()?;
    let req = super::http::Request { url: format!("{}/bot{secret}/createForumTopic", super::telegram::API), headers: vec![], body: create_request(chat, agent_name) };
    match super::http::post("Telegram", &req) {
        Ok(answer) => {
            let id = answer.pointer("/result/message_thread_id").and_then(Value::as_i64)?;
            if let Ok(c) = db.0.lock() {
                let _ = remember(&c, &s.id, agent_id, id, agent_name);
            }
            Some(id)
        }
        Err(e) => {
            log::warn!("chat topics: couldn't create {agent_name}'s topic on {} — {e}", s.label);
            None
        }
    }
}

/// The agent a notification is about: its target is `agents` with
/// `talk:<agent id>`.
pub fn agent_of_target(target: Option<&crate::notifications::Target>) -> Option<String> {
    let t = target?;
    (t.kind == "agents").then_some(())?;
    t.id.as_deref()?.strip_prefix("talk:").map(str::to_string)
}
