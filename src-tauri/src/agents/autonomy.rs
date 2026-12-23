//! Spec 14: how far the agents go by themselves, and the record of it.
//!
//! - **Parar todo**: one switch that stops every autonomous step — no «act»,
//!   no message between agents, no automatic assignment — until the user
//!   turns it back on. What was on its way becomes a proposal.
//! - **Hourly limit**: an agent that acts more than this in an hour is
//!   stopped there (its next steps become proposals), so a loop can't run away.
//! - **The record**: every message between agents, the user and Hangar goes
//!   to `agent_messages`. It is the audit log and each agent's conversation.
//! - **¿Dónde te aviso?**: where questions and permissions reach the user.
//!
//! Stored in `app_settings`, key by key, so nothing else in the settings has
//! to know about it.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

const PAUSED: &str = "autonomy_paused";
const HOURLY: &str = "autonomy_hourly_limit";
const CHANNEL: &str = "agents_channel";
const NOTIFY: &str = "autonomy_notify";
const STRICT: &str = "chief_strict";
const ROUNDS: &str = "chief_rounds";
pub const DEFAULT_HOURLY: i64 = 30;

/// Who wrote or gets a message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Party {
    /// `agent`, `user`, `hangar`.
    pub kind: String,
    pub id: String,
    pub label: String,
}

impl Party {
    pub fn agent(id: &str, name: &str) -> Party {
        Party { kind: "agent".into(), id: id.into(), label: name.into() }
    }
    pub fn user() -> Party {
        Party { kind: "user".into(), id: String::new(), label: "you".into() }
    }
    /// The user, writing from a chat (`super::channel::CHAT`).
    pub fn user_chat(chat: &str) -> Party {
        Party { kind: "user".into(), id: super::channel::CHAT.into(), label: chat.into() }
    }
    pub fn hangar() -> Party {
        Party { kind: "hangar".into(), id: String::new(), label: "Hangar".into() }
    }
}

/// Where the user is told, and what happens when nobody answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NotifyWhere {
    /// The macOS notification and Hangar's own panel.
    pub mac: bool,
    /// The connected chats: `always`, `away` (only when the Mac has been idle
    /// `away_minutes`) or `never`.
    pub chat: String,
    pub away_minutes: i64,
    /// What a permission nobody answers ends as: `deny` (and the agent
    /// waits), or `keep` (it stays in the inbox until the session ends).
    /// Never approved by itself.
    pub unanswered: String,
}

impl Default for NotifyWhere {
    fn default() -> Self {
        NotifyWhere { mac: true, chat: "away".into(), away_minutes: 5, unanswered: "deny".into() }
    }
}

/// Everything the Autonomía panel shows and edits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Autonomy {
    pub paused: bool,
    pub hourly_limit: i64,
    /// Messages reach a Claude agent through Hangar's channel (they wake an
    /// idle session) instead of being typed into its terminal.
    pub channel: bool,
    pub notify: NotifyWhere,
    /// The chief reviews every assignment before it happens, instead of only
    /// what the rules don't settle.
    pub strict: bool,
    /// Local times (`HH:MM`) of the chief's rounds over the backlog. Empty: none.
    pub rounds: Vec<String>,
}

impl Default for Autonomy {
    fn default() -> Self {
        Autonomy { paused: false, hourly_limit: DEFAULT_HOURLY, channel: true, notify: NotifyWhere::default(), strict: false, rounds: vec!["08:00".into(), "18:00".into()] }
    }
}

fn read(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM app_settings WHERE key = ?1", params![key], |r| r.get(0)).optional().ok().flatten()
}

fn write(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute("INSERT INTO app_settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2", params![key, value]).map(|_| ()).map_err(|e| e.to_string())
}

pub fn load(conn: &Connection) -> Autonomy {
    let d = Autonomy::default();
    Autonomy {
        paused: read(conn, PAUSED).is_some_and(|v| v == "1"),
        hourly_limit: read(conn, HOURLY).and_then(|v| v.parse().ok()).unwrap_or(d.hourly_limit),
        channel: read(conn, CHANNEL).map(|v| v != "off").unwrap_or(d.channel),
        notify: read(conn, NOTIFY).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or(d.notify),
        strict: read(conn, STRICT).is_some_and(|v| v == "1"),
        rounds: read(conn, ROUNDS).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or(d.rounds),
    }
}

