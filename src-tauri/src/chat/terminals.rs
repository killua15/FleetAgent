//! This PC's terminals in Telegram: one topic per terminal that isn't an
//! agent's (an agent's terminal already speaks in its agent's topic), named
//! «⌨ <project> · <terminal>».
//!
//! A topic holds one status card, edited in place without a sound (working,
//! waiting, asking), and gets new messages only for what the user started:
//! what they write there is typed into the terminal (👀), and when its turn
//! ends its answer — Claude's own words from the transcript, or a shell's new
//! lines — comes back as a reply (👍). A turn typed at the Mac answers there
//! too, quietly while the user is at the Mac. A menu on the screen («1. Yes /
//! 2. … / 3. No») comes with its options as buttons.
//!
//! One way only: opening, renaming or closing a terminal in Hangar makes,
//! renames or deletes its topic; nothing deleted in Telegram ever closes or
//! deletes anything in Hangar — Hangar makes the topic again.
//!
//! Everything here runs off the caller's thread and keeps to
//! [`PER_MINUTE`] calls a minute per connection: Telegram lets a bot send
//! 20 messages a minute to a group, and the permissions and notices need
//! the rest. Only the linked user, in the connection's own chat, gets here
//! (`replies::decide`).

use super::Stored;
use crate::db::DbConnection;
use crate::terminals::TerminalInfo;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::AppHandle;

/// The old single «🗂 Terminales» topic's table (0.27) goes; each terminal's
/// topic is kept here.
pub const DDL: &str = "DROP TABLE IF EXISTS chat_terminal_board;
CREATE TABLE IF NOT EXISTS chat_terminal_topics (
  connection_id   TEXT NOT NULL REFERENCES chat_connections(id) ON DELETE CASCADE,
  terminal_id     TEXT NOT NULL,
  thread_id       INTEGER NOT NULL,
  name            TEXT NOT NULL DEFAULT '',
  view_message_id INTEGER NOT NULL DEFAULT 0,
  created_at      TEXT NOT NULL,
  PRIMARY KEY (connection_id, terminal_id)
);";

/// Calls a minute these topics may make, per connection.
pub const PER_MINUTE: usize = 10;
/// A card nobody asked for (a turn the user didn't start) refreshes at most
/// this often.
const WAITING_EVERY: Duration = Duration::from_secs(30);
/// A launch that never restores (no terminals screen) counts as restored
/// after this long, so orphan topics still go.
const RESTORE_GRACE: Duration = Duration::from_secs(180);
/// How long a burst of changes waits before the one sync it adds up to.
const SETTLE: Duration = Duration::from_millis(1500);
/// The view's lines, and its ceiling (Telegram allows 4096 per message).
const VIEW_LINES: usize = 25;
const VIEW_CHARS: usize = 3500;
/// Callback data of a key: `tk:<key>:<terminal id>`.
const KEY: &str = "tk:";

/// A terminal's topic name: «⌨ tms-server · Dev TMS».
pub fn topic_name(place: &str, name: &str) -> String {
    format!("⌨ {place} · {name}").chars().take(128).collect()
}

/// Whether a terminal gets its own topic: not when an agent runs in it
/// (its agent's topic is where it speaks).
pub fn gets_topic(t: &TerminalInfo) -> bool {
    t.agent.is_none()
}

/// Where a terminal works, as the user knows it: the Hangar project whose
/// folder holds `cwd` (the deepest, for nested ones), or «📂 <folder>» when
/// it's in none. Every place that names a terminal in Telegram uses this.
pub fn place(projects: &[(String, String)], cwd: &str) -> String {
    let cwd = if cwd.len() > 1 { cwd.trim_end_matches('/') } else { cwd };
    let under = |path: &str| {
        let path = path.trim_end_matches('/');
        !path.is_empty() && (cwd == path || cwd.starts_with(&format!("{path}/")))
    };
    match projects.iter().filter(|(_, path)| under(path)).max_by_key(|(_, path)| path.trim_end_matches('/').len()) {
        Some((name, _)) => name.clone(),
        None => {
            let folder = cwd.rsplit('/').next().filter(|f| !f.is_empty()).unwrap_or("/");
            format!("📂 {folder}")
        }
    }
}


/// What a key types into the terminal: Enter, Esc, ^C, or a menu's digit.
pub fn bytes(key: &str) -> Option<&'static str> {
    Some(match key {
        "enter" => "\r",
        "esc" => "\x1b",
        "ctrlc" => "\x03",
        "1" => "1",
        "2" => "2",
        "3" => "3",
        "4" => "4",
        "5" => "5",
        "6" => "6",
        "7" => "7",
        "8" => "8",
        "9" => "9",
        _ => return None,
    })
}


/// A reply in the topic carries what it answered (`replies::with_quote`);
/// the terminal gets only what was written.
pub fn unquote(text: &str) -> &str {
    match text.strip_prefix("(respondiendo a «").and_then(|rest| rest.split_once("») ")) {
        Some((_, typed)) => typed,
        None => text,
    }
}

fn clean_lines(tail: &str) -> Vec<String> {
    crate::agents::toolbox::strip_ansi(tail).lines().map(|l| l.trim_end().to_string()).filter(|l| !l.trim().is_empty()).collect()
}

/// The screen of one terminal: its name, project and last lines — only when
/// asked for (📺).
pub fn view_text(name: &str, place: &str, tail: &str) -> String {
    let lines = clean_lines(tail);
    let mut last = lines[lines.len().saturating_sub(VIEW_LINES)..].join("\n");
    if last.chars().count() > VIEW_CHARS {
        let skip = last.chars().count() - VIEW_CHARS;
        last = format!("…{}", last.chars().skip(skip).collect::<String>());
    }
    let head = format!("<b>📺 {}</b> · {}", super::telegram::escape(name), super::telegram::escape(place));
    let body = if last.trim().is_empty() { "(sin salida aún)".to_string() } else { super::telegram::escape(&last) };
    format!("{head}\n<pre>{body}</pre>")
}

