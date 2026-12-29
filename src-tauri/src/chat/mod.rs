//! Chat connections: Slack, Microsoft Teams, Discord, Telegram and Google
//! Chat. This first stage only *announces*: what lands in Hangar's own
//! notifications also goes to every enabled connection that wants that kind
//! of event, with the machine's name, whatever the OS notifications say.
//!
//! One connection per row and one adapter per `kind`, as the docs sources
//! (`crate::knowledge_sources`): the secret — a webhook address or a bot
//! token — lives in the keychain, and the view only says whether there is one.
//! Connections are this machine's, like the accounts.

pub mod discord;
pub mod dispatch;
pub mod google_chat;
pub mod http;
pub mod mcp;
pub mod replies;
pub mod slack;
pub mod teams;
pub mod telegram;
pub mod terminals;
pub mod topics;

use crate::db::DbConnection;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Created at every start, idempotent, rather than as a numbered migration:
/// another branch owns the next migration numbers, and the runner keys off
/// `PRAGMA user_version`.
pub const DDL: &str = "CREATE TABLE IF NOT EXISTS chat_connections (
  id             TEXT PRIMARY KEY,
  kind           TEXT NOT NULL,
  label          TEXT NOT NULL,
  credential_ref TEXT NOT NULL,
  config_json    TEXT NOT NULL DEFAULT '{}',
  enabled        INTEGER NOT NULL DEFAULT 1,
  created_at     TEXT NOT NULL
);";

pub fn ensure_tables(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(DDL).map_err(|e| format!("could not create chat_connections: {e}"))?;
    conn.execute_batch(replies::DDL).map_err(|e| format!("could not create chat_threads: {e}"))?;
    conn.execute_batch(topics::DDL).map_err(|e| format!("could not create chat_topics: {e}"))?;
    conn.execute_batch(terminals::DDL).map_err(|e| format!("could not create chat_terminal_topics: {e}"))?;
    terminals::started();
    upgrade_events(conn)
}

/// What can be announced, by who caused it (`dispatch::category`):
/// `approval` (a permission, or a proposal from an agent you're talking to)
/// and `agent` (the answer to something you wrote) are yours; `auto` is the
/// agents working on their own (rounds, proposals, «X did…»), and `pr`,
/// `task`, `factory` and `account` come from elsewhere.
pub const CATEGORIES: [&str; 7] = ["approval", "agent", "auto", "pr", "task", "factory", "account"];
/// Only what you caused: the rest stays in Hangar's bell.
pub const DEFAULT_EVENTS: [&str; 2] = ["approval", "agent"];
/// The `events` of a connection saved before 0.30 meant «by kind»; they go
/// back to [`DEFAULT_EVENTS`] once, and this marks it done.
pub const EVENTS_VERSION: i64 = 2;

/// What isn't secret about a connection. Unknown fields are kept, for the
/// stages that add replies and agents.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChatConfig {
    /// `webhook` or `bot`.
    pub mode: String,
    /// The channel (Slack, Discord) or chat (Telegram) a bot posts in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(default = "default_events")]
    pub events: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn default_events() -> Vec<String> {
    DEFAULT_EVENTS.iter().map(|s| s.to_string()).collect()
}

impl ChatConfig {
    pub fn channel(&self) -> Option<&str> {
        self.channel_id.as_deref().map(str::trim).filter(|c| !c.is_empty())
    }

    pub fn wants(&self, category: &str) -> bool {
        self.events.iter().any(|e| e == category)
    }

    /// Brings `events` to [`EVENTS_VERSION`]: an older connection had every
    /// kind on, which sent PRs and the agents' rounds at all hours. Whether
    /// anything changed.
    pub fn upgrade_events(&mut self) -> bool {
        if self.extra.get("eventsV").and_then(Value::as_i64).unwrap_or(0) >= EVENTS_VERSION {
            return false;
        }
        self.events = default_events();
        self.extra.insert("eventsV".into(), Value::from(EVENTS_VERSION));
        true
    }
}