/// `HH:MM`, 00:00–23:59.
pub fn valid_time(t: &str) -> bool {
    let Some((h, m)) = t.split_once(':') else { return false };
    h.len() == 2 && m.len() == 2 && h.parse::<u32>().is_ok_and(|h| h < 24) && m.parse::<u32>().is_ok_and(|m| m < 60)
}

pub fn save(conn: &Connection, a: &Autonomy) -> Result<Autonomy, String> {
    if !(1..=500).contains(&a.hourly_limit) {
        return Err("the hourly limit goes from 1 to 500".into());
    }
    if !["always", "away", "never"].contains(&a.notify.chat.as_str()) || !["deny", "keep"].contains(&a.notify.unanswered.as_str()) {
        return Err("unknown notice option".into());
    }
    if let Some(bad) = a.rounds.iter().find(|t| !valid_time(t)) {
        return Err(format!("«{bad}» isn't a time (HH:MM)"));
    }
    write(conn, PAUSED, if a.paused { "1" } else { "0" })?;
    write(conn, HOURLY, &a.hourly_limit.to_string())?;
    write(conn, CHANNEL, if a.channel { "on" } else { "off" })?;
    write(conn, NOTIFY, &serde_json::to_string(&a.notify).map_err(|e| e.to_string())?)?;
    write(conn, STRICT, if a.strict { "1" } else { "0" })?;
    let mut rounds = a.rounds.clone();
    rounds.sort();
    rounds.dedup();
    write(conn, ROUNDS, &serde_json::to_string(&rounds).map_err(|e| e.to_string())?)?;
    Ok(load(conn))
}

pub fn set_paused(conn: &Connection, paused: bool) -> Result<(), String> {
    write(conn, PAUSED, if paused { "1" } else { "0" })
}

/// Whether the agent may act by itself right now, and why not.
pub fn may_act(conn: &Connection, agent_id: &str) -> Result<(), String> {
    let a = load(conn);
    if a.paused {
        return Err("the user stopped every agent's autonomy (Parar todo)".into());
    }
    let done = acts_last_hour(conn, agent_id);
    if done >= a.hourly_limit {
        return Err(format!("it reached its limit of {} autonomous steps in an hour", a.hourly_limit));
    }
    Ok(())
}

/// Its autonomous steps in the last hour: messages it sent and things it did.
pub fn acts_last_hour(conn: &Connection, agent_id: &str) -> i64 {
    let since = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    let messages: i64 = conn
        .query_row("SELECT COUNT(*) FROM agent_messages WHERE from_kind = 'agent' AND from_id = ?1 AND to_kind = 'agent' AND created_at > ?2", params![agent_id, since], |r| r.get(0))
        .unwrap_or(0);
    let actions: i64 = conn
        .query_row("SELECT COUNT(*) FROM agent_actions WHERE agent_id = ?1 AND tool != 'message_agent' AND note LIKE 'auto:%' AND decided_at > datetime('now', '-1 hour')", params![agent_id], |r| r.get(0))
        .unwrap_or(0);
    messages + actions
}

/// One line of the record.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Logged {
    pub id: String,
    pub from: Party,
    pub to: Party,
    pub text: String,
    /// `channel`, `terminal`, `chat`, `proposal`, `inbox`…
    pub via: String,
    /// `sent`, `queued`, `proposed`, `failed`.
    pub state: String,
    pub created_at: String,
}

pub fn log(conn: &Connection, from: &Party, to: &Party, text: &str, via: &str, state: &str) -> Result<String, String> {
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO agent_messages (id, from_kind, from_id, from_label, to_kind, to_id, to_label, text, via, state, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![id, from.kind, from.id, from.label, to.kind, to.id, to.label, text, via, state, chrono::Utc::now().to_rfc3339()],
    )
    .map_err(|e| e.to_string())?;
    Ok(id)
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Logged> {
    Ok(Logged {
        id: r.get(0)?,
        from: Party { kind: r.get(1)?, id: r.get(2)?, label: r.get(3)? },
        to: Party { kind: r.get(4)?, id: r.get(5)?, label: r.get(6)? },
        text: r.get(7)?,
        via: r.get(8)?,
        state: r.get(9)?,
        created_at: r.get(10)?,
    })
}

const COLUMNS: &str = "id, from_kind, from_id, from_label, to_kind, to_id, to_label, text, via, state, created_at";

/// An agent's conversation: what it sent and got, oldest first.
pub fn conversation(conn: &Connection, agent_id: &str, limit: i64) -> Result<Vec<Logged>, String> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {COLUMNS} FROM (SELECT {COLUMNS} FROM agent_messages WHERE (from_kind = 'agent' AND from_id = ?1) OR (to_kind = 'agent' AND to_id = ?1) ORDER BY created_at DESC LIMIT ?2) ORDER BY created_at"
        ))
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map(params![agent_id, limit], row).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    Ok(rows)
}