/// Where a terminal is, for its card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CardState {
    Working,
    Waiting,
    /// A menu on its screen waits for a choice.
    Asking,
}

/// The card at the top of a terminal's topic: where it is and what it last
/// said. Edited in place, never a new message.
pub fn card_text(name: &str, place: &str, state: CardState, last: Option<&str>) -> String {
    let esc = super::telegram::escape;
    let state = match state {
        CardState::Working => "🟢 Trabajando…",
        CardState::Waiting => "⏸ Espera tu mensaje",
        CardState::Asking => "🔐 Te pregunta algo: mira los botones abajo",
    };
    let mut text = format!("<b>🖥 {}</b> · {}\n{state}", esc(name), esc(place));
    if let Some(first) = last.and_then(|l| l.lines().map(str::trim).find(|l| !l.is_empty())) {
        let first: String = if first.chars().count() > 120 { format!("{}…", first.chars().take(120).collect::<String>()) } else { first.to_string() };
        text.push_str(&format!("\n<i>Última respuesta:</i> «{}»", esc(&first)));
    }
    text.push_str("\n<i>Lo que escribas en este tema va a esta terminal.</i>");
    text
}

/// A menu at the bottom of a screen — Claude's «❯ 1. Yes / 2. … / 3. No» —
/// as its question and its options. Only when one option has the ❯ cursor,
/// so a numbered list in an answer isn't taken for one.
pub fn menu_options(tail: &str) -> Option<(String, Vec<(String, String)>)> {
    static OPTION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^(❯|>)?\s*([1-9])\.\s+(.+)$").unwrap());
    let strip = |l: &str| l.trim().trim_matches(|c| "│|╭╮╰╯─".contains(c)).trim().to_string();
    let lines: Vec<String> = clean_lines(tail).iter().map(|l| strip(l)).collect();
    let from = lines.len().saturating_sub(15);
    let window = &lines[from..];
    let last = window.iter().rposition(|l| OPTION.is_match(l))?;
    let mut first = last;
    while first > 0 && OPTION.is_match(&window[first - 1]) {
        first -= 1;
    }
    let found: Vec<(bool, String, String)> = window[first..=last]
        .iter()
        .filter_map(|l| OPTION.captures(l).map(|c| (c.get(1).is_some(), c[2].to_string(), c[3].trim().to_string())))
        .collect();
    let sequential = found.iter().enumerate().all(|(i, (_, d, _))| *d == (i + 1).to_string());
    if found.len() < 2 || !sequential || !found.iter().any(|(cursor, _, _)| *cursor) {
        return None;
    }
    let question = window[..first].iter().rev().find(|l| !l.is_empty() && !l.chars().all(|c| "─━-═ ".contains(c))).cloned().unwrap_or_default();
    let options = found.into_iter().map(|(_, d, label)| (d, if label.chars().count() > 40 { format!("{}…", label.chars().take(40).collect::<String>()) } else { label })).collect();
    Some((question, options))
}

/// What a shell answered: the lines after the one it was typed on, or its
/// last lines when that one scrolled away.
pub fn new_lines(before: &str, after: &str) -> String {
    let before = clean_lines(before);
    let after = clean_lines(after);
    let start = before.last().and_then(|typed| after.iter().rposition(|l| l == typed)).map_or(after.len().saturating_sub(VIEW_LINES), |i| i + 1);
    after[start..].join("\n")
}


pub(crate) fn projects(db: &DbConnection) -> Vec<(String, String)> {
    let Ok(c) = db.0.lock() else { return Vec::new() };
    c.prepare("SELECT name, path FROM projects ORDER BY created_at ASC")
        .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default()
}

/// What a button asks for: a key for a terminal (`view`: its screen).
#[derive(Debug, PartialEq)]
pub enum Press<'a> {
    Key(&'a str, &'a str),
}

pub fn press(data: &str) -> Option<Press<'_>> {
    let (key, id) = data.strip_prefix(KEY)?.split_once(':')?;
    (!id.is_empty() && (bytes(key).is_some() || key == "view")).then_some(Press::Key(key, id))
}

fn key(id: &str, label: &str, key: &str) -> (String, String) {
    (label.to_string(), format!("{KEY}{key}:{id}"))
}

/// The card's keys.
fn keys(id: &str) -> Vec<Vec<(String, String)>> {
    vec![vec![key(id, "📺 Pantalla", "view"), key(id, "⎋ Esc", "esc"), key(id, "⛔ Parar", "ctrlc")]]
}

/// A menu's options as keys, one per row: their labels are long.
fn menu_keys(id: &str, options: &[(String, String)]) -> Vec<Vec<(String, String)>> {
    options.iter().map(|(digit, label)| vec![key(id, &format!("{digit} · {label}"), digit)]).collect()
}

// ---------------------------------------------------------------- what to do (pure)

/// An open terminal that should have a topic, with the name it should have.
#[derive(Debug, Clone, PartialEq)]
pub struct Want {
    pub id: String,
    pub name: String,
}

/// A topic Hangar made for a terminal.
#[derive(Debug, Clone, PartialEq)]
pub struct Have {
    pub terminal_id: String,
    pub thread: i64,
    pub name: String,
    pub view: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Only once the launch restored its terminals: a reopened one takes
    /// its old topic over (`moved`), and making it one first would leave two.
    Create { terminal_id: String, name: String },
    Rename { thread: i64, name: String },
    /// Its terminal is gone. Only once the launch restored its terminals:
    /// before that, «not open» may just mean «not reopened yet».
    Delete { terminal_id: String, thread: i64 },
}