/// Once per database: every connection's `events` to [`EVENTS_VERSION`].
pub fn upgrade_events(conn: &Connection) -> Result<(), String> {
    for mut s in stored(conn)? {
        if s.config.upgrade_events() {
            let json = serde_json::to_string(&s.config).map_err(|e| e.to_string())?;
            conn.execute("UPDATE chat_connections SET config_json = ?2 WHERE id = ?1", params![s.id, json]).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// One message, the same for every service.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Message {
    pub title: String,
    pub body: String,
    /// «Hangar · <machine>».
    pub footer: String,
    /// Approve / deny buttons, as their callback data (Telegram only; the
    /// others answer with a reaction).
    pub buttons: Option<(String, String)>,
    /// Spec 14: the forum topic it goes to (Telegram's `message_thread_id`),
    /// one per agent when the connection has topics on.
    pub topic: Option<i64>,
    /// Arrives without a sound (Telegram's `disable_notification`): the
    /// answer to something typed at the Mac while the user is there.
    pub silent: bool,
}

/// Checks a connection before it's stored.
pub fn validate(kind: &str, config: &ChatConfig, secret: &str) -> Result<(), String> {
    if let Some(bad) = config.events.iter().find(|e| !CATEGORIES.contains(&e.as_str())) {
        return Err(format!("unknown event «{bad}»"));
    }
    match kind {
        "slack" => slack::validate(config, secret),
        "teams" => teams::validate(config, secret),
        "discord" => discord::validate(config, secret),
        "telegram" => telegram::validate(config, secret),
        "google_chat" => google_chat::validate(config, secret),
        other => Err(format!("unknown chat service «{other}»")),
    }
}

/// The request one message makes, without sending it.
pub fn request(kind: &str, config: &ChatConfig, secret: &str, msg: &Message) -> Result<http::Request, String> {
    Ok(match kind {
        "slack" => slack::request(config, secret, msg),
        "teams" => teams::request(config, secret, msg),
        "discord" => discord::request(config, secret, msg),
        "telegram" => telegram::request(config, secret, msg),
        "google_chat" => google_chat::request(config, secret, msg),
        other => return Err(format!("unknown chat service «{other}»")),
    })
}

pub fn service_name(kind: &str) -> &'static str {
    match kind {
        "slack" => "Slack",
        "teams" => "Teams",
        "discord" => "Discord",
        "telegram" => "Telegram",
        "google_chat" => "Google Chat",
        _ => "the chat",
    }
}

pub fn send(kind: &str, config: &ChatConfig, secret: &str, msg: &Message) -> Result<(), String> {
    post(kind, config, secret, msg).map(|_| ())
}

/// Sends, and returns the id the service gave the message, when it gives one
/// (Telegram, and Slack and Discord bots): what a reply is matched against.
pub fn post(kind: &str, config: &ChatConfig, secret: &str, msg: &Message) -> Result<Option<String>, String> {
    let answer = http::post(service_name(kind), &request(kind, config, secret, msg)?)?;
    Ok(external_id(kind, &answer))
}

/// The id of a sent message in the service's answer.
pub fn external_id(kind: &str, answer: &Value) -> Option<String> {
    let v = match kind {
        "telegram" => answer.get("result").and_then(|r| r.get("message_id")),
        "slack" => answer.get("ts"),
        "discord" => answer.get("id"),
        _ => None,
    }?;
    Some(v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
}

// ---------------------------------------------------------------- store

/// A connection as the screen sees it: never the secret.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChatConnectionView {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub config: ChatConfig,
    pub enabled: bool,
    pub has_credential: bool,
    pub created_at: String,
    /// It can answer (Telegram, Slack and Discord bots).
    pub can_reply: bool,
    /// Why it can't receive answers now (another reader of the bot…).
    pub reply_trouble: Option<String>,
}

/// A stored connection, with where its secret is.
#[derive(Debug, Clone, PartialEq)]
pub struct Stored {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub credential_ref: String,
    pub config: ChatConfig,
    pub enabled: bool,
    pub created_at: String,
}

pub fn stored(conn: &Connection) -> Result<Vec<Stored>, String> {
    let mut stmt = conn.prepare("SELECT id, kind, label, credential_ref, config_json, enabled, created_at FROM chat_connections ORDER BY created_at").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            let config: String = r.get(4)?;
            Ok(Stored {
                id: r.get(0)?,
                kind: r.get(1)?,
                label: r.get(2)?,
                credential_ref: r.get(3)?,
                config: serde_json::from_str(&config).unwrap_or(ChatConfig { mode: "webhook".into(), channel_id: None, events: default_events(), extra: Map::new() }),
                enabled: r.get(5)?,
                created_at: r.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

pub fn view(s: &Stored, has_credential: bool) -> ChatConnectionView {
    ChatConnectionView {
        id: s.id.clone(),
        kind: s.kind.clone(),
        label: s.label.clone(),
        config: s.config.clone(),
        enabled: s.enabled,
        has_credential,
        created_at: s.created_at.clone(),
        can_reply: replies::can_reply(&s.kind, &s.config),
        reply_trouble: replies::trouble(&s.id),
    }
}

fn by_id(conn: &Connection, id: &str) -> Result<Option<Stored>, String> {
    Ok(stored(conn)?.into_iter().find(|s| s.id == id))
}

/// The secret to use: what was typed, or — blank — what is stored. The form
/// never gets the secret back, so blank is the normal state of an edit.
pub fn secret_to_use(typed: Option<&str>, stored: impl FnOnce() -> Option<String>) -> Option<String> {
    match typed.map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => Some(t.to_string()),
        None => stored(),
    }
}

#[tauri::command]
pub fn list_chat_connections(db: tauri::State<DbConnection>) -> Result<Vec<ChatConnectionView>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    Ok(stored(&conn)?.iter().map(|s| view(s, crate::credential_vault::has(&s.credential_ref))).collect())
}

/// Adds or updates a connection, checked before anything is stored.
#[tauri::command]
pub async fn save_chat_connection<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    id: Option<String>,
    kind: String,
    label: String,
    secret: Option<String>,
    mut config: ChatConfig,
    enabled: Option<bool>,
) -> Result<ChatConnectionView, String> {
    // What the user picks now is already by who caused it.
    config.extra.insert("eventsV".into(), Value::from(EVENTS_VERSION));
    crate::blocking::run_blocking(move || {
        use tauri::Manager;
        let db = app.state::<DbConnection>();
        let existing = match &id {
            Some(id) => {
                let conn = db.0.lock().map_err(|e| e.to_string())?;
                by_id(&conn, id)?
            }
            None => None,
        };
        if let Some(e) = &existing {
            if e.kind != kind {
                return Err("a connection doesn't change service: make a new one".into());
            }
        }
        let secret = secret_to_use(secret.as_deref(), || existing.as_ref().and_then(|e| crate::credential_vault::get(&e.credential_ref).ok()))
            .ok_or_else(|| format!("{} needs its webhook address or token", service_name(&kind)))?;
        validate(&kind, &config, &secret)?;
        let reference = existing.as_ref().map(|e| e.credential_ref.clone()).unwrap_or_else(|| format!("chat-connection-{}", uuid::Uuid::new_v4()));
        crate::credential_vault::store(&reference, &secret)?;
        let id = id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let label = if label.trim().is_empty() { service_name(&kind).to_string() } else { label.trim().to_string() };
        let enabled = enabled.unwrap_or_else(|| existing.as_ref().is_none_or(|e| e.enabled));
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO chat_connections (id, kind, label, credential_ref, config_json, enabled, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET label = ?3, config_json = ?5, enabled = ?6",
            params![id, kind, label, reference, serde_json::to_string(&config).map_err(|e| e.to_string())?, enabled, chrono::Utc::now().to_rfc3339()],
        )
        .map_err(|e| e.to_string())?;
        // Another chat: the agents' topics were the old one's.
        if existing.as_ref().is_some_and(|e| e.config.channel() != config.channel()) {
            conn.execute("DELETE FROM chat_topics WHERE connection_id = ?1", params![id]).map_err(|e| e.to_string())?;
        }
        replies::retry_topics(&id);
        let s = by_id(&conn, &id)?.ok_or("the connection vanished as it was saved")?;
        Ok(view(&s, true))
    })
    .await?
}

#[tauri::command]
pub fn set_chat_connection_enabled(db: tauri::State<DbConnection>, id: String, enabled: bool) -> Result<(), String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    conn.execute("UPDATE chat_connections SET enabled = ?2 WHERE id = ?1", params![id, enabled]).map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn delete_chat_connection(db: tauri::State<DbConnection>, id: String) -> Result<(), String> {
    let reference: Option<String> = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        let r = conn.query_row("SELECT credential_ref FROM chat_connections WHERE id = ?1", params![id], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM chat_connections WHERE id = ?1", params![id]).map_err(|e| e.to_string())?;
        r
    };
    if let Some(r) = reference {
        let _ = crate::credential_vault::delete(&r);
    }
    Ok(())
}

/// Sends «Hangar conectado ✓» through it, now.
#[tauri::command]
pub async fn test_chat_connection<R: tauri::Runtime>(app: tauri::AppHandle<R>, id: String) -> Result<(), String> {
    crate::blocking::run_blocking(move || {
        use tauri::Manager;
        let db = app.state::<DbConnection>();
        let s = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            by_id(&conn, &id)?.ok_or("no such connection")?
        };
        let secret = crate::credential_vault::get(&s.credential_ref).map_err(|_| "its secret isn't in the keychain any more: paste it again".to_string())?;
        let msg = Message { title: "Hangar conectado ✓".into(), body: format!("Los avisos de Hangar llegarán aquí ({}).", s.label), footer: dispatch::footer(&crate::bridge::session::machine_name(&db)), buttons: None, topic: None, silent: false };
        send(&s.kind, &s.config, &secret, &msg)
    })
    .await?
}