/// The whole record, newest first: the timeline.
pub fn timeline(conn: &Connection, limit: i64) -> Result<Vec<Logged>, String> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM agent_messages ORDER BY created_at DESC LIMIT ?1")).map_err(|e| e.to_string())?;
    let rows = stmt.query_map(params![limit], row).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    Ok(rows)
}

/// Seconds since the user last touched the Mac (keyboard or mouse), when
/// macOS says it.
pub fn idle_seconds() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/sbin/ioreg").args(["-c", "IOHIDSystem", "-d", "4"]).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().find(|l| l.contains("\"HIDIdleTime\""))?;
        let nanos: u64 = line.rsplit('=').next()?.trim().parse().ok()?;
        Some(nanos / 1_000_000_000)
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Whether a notice goes to the chats too, by «¿Dónde te aviso?».
pub fn chat_now(notify: &NotifyWhere, idle: Option<u64>) -> bool {
    match notify.chat.as_str() {
        "always" => true,
        "never" => false,
        // Unknown idle time: better twice than never.
        _ => idle.is_none_or(|s| s >= (notify.away_minutes.max(0) as u64) * 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        crate::db::run_migrations(&conn).unwrap();
        conn
    }

    #[test]
    fn settings_round_trip_and_refuse_nonsense() {
        let c = conn();
        assert_eq!(load(&c), Autonomy::default());
        let mut a = Autonomy::default();
        a.hourly_limit = 5;
        a.rounds = vec!["18:00".into(), "08:30".into(), "08:30".into()];
        a.notify.chat = "always".into();
        let saved = save(&c, &a).unwrap();
        assert_eq!(saved.rounds, vec!["08:30".to_string(), "18:00".to_string()]);
        assert_eq!(saved.notify.chat, "always");
        a.rounds = vec!["8h".into()];
        assert!(save(&c, &a).is_err());
        a.rounds = vec![];
        a.hourly_limit = 0;
        assert!(save(&c, &a).is_err());
    }

    #[test]
    fn stop_all_and_the_hourly_limit_stop_acting() {
        let c = conn();
        assert!(may_act(&c, "a1").is_ok());
        set_paused(&c, true).unwrap();
        assert!(may_act(&c, "a1").unwrap_err().contains("Parar todo"));
        set_paused(&c, false).unwrap();
        let mut a = load(&c);
        a.hourly_limit = 2;
        save(&c, &a).unwrap();
        let me = Party::agent("a1", "Analyzer");
        let dev = Party::agent("a2", "Dev");
        log(&c, &me, &dev, "fix !413", "channel", "sent").unwrap();
        log(&c, &me, &Party::user(), "done", "chat", "sent").unwrap();
        assert!(may_act(&c, "a1").is_ok(), "telling the user doesn't count");
        log(&c, &me, &dev, "and the test", "channel", "sent").unwrap();
        assert!(may_act(&c, "a1").unwrap_err().contains("limit of 2"));
        assert!(may_act(&c, "a2").is_ok(), "per agent");
        let talk = conversation(&c, "a2", 10).unwrap();
        assert_eq!(talk.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), vec!["fix !413", "and the test"]);
    }

    #[test]
    fn chats_hear_it_when_the_user_is_away() {
        let n = NotifyWhere::default();
        assert!(!chat_now(&n, Some(30)), "at the Mac: the Mac first");
        assert!(chat_now(&n, Some(301)));
        assert!(chat_now(&n, None));
        assert!(chat_now(&NotifyWhere { chat: "always".into(), ..n.clone() }, Some(0)));
        assert!(!chat_now(&NotifyWhere { chat: "never".into(), ..n }, Some(9999)));
    }
}