pub fn plan(want: &[Want], have: &[Have], restored: bool) -> Vec<Step> {
    let mut steps = Vec::new();
    for w in want {
        match have.iter().find(|h| h.terminal_id == w.id) {
            None if restored => steps.push(Step::Create { terminal_id: w.id.clone(), name: w.name.clone() }),
            None => {}
            Some(h) if h.name != w.name => steps.push(Step::Rename { thread: h.thread, name: w.name.clone() }),
            Some(_) => {}
        }
    }
    if restored {
        for h in have.iter().filter(|h| !want.iter().any(|w| w.id == h.terminal_id)) {
            steps.push(Step::Delete { terminal_id: h.terminal_id.clone(), thread: h.thread });
        }
    }
    steps
}

// ---------------------------------------------------------------- rows

pub fn rows(conn: &Connection, connection_id: &str) -> Vec<Have> {
    conn.prepare("SELECT terminal_id, thread_id, name, view_message_id FROM chat_terminal_topics WHERE connection_id = ?1 ORDER BY created_at")
        .and_then(|mut st| st.query_map(params![connection_id], |r| Ok(Have { terminal_id: r.get(0)?, thread: r.get(1)?, name: r.get(2)?, view: r.get(3)? }))?.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default()
}

pub fn remember(conn: &Connection, connection_id: &str, terminal_id: &str, thread: i64, name: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO chat_terminal_topics (connection_id, terminal_id, thread_id, name, created_at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(connection_id, terminal_id) DO UPDATE SET thread_id = ?3, name = ?4, view_message_id = 0",
        params![connection_id, terminal_id, thread, name, chrono::Utc::now().to_rfc3339()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn set_name(conn: &Connection, connection_id: &str, thread: i64, name: &str) {
    let _ = conn.execute("UPDATE chat_terminal_topics SET name = ?3 WHERE connection_id = ?1 AND thread_id = ?2", params![connection_id, thread, name]);
}

fn set_view(conn: &Connection, connection_id: &str, terminal_id: &str, view: i64) {
    let _ = conn.execute("UPDATE chat_terminal_topics SET view_message_id = ?3 WHERE connection_id = ?1 AND terminal_id = ?2", params![connection_id, terminal_id, view]);
}

pub fn forget(conn: &Connection, connection_id: &str, terminal_id: &str) {
    let _ = conn.execute("DELETE FROM chat_terminal_topics WHERE connection_id = ?1 AND terminal_id = ?2", params![connection_id, terminal_id]);
}

/// The terminal a topic is for.
pub fn terminal_of_thread(conn: &Connection, connection_id: &str, thread: i64) -> Option<String> {
    conn.query_row("SELECT terminal_id FROM chat_terminal_topics WHERE connection_id = ?1 AND thread_id = ?2", params![connection_id, thread], |r| r.get(0)).ok()
}

/// A terminal reopened at launch gets a new id: its topic follows it.
pub fn moved_rows(conn: &Connection, old: &str, new: &str) {
    let _ = conn.execute("UPDATE chat_terminal_topics SET terminal_id = ?2 WHERE terminal_id = ?1", params![old, new]);
}

// ---------------------------------------------------------------- pace

/// The calls each connection made in the last minute.
static CALLS: Mutex<Option<HashMap<String, VecDeque<Instant>>>> = Mutex::new(None);

/// How long to wait before one more call, given the calls of the last minute.
pub fn wait_for(calls: &VecDeque<Instant>, now: Instant) -> Duration {
    let recent: Vec<&Instant> = calls.iter().filter(|t| now.duration_since(**t) < Duration::from_secs(60)).collect();
    if recent.len() < PER_MINUTE {
        return Duration::ZERO;
    }
    let oldest = recent[recent.len() - PER_MINUTE];
    Duration::from_secs(60).saturating_sub(now.duration_since(*oldest))
}

/// Telegram's «retry after N seconds», from its 429 answer.
pub fn retry_after(error: &str) -> Option<u64> {
    let at = error.find("retry_after")?;
    let digits: String = error[at..].chars().skip_while(|c| !c.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn paced(s: &Stored) {
    loop {
        let wait = match CALLS.lock() {
            Ok(mut c) => {
                let calls = c.get_or_insert_with(HashMap::new).entry(s.id.clone()).or_default();
                let now = Instant::now();
                while calls.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60)) {
                    calls.pop_front();
                }
                let wait = wait_for(calls, now);
                if wait.is_zero() {
                    calls.push_back(now);
                }
                wait
            }
            Err(_) => Duration::ZERO,
        };
        if wait.is_zero() {
            return;
        }
        std::thread::sleep(wait);
    }
}

fn call(s: &Stored, secret: &str, method: &str, body: Value) -> Result<Value, String> {
    paced(s);
    let req = super::http::Request { url: format!("{}/bot{secret}/{method}", super::telegram::API), headers: vec![], body };
    match super::http::post("Telegram", &req) {
        Err(e) if e.contains("rate-limited") => {
            let secs = retry_after(&e).unwrap_or(30).min(300);
            log::info!("chat terminals: Telegram asks to wait {secs} s");
            std::thread::sleep(Duration::from_secs(secs));
            paced(s);
            super::http::post("Telegram", &req)
        }
        other => other,
    }
}

fn markup(buttons: &[Vec<(String, String)>]) -> Value {
    json!({ "inline_keyboard": buttons.iter().map(|row| row.iter().map(|(text, data)| json!({ "text": text, "callback_data": data })).collect::<Vec<_>>()).collect::<Vec<_>>() })
}

// ---------------------------------------------------------------- Telegram

/// Set when the launch's terminals were reopened (`restore_terminals`).
pub static RESTORED: AtomicBool = AtomicBool::new(false);
static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// The launch's clock for [`RESTORE_GRACE`], started with the chat schema.
pub fn started() {
    STARTED.get_or_init(Instant::now);
}

fn restored() -> bool {
    RESTORED.load(Ordering::SeqCst) || STARTED.get_or_init(Instant::now).elapsed() >= RESTORE_GRACE
}

fn connections(db: &DbConnection) -> Vec<(Stored, String)> {
    let all = db.0.lock().ok().and_then(|c| super::stored(&c).ok()).unwrap_or_default();
    let found: Vec<(Stored, String)> = all
        .into_iter()
        .filter(|s| s.enabled && super::topics::on(&s.kind, &s.config) && super::replies::linked_user(&s.config).is_some())
        .filter_map(|s| crate::credential_vault::get(&s.credential_ref).ok().map(|secret| (s, secret)))
        .collect();
    ANY.store(!found.is_empty(), Ordering::Relaxed);
    found
}

fn wanted<R: tauri::Runtime>(app: &AppHandle<R>, db: &DbConnection) -> (Vec<Want>, Vec<TerminalInfo>) {
    let infos = crate::terminals::list_terminals(app.clone()).unwrap_or_default();
    let projects = projects(db);
    let want = infos
        .iter()
        .filter(|t| gets_topic(t))
        .map(|t| Want { id: t.id.clone(), name: topic_name(&place(&projects, &t.cwd), t.display_name.as_deref().unwrap_or(&t.title)) })
        .collect();
    (want, infos)
}

/// The single «🗂 Terminales» topic of 0.27 goes.
fn drop_old_board(db: &DbConnection, s: &Stored, secret: &str) {
    let Some(thread) = db.0.lock().ok().and_then(|c| super::topics::thread_of(&c, &s.id, super::topics::TERMINALS)) else { return };
    if let Some(chat) = s.config.channel() {
        if call(s, secret, "deleteForumTopic", json!({ "chat_id": chat, "message_thread_id": thread })).is_err() {
            let _ = call(s, secret, "closeForumTopic", json!({ "chat_id": chat, "message_thread_id": thread }));
        }
    }
    if let Ok(c) = db.0.lock() {
        let _ = c.execute("DELETE FROM chat_topics WHERE connection_id = ?1 AND agent_id = ?2", params![s.id, super::topics::TERMINALS]);
    }
}

/// One connection's terminal topics as Hangar has them now. `check`: ask
/// Telegram whether each is still there (once per run) — one deleted in the
/// group is made again.
fn sync_one<R: tauri::Runtime>(app: &AppHandle<R>, db: &DbConnection, s: &Stored, secret: &str, check: bool) {
    let Some(chat) = s.config.channel().map(str::to_string) else { return };
    drop_old_board(db, s, secret);
    if check {
        for h in db.0.lock().ok().map(|c| rows(&c, &s.id)).unwrap_or_default() {
            if let Err(e) = call(s, secret, "editForumTopic", json!({ "chat_id": chat, "message_thread_id": h.thread, "name": h.name })) {
                if super::topics::gone(&e) {
                    if let Ok(c) = db.0.lock() {
                        forget(&c, &s.id, &h.terminal_id);
                    }
                }
            }
        }
    }
    let (want, _) = wanted(app, db);
    let have = db.0.lock().ok().map(|c| rows(&c, &s.id)).unwrap_or_default();
    for step in plan(&want, &have, restored()) {
        match step {
            Step::Create { terminal_id, name } => {
                let req = super::topics::create_request(&chat, &name);
                match call(s, secret, "createForumTopic", req) {
                    Ok(v) => {
                        let Some(thread) = v.get("result").and_then(|r| r.get("message_thread_id")).and_then(Value::as_i64) else { continue };
                        if let Ok(c) = db.0.lock() {
                            let _ = remember(&c, &s.id, &terminal_id, thread, &name);
                        }
                        card(app, db, s, secret, &terminal_id, CardState::Waiting);
                    }
                    Err(e) => log::warn!("chat terminals: couldn't make «{name}» — {}", super::topics::explain(&e)),
                }
            }
            Step::Rename { thread, name } => match call(s, secret, "editForumTopic", json!({ "chat_id": chat, "message_thread_id": thread, "name": name })) {
                Ok(_) => {
                    if let Ok(c) = db.0.lock() {
                        set_name(&c, &s.id, thread, &name);
                    }
                }
                // Deleted in the group: made again on the next sync.
                Err(e) if super::topics::gone(&e) => {
                    let terminal = db.0.lock().ok().and_then(|c| terminal_of_thread(&c, &s.id, thread));
                    if let (Some(t), Ok(c)) = (terminal, db.0.lock()) {
                        forget(&c, &s.id, &t);
                    }
                    changed(app);
                }
                Err(_) => {}
            },
            Step::Delete { terminal_id, thread } => delete_topic(db, s, secret, &terminal_id, thread),
        }
    }
}

fn delete_topic(db: &DbConnection, s: &Stored, secret: &str, terminal_id: &str, thread: i64) {
    if let Some(chat) = s.config.channel() {
        // A bot that can't delete it closes it, marked.
        if call(s, secret, "deleteForumTopic", json!({ "chat_id": chat, "message_thread_id": thread })).is_err() {
            let name = db.0.lock().ok().and_then(|c| rows(&c, &s.id).into_iter().find(|h| h.thread == thread)).map(|h| h.name).unwrap_or_default();
            let _ = call(s, secret, "editForumTopic", json!({ "chat_id": chat, "message_thread_id": thread, "name": format!("{name} (cerrada)").chars().take(128).collect::<String>() }));
            let _ = call(s, secret, "closeForumTopic", json!({ "chat_id": chat, "message_thread_id": thread }));
        }
    }
    if let Ok(c) = db.0.lock() {
        forget(&c, &s.id, terminal_id);
    }
}

/// Set while a background sync is waiting to run.
static PENDING: AtomicBool = AtomicBool::new(false);
/// Whether this run already checked its topics against Telegram.
static CHECKED: AtomicBool = AtomicBool::new(false);

/// A terminal opened or renamed in Hangar (or the launch): Telegram
/// follows, off the caller's thread. A burst of them is one sync.
pub fn changed<R: tauri::Runtime>(app: &AppHandle<R>) {
    use tauri::Manager;
    STARTED.get_or_init(Instant::now);
    if PENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(SETTLE);
        PENDING.store(false, Ordering::SeqCst);
        let Some(db) = app.try_state::<DbConnection>() else { return };
        // One sync at a time: two would make a topic twice.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let check = !CHECKED.swap(true, Ordering::SeqCst);
        for (s, secret) in connections(&db) {
            sync_one(&app, &db, &s, &secret, check);
        }
        // Orphans wait for the restore: look again once it's surely done.
        if !restored() {
            let app = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(RESTORE_GRACE);
                changed(&app);
            });
        }
    });
}