/// The chats that wrote to a Telegram bot: with a new token, or the stored
/// one of `id` when the token is left blank.
#[tauri::command]
pub async fn discover_telegram_chat<R: tauri::Runtime>(app: tauri::AppHandle<R>, id: Option<String>, token: Option<String>) -> Result<Vec<telegram::FoundChat>, String> {
    crate::blocking::run_blocking(move || {
        use tauri::Manager;
        let db = app.state::<DbConnection>();
        let stored_ref = match &id {
            Some(id) => {
                let conn = db.0.lock().map_err(|e| e.to_string())?;
                by_id(&conn, id)?.map(|s| s.credential_ref)
            }
            None => None,
        };
        let secret = secret_to_use(token.as_deref(), || stored_ref.and_then(|r| crate::credential_vault::get(&r).ok())).ok_or("paste the bot's token first")?;
        let chats = telegram::discover(&secret)?;
        if chats.is_empty() {
            return Err("nobody wrote to the bot yet: open it in Telegram, send it anything, and try again".into());
        }
        Ok(chats)
    })
    .await?
}

/// Posts «reply hangar to link» in the connection's chat.
#[tauri::command]
pub async fn link_chat_connection<R: tauri::Runtime>(app: tauri::AppHandle<R>, id: String) -> Result<(), String> {
    crate::blocking::run_blocking(move || {
        use tauri::Manager;
        let db = app.state::<DbConnection>();
        let (s, secret) = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            replies::connection_and_secret(&conn, &id)?
        };
        if !replies::can_reply(&s.kind, &s.config) {
            return Err(format!("{} can't answer from the chat in this mode", service_name(&s.kind)));
        }
        if !replies::replies_on(&s.config) {
            return Err("turn on «Permitir responder desde este chat» first".into());
        }
        replies::ask_link(&db, &s, &secret)
    })
    .await?
}

/// Forgets the linked user: nobody answers from the chat until linked again.
#[tauri::command]
pub fn unlink_chat_connection(db: tauri::State<DbConnection>, id: String) -> Result<(), String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    replies::unlink(&conn, &id)
}

#[cfg(test)]
mod tests;

/// A chat kind as the user reads it: «Telegram», «Discord».
pub fn kind_label(kind: &str) -> String {
    let mut chars = kind.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}