/// The launch reopened its terminals: orphan topics may go now.
pub fn restored_now<R: tauri::Runtime>(app: &AppHandle<R>) {
    RESTORED.store(true, Ordering::SeqCst);
    changed(app);
}

/// A terminal reopened at launch under a new id keeps its topic.
pub fn moved<R: tauri::Runtime>(app: &AppHandle<R>, old: &str, new: &str) {
    use tauri::Manager;
    if let Some(db) = app.try_state::<DbConnection>() {
        if let Ok(c) = db.0.lock() {
            moved_rows(&c, old, new);
        }
    }
}

/// A terminal closed in Hangar: its topic goes now. (Never the other way.)
pub fn terminal_closed<R: tauri::Runtime>(app: &AppHandle<R>, id: &str) {
    use tauri::Manager;
    let (app, id) = (app.clone(), id.to_string());
    std::thread::spawn(move || {
        let Some(db) = app.try_state::<DbConnection>() else { return };
        for (s, secret) in connections(&db) {
            let thread = db.0.lock().ok().and_then(|c| rows(&c, &s.id).into_iter().find(|h| h.terminal_id == id)).map(|h| h.thread);
            if let Some(thread) = thread {
                delete_topic(&db, &s, &secret, &id, thread);
            }
        }
    });
}

// ---------------------------------------------------------------- turns

/// A turn the user started in a terminal: its answer goes to the topic.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    /// Written in the topic: (connection, the user's message there, when known).
    pub from_chat: Option<(String, Option<i64>)>,
    /// The screen when it was sent: a shell's answer is what came after.
    pub before: String,
}

static TURNS: Mutex<Option<HashMap<String, Turn>>> = Mutex::new(None);
/// What each terminal last answered, for its card.
static LAST: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
/// Set once a connection with terminal topics was seen: until then typing
/// at the Mac records nothing.
static ANY: AtomicBool = AtomicBool::new(false);

/// A new turn over an older one still open: the newer screen counts, and a
/// chat's message is kept to answer.
pub fn merged(old: Option<Turn>, new: Turn) -> Turn {
    let from_chat = new.from_chat.or_else(|| old.and_then(|o| o.from_chat));
    Turn { from_chat, before: new.before }
}

fn start_turn(terminal: &str, turn: Turn) {
    if let Ok(mut t) = TURNS.lock() {
        let map = t.get_or_insert_with(HashMap::new);
        let old = map.remove(terminal);
        map.insert(terminal.to_string(), merged(old, turn));
    }
}

fn turn_of(terminal: &str, take: bool) -> Option<Turn> {
    let mut t = TURNS.lock().ok()?;
    let map = t.get_or_insert_with(HashMap::new);
    if take {
        map.remove(terminal)
    } else {
        map.get(terminal).cloned()
    }
}

fn last_of(terminal: &str) -> Option<String> {
    LAST.lock().ok()?.as_ref()?.get(terminal).cloned()
}

/// The user pressed Enter in a terminal in Hangar (`terminals::write_terminal`,
/// the UI's own path): what it answers is theirs. An agent's terminal counts
/// as talking to the agent.
pub fn typed_at_mac<R: tauri::Runtime>(app: &AppHandle<R>, id: &str) {
    let info = crate::terminals::terminal_by_id(app, id);
    if let Some(agent) = info.as_ref().and_then(|i| i.agent.as_ref()) {
        super::dispatch::spoke(&agent.id, false);
        return;
    }
    if info.is_none() || !ANY.load(Ordering::Relaxed) {
        return;
    }
    let before = crate::terminals::get_terminal_tail(app.clone(), id.to_string()).unwrap_or_default();
    start_turn(id, Turn { from_chat: None, before });
}

/// The terminal's card in its topic: edited in place, or — the first time, or
/// when it can't be — posted anew, without a sound.
fn card<R: tauri::Runtime>(app: &AppHandle<R>, db: &DbConnection, s: &Stored, secret: &str, terminal: &str, state: CardState) {
    let Some(chat) = s.config.channel().map(str::to_string) else { return };
    let Some(have) = db.0.lock().ok().and_then(|c| rows(&c, &s.id).into_iter().find(|h| h.terminal_id == terminal)) else { return };
    let Some(info) = crate::terminals::terminal_by_id(app, terminal) else { return };
    let text = card_text(info.display_name.as_deref().unwrap_or(&info.title), &place(&projects(db), &info.cwd), state, last_of(terminal).as_deref());
    if have.view > 0 {
        match call(s, secret, "editMessageText", json!({ "chat_id": chat, "message_id": have.view, "text": text, "parse_mode": "HTML", "reply_markup": markup(&keys(terminal)) })) {
            Ok(_) => return,
            Err(e) if e.contains("not modified") => return,
            Err(_) => {}
        }
    }
    match call(s, secret, "sendMessage", json!({ "chat_id": chat, "message_thread_id": have.thread, "text": text, "parse_mode": "HTML", "disable_notification": true, "reply_markup": markup(&keys(terminal)) })) {
        Ok(v) => {
            if let Some(id) = v.get("result").and_then(|r| r.get("message_id")).and_then(Value::as_i64) {
                if let Ok(c) = db.0.lock() {
                    set_view(&c, &s.id, terminal, id);
                }
            }
        }
        // Deleted in the group: forgotten, and made again by the sync.
        Err(e) if super::topics::gone(&e) => {
            if let Ok(c) = db.0.lock() {
                forget(&c, &s.id, terminal);
            }
            changed(app);
        }
        Err(e) => log::warn!("chat terminals: couldn't show {} — {e}", info.title),
    }
}

fn thread_of_terminal(db: &DbConnection, s: &Stored, terminal: &str) -> Option<i64> {
    db.0.lock().ok().and_then(|c| rows(&c, &s.id).into_iter().find(|h| h.terminal_id == terminal)).map(|h| h.thread)
}

/// Posts in a terminal's topic. `reply_to`: the user's message it answers.
fn post(s: &Stored, secret: &str, thread: i64, html: &str, reply_to: Option<i64>, silent: bool, buttons: Option<Vec<Vec<(String, String)>>>) -> Result<(), String> {
    let Some(chat) = s.config.channel() else { return Ok(()) };
    let mut body = json!({ "chat_id": chat, "message_thread_id": thread, "text": html, "parse_mode": "HTML", "disable_web_page_preview": true, "disable_notification": silent });
    if let Some(m) = reply_to {
        body["reply_parameters"] = json!({ "message_id": m, "allow_sending_without_reply": true });
    }
    if let Some(b) = buttons {
        body["reply_markup"] = markup(&b);
    }
    call(s, secret, "sendMessage", body).map(|_| ())
}

fn react(s: &Stored, secret: &str, message: i64, emoji: &str) {
    if let Some(chat) = s.config.channel() {
        let _ = call(s, secret, "setMessageReaction", json!({ "chat_id": chat, "message_id": message, "reaction": [{ "type": "emoji", "emoji": emoji }] }));
    }
}

/// What a Claude terminal said at the end of its turn, from its transcript.
fn claude_answer(db: &DbConnection, info: &TerminalInfo) -> Option<String> {
    let (account, session) = (info.account_id.as_deref()?, info.session_uuid.as_deref()?);
    let dir: String = db.0.lock().ok()?.query_row("SELECT config_dir_path FROM accounts WHERE id = ?1", params![account], |r| r.get(0)).ok()?;
    let path = crate::handoff::find_transcript(&dir, session)?;
    crate::handoff::last_answer(&crate::handoff::transcript_tail(&path, 2 * 1024 * 1024)?)
}

/// A terminal finished its turn and waits (`terminals`, once per turn). Its
/// card says so, without a sound; and when the user started the turn, its
/// answer — or the menu it stopped on — comes to the topic.
pub fn turn_ended<R: tauri::Runtime>(app: &AppHandle<R>, id: &str) {
    use tauri::Manager;
    let (app, id) = (app.clone(), id.to_string());
    std::thread::spawn(move || {
        let Some(db) = app.try_state::<DbConnection>() else { return };
        let conns = connections(&db);
        if conns.is_empty() {
            turn_of(&id, true);
            return;
        }
        let Some(info) = crate::terminals::terminal_by_id(&app, &id) else { return };
        let tail = crate::terminals::get_terminal_tail(app.clone(), id.clone()).unwrap_or_default();
        let menu = menu_options(&tail);
        // A menu is mid-turn: the turn's answer comes after the choice.
        let turn = turn_of(&id, menu.is_none());
        let answer = match (&turn, &menu) {
            (Some(t), None) => {
                let a = claude_answer(&db, &info).unwrap_or_else(|| {
                    let lines = new_lines(&t.before, &tail);
                    if lines.trim().is_empty() { String::new() } else { format!("```\n{lines}\n```") }
                });
                if let (Ok(mut l), false) = (LAST.lock(), a.trim().is_empty()) {
                    l.get_or_insert_with(HashMap::new).insert(id.clone(), a.clone());
                }
                Some(a)
            }
            _ => None,
        };
        // Without a turn of the user's, only the card — at most every so often.
        if turn.is_none() && !due(&id) {
            return;
        }
        let state = if menu.is_some() { CardState::Asking } else { CardState::Waiting };
        let quiet = turn.as_ref().is_some_and(|t| super::dispatch::silent(t.from_chat.is_some(), crate::agents::autonomy::idle_seconds()));
        let name = info.display_name.clone().unwrap_or_else(|| info.title.clone());
        for (s, secret) in &conns {
            card(&app, &db, s, secret, &id, state);
            let (Some(turn), Some(thread)) = (&turn, thread_of_terminal(&db, s, &id)) else { continue };
            let reply_to = turn.from_chat.as_ref().filter(|(c, _)| *c == s.id).and_then(|(_, m)| *m);
            if let Some((question, options)) = &menu {
                let q = if question.is_empty() { format!("<b>🔐 {}</b> te pregunta:", super::telegram::escape(&name)) } else { format!("<b>🔐 {}</b>\n{}", super::telegram::escape(&name), super::telegram::escape(question)) };
                if let Err(e) = post(s, secret, thread, &q, reply_to, quiet, Some(menu_keys(&id, options))) {
                    log::warn!("chat terminals: couldn't send {name}'s menu — {e}");
                }
                continue;
            }
            let text = answer.clone().unwrap_or_default();
            let pieces = if text.trim().is_empty() { vec![String::new()] } else { super::telegram::split_markdown(&text, 3500, 3) };
            for (i, piece) in pieces.iter().enumerate() {
                let html = if piece.is_empty() { "<i>(terminó sin decir nada)</i>".to_string() } else { super::telegram::markdown_html(piece) };
                let head = if i == 0 { format!("<b>🖥 {}</b>\n", super::telegram::escape(&name)) } else { String::new() };
                if let Err(e) = post(s, secret, thread, &format!("{head}{html}"), if i == 0 { reply_to } else { None }, quiet, None) {
                    log::warn!("chat terminals: couldn't send {name}'s answer — {e}");
                    break;
                }
            }
            if let Some(m) = reply_to {
                react(s, secret, m, "👍");
            }
        }
    });
}

/// When each terminal last refreshed its card on its own.
static WAITED: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// Whether a card not asked for may refresh now: at most every [`WAITING_EVERY`].
fn due(id: &str) -> bool {
    WAITED
        .lock()
        .map(|mut w| {
            let map = w.get_or_insert_with(HashMap::new);
            let due = map.get(id).is_none_or(|at| at.elapsed() >= WAITING_EVERY);
            if due {
                map.insert(id.to_string(), Instant::now());
            }
            due
        })
        .unwrap_or(false)
}

fn say(s: &Stored, secret: &str, thread: i64, text: &str) {
    let _ = post(s, secret, thread, &super::telegram::escape(text), None, true, None);
}

/// A key pressed under a terminal's card or menu.
pub fn on_button(app: &AppHandle, s: &Stored, secret: &str, data: &str) {
    use tauri::Manager;
    let Some(Press::Key(key, id)) = press(data) else { return };
    let (app, s, secret, key, id) = (app.clone(), s.clone(), secret.to_string(), key.to_string(), id.to_string());
    std::thread::spawn(move || {
        let Some(db) = app.try_state::<DbConnection>() else { return };
        // 📺: the screen, now.
        if key == "view" {
            let (Some(info), Some(thread)) = (crate::terminals::terminal_by_id(&app, &id), thread_of_terminal(&db, &s, &id)) else { return };
            let tail = crate::terminals::get_terminal_tail(app.clone(), id.clone()).unwrap_or_default();
            let text = view_text(info.display_name.as_deref().unwrap_or(&info.title), &place(&projects(&db), &info.cwd), &tail);
            let _ = post(&s, &secret, thread, &text, None, true, None);
            return;
        }
        let Some(typed) = bytes(&key) else { return };
        // A menu's choice goes on with the user's turn: its answer comes here.
        if key.len() == 1 {
            let before = crate::terminals::get_terminal_tail(app.clone(), id.clone()).unwrap_or_default();
            start_turn(&id, Turn { from_chat: Some((s.id.clone(), None)), before });
        }
        match crate::terminals::write_pty(&app, &id, typed) {
            Ok(()) if key.len() == 1 => card(&app, &db, &s, &secret, &id, CardState::Working),
            Ok(()) => {}
            Err(e) => log::info!("chat terminals: a key didn't reach {id} — {e}"),
        }
    });
}

/// Text written in a terminal's topic: typed into it (👀), and its answer
/// comes back as a reply when its turn ends.
pub fn on_text(app: &AppHandle, s: &Stored, secret: &str, thread: i64, terminal: &str, text: &str, message: Option<i64>) {
    let before = crate::terminals::get_terminal_tail(app.clone(), terminal.to_string()).unwrap_or_default();
    match crate::terminals::send_line_to_terminal(app, terminal, unquote(text)) {
        Ok(()) => {
            start_turn(terminal, Turn { from_chat: Some((s.id.clone(), message)), before });
            use tauri::Manager;
            let (app, s, secret, terminal) = (app.clone(), s.clone(), secret.to_string(), terminal.to_string());
            std::thread::spawn(move || {
                if let Some(m) = message {
                    react(&s, &secret, m, "👀");
                }
                if let Some(db) = app.try_state::<DbConnection>() {
                    card(&app, &db, &s, &secret, &terminal, CardState::Working);
                }
            });
        }
        Err(e) => {
            let (s, secret, msg) = (s.clone(), secret.to_string(), format!("No llegó a la terminal: {e}"));
            std::thread::spawn(move || say(&s, &secret, thread, &msg));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_always_says_where_it_works() {
        let projects = vec![("tms".to_string(), "/w/tms/".to_string()), ("api".to_string(), "/w/tms/api".to_string())];
        assert_eq!(place(&projects, "/w/tms"), "tms");
        assert_eq!(place(&projects, "/w/tms/api/src"), "api", "the deepest project");
        assert_eq!(place(&projects, "/w/tmsx"), "📂 tmsx", "a sibling folder isn't inside");
        assert_eq!(place(&projects, "/Users/me/Downloads/"), "📂 Downloads");
        assert_eq!(place(&[], "/"), "📂 /");
        assert_eq!(topic_name("tms-server", "Dev TMS"), "⌨ tms-server · Dev TMS");
        assert_eq!(topic_name("p", &"x".repeat(300)).chars().count(), 128);
    }

    #[test]
    fn the_topics_follow_the_open_terminals_and_wait_for_the_restore() {
        let want = vec![Want { id: "a".into(), name: "⌨ p · a".into() }, Want { id: "b".into(), name: "⌨ p · B2".into() }];
        let have = vec![
            Have { terminal_id: "b".into(), thread: 20, name: "⌨ p · b".into(), view: 0 },
            Have { terminal_id: "gone".into(), thread: 30, name: "⌨ p · old".into(), view: 0 },
        ];
        let before = plan(&want, &have, false);
        assert_eq!(before, vec![Step::Rename { thread: 20, name: "⌨ p · B2".into() }], "nothing made or deleted before the restore");
        let after = plan(&want, &have, true);
        assert_eq!(
            after,
            vec![Step::Create { terminal_id: "a".into(), name: "⌨ p · a".into() }, Step::Rename { thread: 20, name: "⌨ p · B2".into() }, Step::Delete { terminal_id: "gone".into(), thread: 30 }]
        );
        assert!(plan(&want[..1], &[Have { terminal_id: "a".into(), thread: 5, name: "⌨ p · a".into(), view: 9 }], true).is_empty(), "nothing to do");
    }

    #[test]
    fn a_topic_follows_its_terminal_reopened_under_a_new_id() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!("CREATE TABLE chat_connections (id TEXT PRIMARY KEY); INSERT INTO chat_connections VALUES ('c1'); {DDL}")).unwrap();
        remember(&conn, "c1", "old", 44, "⌨ p · zsh").unwrap();
        set_view(&conn, "c1", "old", 7);
        moved_rows(&conn, "old", "new");
        assert_eq!(rows(&conn, "c1"), vec![Have { terminal_id: "new".into(), thread: 44, name: "⌨ p · zsh".into(), view: 7 }]);
        assert_eq!(terminal_of_thread(&conn, "c1", 44).as_deref(), Some("new"));
        forget(&conn, "c1", "new");
        assert!(rows(&conn, "c1").is_empty());
    }

    #[test]
    fn telegram_is_paced_and_its_wait_is_honoured() {
        let now = Instant::now();
        let mut calls: VecDeque<Instant> = VecDeque::new();
        assert_eq!(wait_for(&calls, now), Duration::ZERO);
        for i in 0..PER_MINUTE {
            calls.push_back(now - Duration::from_secs(50) + Duration::from_secs(i as u64));
        }
        let wait = wait_for(&calls, now);
        assert!(wait > Duration::from_secs(9) && wait <= Duration::from_secs(10), "{wait:?}");
        assert_eq!(retry_after(r#"Telegram rate-limited the message — it will go with the next one ({"ok":false,"error_code":429,"description":"Too Many Requests: retry after 17","parameters":{"retry_after":17}})"#), Some(17));
        assert_eq!(retry_after("no number"), None);
    }

    #[test]
    fn keys_say_what_they_type_and_the_view_shows_the_last_lines() {
        let id = "0b4c6a1e-9f8e-4d2a-b1c3-123456789abc";
        assert_eq!(press(&format!("tk:enter:{id}")), Some(Press::Key("enter", id)));
        assert_eq!(press(&format!("tk:view:{id}")), Some(Press::Key("view", id)));
        assert_eq!(press("tk:rm:x"), None);
        assert_eq!(press(&format!("tk:7:{id}")), Some(Press::Key("7", id)), "a menu's digit");
        assert_eq!(press("term:x"), None, "the old board's buttons do nothing");
        assert_eq!(bytes("ctrlc"), Some("\x03"));
        assert!(keys(id).iter().flatten().all(|(_, data)| data.len() <= 64 && press(data).is_some()));
        let tail = (1..=40).map(|i| format!("\x1b[32mline {i}\x1b[0m <x>")).collect::<Vec<_>>().join("\r\n");
        let v = view_text("dev", "tms", &tail);
        assert!(v.starts_with("<b>📺 dev</b> · tms\n<pre>line 16 &lt;x&gt;"), "{v}");
        assert_eq!(unquote("(respondiendo a «$ ls») git status"), "git status");
    }

    #[test]
    fn claude_s_menu_comes_with_its_own_options() {
        let screen = "\x1b[1mBash command\x1b[0m\r\n╭────────────╮\r\n│ npm test   │\r\n╰────────────╯\r\n Do you want to proceed?\r\n ❯ 1. Yes\r\n   2. Yes, and don't ask again for npm test commands in /Users/me/tms-server\r\n   3. No, and tell Claude what to do differently (esc)\r\n";
        let (question, options) = menu_options(screen).expect("a menu");
        assert_eq!(question, "Do you want to proceed?");
        assert_eq!(options.len(), 3);
        assert_eq!(options[0], ("1".to_string(), "Yes".to_string()));
        assert!(options[1].1.ends_with('…') && options[1].1.chars().count() == 41, "{:?}", options[1]);
        assert!(menu_keys("t1", &options).iter().flatten().all(|(_, data)| data.len() <= 64 && press(data).is_some()));
        let answer = "Done. Next:\n1. Fix the test\n2. Push it\n> \n? for shortcuts";
        assert_eq!(menu_options(answer), None, "a numbered list in an answer isn't a menu");
        assert_eq!(menu_options("❯ 2. Something\n  3. Else"), None, "it starts at 1");
    }

    #[test]
    fn a_shell_answers_with_what_came_after_the_typed_line() {
        let before = "old output\n$ ls";
        let after = "old output\n$ ls\na.txt\nb.txt\n$ ";
        assert_eq!(new_lines(before, after), "a.txt\nb.txt\n$");
        let scrolled: String = (1..=40).map(|i| format!("f{i}\n")).collect();
        assert!(new_lines("$ find .", &scrolled).starts_with("f16"), "scrolled away: the last lines");
    }

    #[test]
    fn the_card_says_where_the_terminal_is_and_what_it_last_said() {
        let c = card_text("Dev <TMS>", "tms", CardState::Working, Some("\nAll **12** pass.\nmore"));
        assert!(c.starts_with("<b>🖥 Dev &lt;TMS&gt;</b> · tms\n🟢 Trabajando…\n<i>Última respuesta:</i> «All **12** pass.»"), "{c}");
        assert!(card_text("d", "p", CardState::Waiting, None).contains("⏸ Espera tu mensaje"));
        assert!(card_text("d", "p", CardState::Asking, None).contains("🔐"));
        assert!(!card_text("d", "p", CardState::Waiting, None).contains("Última"));
    }

    #[test]
    fn a_turn_typed_from_the_chat_is_answered_there_even_after_an_enter_at_the_mac() {
        let chat = Turn { from_chat: Some(("c1".into(), Some(9))), before: "a".into() };
        let mac = Turn { from_chat: None, before: "b".into() };
        assert_eq!(merged(Some(chat.clone()), mac.clone()), Turn { from_chat: Some(("c1".into(), Some(9))), before: "b".into() });
        assert_eq!(merged(None, mac.clone()), mac);
        assert_eq!(merged(Some(mac), chat.clone()), chat);
    }

}
