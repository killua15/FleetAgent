//! This PC's terminals in Telegram: a topic, «🗂 Terminales · <PC>», whose
//! pinned message is the fleet sidebar (projects › terminals, who needs you
//! first) with one button per terminal. Pressing one shows its last lines
//! with a few keys; what the linked user writes in the topic is typed into
//! the terminal picked, as if at the keyboard.
//!
//! One way only: closing a terminal in Hangar takes it off Telegram (the
//! board, and its view), but nothing deleted in Telegram — the topic, the
//! board, a view — ever closes or deletes anything in Hangar; Hangar just
//! makes it again.
//!
//! Telegram has no topics inside topics, so one topic holds them all.
//! Only the linked user, in the connection's own chat, gets here
//! (`replies::decide`).

use super::Stored;
use crate::db::DbConnection;
use crate::terminals::{TerminalInfo, TerminalState};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::AppHandle;

pub const DDL: &str = "CREATE TABLE IF NOT EXISTS chat_terminal_board (
  connection_id   TEXT PRIMARY KEY REFERENCES chat_connections(id) ON DELETE CASCADE,
  message_id      INTEGER NOT NULL DEFAULT 0,
  selected        TEXT NOT NULL DEFAULT '',
  view_message_id INTEGER NOT NULL DEFAULT 0,
  hash            TEXT NOT NULL DEFAULT ''
);";

/// How often the pinned board is looked at again.
const BOARD_EVERY: Duration = Duration::from_secs(10);
/// How long after typing the view shows what the terminal answered.
const ANSWER_AFTER: Duration = Duration::from_secs(2);
/// The view's lines, and its ceiling (Telegram allows 4096 per message).
const VIEW_LINES: usize = 25;
const VIEW_CHARS: usize = 3500;
/// Callback data: a terminal picked, the board refreshed, a key pressed.
const PICK: &str = "term:";
const REFRESH: &str = "term:↻";
const KEY: &str = "tk:";

pub fn title(machine: &str) -> String {
    format!("🗂 Terminales · {machine}").chars().take(128).collect()
}

/// One terminal as the board shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub cwd: String,
    pub state: TerminalState,
}

fn rank(state: TerminalState) -> u8 {
    match state {
        TerminalState::Waiting => 0,
        TerminalState::Working => 1,
        TerminalState::Idle => 2,
        TerminalState::Exited => 3,
    }
}

fn dot(state: TerminalState) -> &'static str {
    match state {
        TerminalState::Waiting => "🟠",
        TerminalState::Working => "🟢",
        TerminalState::Idle => "⚪",
        TerminalState::Exited => "⚫",
    }
}

/// A button: its text and its callback data.
pub type Button = (String, String);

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

/// A terminal's button: its state and its project first, then its name —
/// the name is what gets cut when it doesn't fit, never the project.
pub fn button_label(state: TerminalState, place: &str, name: &str) -> String {
    const MAX: usize = 60;
    let head = format!("{} {} › ", dot(state), place);
    let room = MAX.saturating_sub(head.chars().count()).max(8);
    let name: String = if name.chars().count() > room { format!("{}…", name.chars().take(room - 1).collect::<String>()) } else { name.to_string() };
    format!("{head}{name}")
}

/// The board: grouped by project like the sidebar (a cwd under the project's
/// path), by folder for the rest, who needs the user first. Its HTML text
/// and its buttons, one row per terminal and 🔄 last.
pub fn board(machine: &str, rows: &[Row], projects: &[(String, String)]) -> (String, Vec<Vec<Button>>) {
    // Projects in the user's order, then the loose folders by name.
    let mut groups: Vec<(String, Vec<&Row>)> = Vec::new();
    for r in rows {
        let at = place(projects, &r.cwd);
        match groups.iter_mut().find(|(g, _)| *g == at) {
            Some((_, list)) => list.push(r),
            None => groups.push((at, vec![r])),
        }
    }
    let order = |g: &str| projects.iter().position(|(name, _)| name == g).unwrap_or(usize::MAX);
    groups.sort_by(|(a, _), (b, _)| order(a).cmp(&order(b)).then_with(|| a.to_lowercase().cmp(&b.to_lowercase())));
    for (_, list) in &mut groups {
        list.sort_by_key(|r| (rank(r.state), r.name.to_lowercase()));
    }
    let waiting = rows.iter().filter(|r| r.state == TerminalState::Waiting).count();
    let mut text = format!("<b>{}</b>\n", super::telegram::escape(&title(machine)));
    text.push_str(&match (rows.len(), waiting) {
        (0, _) => "No hay terminales abiertas.".to_string(),
        (n, 0) => format!("{n} abiertas."),
        (n, w) => format!("{n} abiertas · {w} te esperan."),
    });
    let mut buttons: Vec<Vec<Button>> = Vec::new();
    'all: for (at, rows) in &groups {
        let head = if at.starts_with("📂") { at.clone() } else { format!("📁 {at}") };
        text.push_str(&format!("\n\n<b>{}</b>", super::telegram::escape(&head)));
        for r in rows {
            let line = format!("\n{} {}", dot(r.state), super::telegram::escape(&r.name));
            if text.len() + line.len() > 3800 {
                text.push_str("\n…");
                break 'all;
            }
            text.push_str(&line);
            // Telegram allows 100 buttons; the board keeps to 90 terminals.
            if buttons.len() < 90 {
                buttons.push(vec![(button_label(r.state, at, &r.name), format!("{PICK}{}", r.id))]);
            }
        }
    }
    text.push_str("\n\n<i>Toca una para ver sus últimas líneas; lo que escribas aquí se teclea en la elegida.</i>");
    buttons.push(vec![("🔄 Actualizar".into(), REFRESH.into())]);
    (text, buttons)
}

/// What a button in this topic asks for.
#[derive(Debug, PartialEq)]
pub enum Press<'a> {
    Pick(&'a str),
    Refresh,
    Key(&'a str, &'a str),
}

pub fn press(data: &str) -> Option<Press<'_>> {
    if data == REFRESH {
        return Some(Press::Refresh);
    }
    if let Some(id) = data.strip_prefix(PICK) {
        return (!id.is_empty()).then_some(Press::Pick(id));
    }
    let (key, id) = data.strip_prefix(KEY)?.split_once(':')?;
    (bytes(key).is_some() || key == "view").then_some(Press::Key(key, id))
}

/// What a key types into the terminal.
pub fn bytes(key: &str) -> Option<&'static str> {
    Some(match key {
        "enter" => "\r",
        "esc" => "\x1b",
        "1" => "1",
        "2" => "2",
        "3" => "3",
        "ctrlc" => "\x03",
        _ => return None,
    })
}

fn keys(id: &str) -> Vec<Vec<Button>> {
    let k = |label: &str, key: &str| (label.to_string(), format!("{KEY}{key}:{id}"));
    vec![vec![k("⏎ Enter", "enter"), k("⎋ Esc", "esc"), k("^C", "ctrlc")], vec![k("1", "1"), k("2", "2"), k("3", "3"), k("🔄", "view")]]
}

/// A reply in the topic carries what it answered (`replies::with_quote`);
/// the terminal gets only what was written.
pub fn unquote(text: &str) -> &str {
    match text.strip_prefix("(respondiendo a «").and_then(|rest| rest.split_once("») ")) {
        Some((_, typed)) => typed,
        None => text,
    }
}

/// The view of one terminal: its name, project and last lines.
pub fn view_text(name: &str, place: &str, tail: &str) -> String {
    let clean = crate::agents::toolbox::strip_ansi(tail);
    let lines: Vec<&str> = clean.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut last = lines[lines.len().saturating_sub(VIEW_LINES)..].join("\n");
    if last.chars().count() > VIEW_CHARS {
        let skip = last.chars().count() - VIEW_CHARS;
        last = format!("…{}", last.chars().skip(skip).collect::<String>());
    }
    let head = format!("<b>🖥 {}</b> · {}", super::telegram::escape(name), super::telegram::escape(place));
    let body = if last.trim().is_empty() { "(sin salida aún)".to_string() } else { super::telegram::escape(&last) };
    format!("{head}\n<pre>{body}</pre>\n<i>Lo que escribas aquí va a esta terminal.</i>")
}

// ---------------------------------------------------------------- the board's row

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Board {
    pub message_id: i64,
    pub selected: String,
    pub view_message_id: i64,
    pub hash: String,
}

pub fn load(conn: &Connection, connection_id: &str) -> Board {
    conn.query_row("SELECT message_id, selected, view_message_id, hash FROM chat_terminal_board WHERE connection_id = ?1", params![connection_id], |r| {
        Ok(Board { message_id: r.get(0)?, selected: r.get(1)?, view_message_id: r.get(2)?, hash: r.get(3)? })
    })
    .optional()
    .ok()
    .flatten()
    .unwrap_or_default()
}

pub fn store(conn: &Connection, connection_id: &str, b: &Board) -> Result<(), String> {
    conn.execute(
        "INSERT INTO chat_terminal_board (connection_id, message_id, selected, view_message_id, hash) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(connection_id) DO UPDATE SET message_id = ?2, selected = ?3, view_message_id = ?4, hash = ?5",
        params![connection_id, b.message_id, b.selected, b.view_message_id, b.hash],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// The topic was made again: its messages went with it.
pub fn forget(conn: &Connection, connection_id: &str) {
    let _ = conn.execute("DELETE FROM chat_terminal_board WHERE connection_id = ?1", params![connection_id]);
}

// ---------------------------------------------------------------- Telegram

fn call(secret: &str, method: &str, body: Value) -> Result<Value, String> {
    super::http::post("Telegram", &super::http::Request { url: format!("{}/bot{secret}/{method}", super::telegram::API), headers: vec![], body })
}

fn markup(buttons: &[Vec<Button>]) -> Value {
    json!({ "inline_keyboard": buttons.iter().map(|row| row.iter().map(|(text, data)| json!({ "text": text, "callback_data": data })).collect::<Vec<_>>()).collect::<Vec<_>>() })
}

/// Posts a new message in the topic, or edits `existing`; the message's id.
fn put(s: &Stored, secret: &str, topic: i64, existing: i64, text: &str, buttons: &[Vec<Button>]) -> Result<i64, String> {
    let chat = s.config.channel().ok_or("the connection has no chat id")?.to_string();
    if existing > 0 {
        match call(secret, "editMessageText", json!({ "chat_id": chat, "message_id": existing, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true, "reply_markup": markup(buttons) })) {
            Ok(_) => return Ok(existing),
            Err(e) if e.contains("not modified") => return Ok(existing),
            // Deleted, or too old to edit: a new one.
            Err(e) => log::info!("chat terminals: couldn't edit message {existing} — {e}"),
        }
    }
    let sent = call(secret, "sendMessage", json!({ "chat_id": chat, "message_thread_id": topic, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true, "reply_markup": markup(buttons) }))?;
    sent.get("result").and_then(|r| r.get("message_id")).and_then(Value::as_i64).ok_or_else(|| "Telegram gave the message no id".to_string())
}

fn say(s: &Stored, secret: &str, topic: i64, text: &str) {
    if let Some(chat) = s.config.channel() {
        let _ = call(secret, "sendMessage", json!({ "chat_id": chat, "message_thread_id": topic, "text": super::telegram::escape(text) }));
    }
}

fn rows<R: tauri::Runtime>(app: &AppHandle<R>) -> (Vec<Row>, Vec<TerminalInfo>) {
    let infos = crate::terminals::list_terminals(app.clone()).unwrap_or_default();
    let states: HashMap<String, TerminalState> = crate::terminals::list_terminal_states(app.clone()).unwrap_or_default().into_iter().map(|a| (a.id, a.state)).collect();
    let rows = infos
        .iter()
        .map(|t| Row { id: t.id.clone(), name: t.display_name.clone().unwrap_or_else(|| t.title.clone()), cwd: t.cwd.clone(), state: states.get(&t.id).copied().unwrap_or(TerminalState::Idle) })
        .collect();
    (rows, infos)
}

pub(crate) fn projects(db: &DbConnection) -> Vec<(String, String)> {
    let Ok(c) = db.0.lock() else { return Vec::new() };
    c.prepare("SELECT name, path FROM projects ORDER BY created_at ASC")
        .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>())
        .unwrap_or_default()
}

fn topic_of(db: &DbConnection, s: &Stored) -> Option<i64> {
    db.0.lock().ok().and_then(|c| super::topics::thread_of(&c, &s.id, super::topics::TERMINALS))
}

/// When each connection's board was last looked at.
static LOOKED: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// With the replies' tick: the board, edited only when it changed and at
/// most every [`BOARD_EVERY`] — or now when `force`.
pub fn refresh<R: tauri::Runtime>(app: &AppHandle<R>, db: &DbConnection, s: &Stored, secret: &str, force: bool) {
    let due = LOOKED.lock().map(|mut l| {
        let map = l.get_or_insert_with(HashMap::new);
        let due = force || map.get(&s.id).is_none_or(|at| at.elapsed() >= BOARD_EVERY);
        if due {
            map.insert(s.id.clone(), Instant::now());
        }
        due
    });
    if !matches!(due, Ok(true)) {
        return;
    }
    let Some(topic) = topic_of(db, s) else { return };
    // One at a time: the tick and a change at once would post two boards.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let machine = crate::bridge::session::machine_name(db);
    let (rows, _) = rows(app);
    let (text, buttons) = board(&machine, &rows, &projects(db));
    let hash = format!("{:x}", board_hash(&text, &buttons));
    let mut b = db.0.lock().ok().map(|c| load(&c, &s.id)).unwrap_or_default();
    // Its terminal was closed (maybe while Hangar was off): the view goes.
    if !b.selected.is_empty() && !rows.iter().any(|r| r.id == b.selected) {
        drop_message(s, secret, b.view_message_id);
        b.selected.clear();
        b.view_message_id = 0;
        if let Ok(c) = db.0.lock() {
            let _ = store(&c, &s.id, &b);
        }
    }
    if b.message_id > 0 && b.hash == hash && !force {
        return;
    }
    match put(s, secret, topic, b.message_id, &text, &buttons) {
        Ok(id) => {
            if id != b.message_id {
                if let Some(chat) = s.config.channel() {
                    let _ = call(secret, "pinChatMessage", json!({ "chat_id": chat, "message_id": id, "disable_notification": true }));
                }
            }
            b.message_id = id;
            b.hash = hash;
            if let Ok(c) = db.0.lock() {
                let _ = store(&c, &s.id, &b);
            }
        }
        Err(e) if super::topics::gone(&e) => {
            super::topics::recover(db, s, secret, topic);
        }
        Err(e) => log::warn!("chat terminals: couldn't show the board — {e}"),
    }
}

fn board_hash(text: &str, buttons: &[Vec<Button>]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    buttons.hash(&mut h);
    h.finish()
}

/// One terminal's view, posted or edited in place; it becomes the one
/// typed into.
pub fn show<R: tauri::Runtime>(app: &AppHandle<R>, db: &DbConnection, s: &Stored, secret: &str, terminal: &str) {
    let Some(topic) = topic_of(db, s) else { return };
    let (rows, _) = rows(app);
    let Some(row) = rows.iter().find(|r| r.id == terminal) else {
        say(s, secret, topic, "Esa terminal ya no está abierta.");
        refresh(app, db, s, secret, true);
        return;
    };
    let at = place(&projects(db), &row.cwd);
    let tail = crate::terminals::get_terminal_tail(app.clone(), terminal.to_string()).unwrap_or_default();
    let text = view_text(&row.name, &at, &tail);
    let mut b = db.0.lock().ok().map(|c| load(&c, &s.id)).unwrap_or_default();
    // Another terminal: its view replaces the old one, posted anew at the
    // bottom; there's only ever one view.
    let existing = if b.selected == terminal {
        b.view_message_id
    } else {
        drop_message(s, secret, b.view_message_id);
        0
    };
    match put(s, secret, topic, existing, &text, &keys(terminal)) {
        Ok(id) => {
            b.selected = terminal.to_string();
            b.view_message_id = id;
            if let Ok(c) = db.0.lock() {
                let _ = store(&c, &s.id, &b);
            }
        }
        Err(e) => log::warn!("chat terminals: couldn't show {} — {e}", row.name),
    }
}

fn drop_message(s: &Stored, secret: &str, message: i64) {
    if message <= 0 {
        return;
    }
    let Some(chat) = s.config.channel() else { return };
    // A bot can't always delete (too old): then it says so in place.
    if call(secret, "deleteMessage", json!({ "chat_id": chat, "message_id": message })).is_err() {
        let _ = call(secret, "editMessageText", json!({ "chat_id": chat, "message_id": message, "text": "⚫ Terminal cerrada en Hangar." }));
    }
}

/// Set while a background sync is waiting to run (`changed`).
static PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// How long a burst of changes (a launch restoring every terminal) waits
/// before the one sync it adds up to.
const SETTLE: Duration = Duration::from_millis(1500);

/// A terminal opened or renamed in Hangar: Telegram follows, off the
/// caller's thread. A burst of them is one sync.
pub fn changed<R: tauri::Runtime>(app: &AppHandle<R>) {
    use tauri::Manager;
    if PENDING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(SETTLE);
        PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
        let Some(db) = app.try_state::<DbConnection>() else { return };
        let all = db.0.lock().ok().and_then(|c| super::stored(&c).ok()).unwrap_or_default();
        for s in all.into_iter().filter(|s| s.enabled && super::topics::on(&s.kind, &s.config) && super::replies::linked_user(&s.config).is_some()) {
            let Ok(secret) = crate::credential_vault::get(&s.credential_ref) else { continue };
            refresh(&app, &db, &s, &secret, true);
        }
    });
}

/// A terminal closed in Hangar: off the board now, and its view deleted.
/// (The other way never happens: nothing done in Telegram closes a terminal.)
pub fn terminal_closed<R: tauri::Runtime>(app: &AppHandle<R>, id: &str) {
    use tauri::Manager;
    let (app, id) = (app.clone(), id.to_string());
    std::thread::spawn(move || {
        let Some(db) = app.try_state::<DbConnection>() else { return };
        let all = db.0.lock().ok().and_then(|c| super::stored(&c).ok()).unwrap_or_default();
        for s in all.into_iter().filter(|s| s.enabled && super::topics::on(&s.kind, &s.config)) {
            let Ok(secret) = crate::credential_vault::get(&s.credential_ref) else { continue };
            let mut b = db.0.lock().ok().map(|c| load(&c, &s.id)).unwrap_or_default();
            if b.message_id == 0 {
                continue;
            }
            if b.selected == id {
                drop_message(&s, &secret, b.view_message_id);
                b.selected.clear();
                b.view_message_id = 0;
                if let Ok(c) = db.0.lock() {
                    let _ = store(&c, &s.id, &b);
                }
            }
            refresh(&app, &db, &s, &secret, true);
        }
    });
}

fn show_later(app: &AppHandle, s: &Stored, secret: &str, terminal: String) {
    use tauri::Manager;
    let (app, s, secret) = (app.clone(), s.clone(), secret.to_string());
    std::thread::spawn(move || {
        std::thread::sleep(ANSWER_AFTER);
        if let Some(db) = app.try_state::<DbConnection>() {
            show(&app, &db, &s, &secret, &terminal);
        }
    });
}

/// A button of this topic.
pub fn on_button(app: &AppHandle, db: &DbConnection, s: &Stored, secret: &str, data: &str) {
    match press(data) {
        Some(Press::Refresh) => refresh(app, db, s, secret, true),
        Some(Press::Pick(id)) => show(app, db, s, secret, id),
        Some(Press::Key("view", id)) => show(app, db, s, secret, id),
        Some(Press::Key(key, id)) => {
            let Some(typed) = bytes(key) else { return };
            match crate::terminals::write_terminal(app.clone(), id.to_string(), typed.to_string()) {
                Ok(()) => show_later(app, s, secret, id.to_string()),
                Err(e) => {
                    if let Some(topic) = topic_of(db, s) {
                        say(s, secret, topic, &format!("No llegó a la terminal: {e}"));
                    }
                }
            }
        }
        None => {}
    }
}

/// Text written in this topic: typed into the terminal picked.
pub fn on_text(app: &AppHandle, db: &DbConnection, s: &Stored, secret: &str, text: &str) {
    let Some(topic) = topic_of(db, s) else { return };
    let selected = db.0.lock().ok().map(|c| load(&c, &s.id).selected).unwrap_or_default();
    let open = rows(app).0;
    let Some(row) = open.iter().find(|r| r.id == selected) else {
        say(s, secret, topic, "Elige una terminal en el panel fijado (📌) y escribe de nuevo.");
        refresh(app, db, s, secret, true);
        return;
    };
    match crate::terminals::send_line_to_terminal(app, &row.id, unquote(text)) {
        Ok(()) => show_later(app, s, secret, row.id.clone()),
        Err(e) => say(s, secret, topic, &format!("No llegó a {}: {e}", row.name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, name: &str, cwd: &str, state: TerminalState) -> Row {
        Row { id: id.into(), name: name.into(), cwd: cwd.into(), state }
    }

    #[test]
    fn the_board_groups_by_project_and_puts_who_waits_first() {
        let projects = vec![("tms".to_string(), "/w/tms".to_string()), ("api".to_string(), "/w/tms/api".to_string()), ("fleet".to_string(), "/w/fleet".to_string())];
        let rows = vec![
            row("a", "build", "/w/tms", TerminalState::Idle),
            row("b", "dev <tms>", "/w/tms/src", TerminalState::Waiting),
            row("c", "server", "/w/tms/api", TerminalState::Working),
            row("d", "zsh", "/tmp", TerminalState::Exited),
        ];
        let (text, buttons) = board("Mac", &rows, &projects);
        assert!(text.starts_with("<b>🗂 Terminales · Mac</b>\n4 abiertas · 1 te esperan."), "{text}");
        let tms = text.find("📁 tms").unwrap();
        assert!(text[tms..].find("🟠 dev &lt;tms&gt;").unwrap() < text[tms..].find("⚪ build").unwrap(), "waiting first, escaped: {text}");
        assert!(text.contains("📁 api</b>\n🟢 server"), "the deepest project wins: {text}");
        assert!(!text.contains("📁 fleet"), "a project with nothing open isn't listed");
        assert!(text.contains("<b>📂 tmp</b>\n⚫ zsh"), "outside every project: its folder");
        assert!(text.find("📁 tms").unwrap() < text.find("📁 api").unwrap() && text.find("📁 api").unwrap() < text.find("📂 tmp").unwrap(), "projects in the user's order, folders last");
        assert_eq!(buttons.len(), 5);
        assert_eq!(buttons[0][0], ("🟠 tms › dev <tms>".to_string(), "term:b".to_string()), "the project comes first");
        assert_eq!(buttons[3][0].0, "⚫ 📂 tmp › zsh");
        assert_eq!(buttons.last().unwrap()[0].1, REFRESH);
        assert!(buttons.iter().flatten().all(|(_, data)| data.len() <= 64));
    }

    #[test]
    fn a_terminal_always_says_where_it_works() {
        let projects = vec![("tms".to_string(), "/w/tms/".to_string()), ("api".to_string(), "/w/tms/api".to_string())];
        assert_eq!(place(&projects, "/w/tms"), "tms");
        assert_eq!(place(&projects, "/w/tms/api/src"), "api", "the deepest project");
        assert_eq!(place(&projects, "/w/tmsx"), "📂 tmsx", "a sibling folder isn't inside");
        assert_eq!(place(&projects, "/Users/me/Downloads/"), "📂 Downloads");
        assert_eq!(place(&[], "/"), "📂 /");
        let long = button_label(TerminalState::Working, "tms-server", "a terminal with a very very very long name indeed");
        assert!(long.starts_with("🟢 tms-server › a terminal") && long.ends_with('…') && long.chars().count() <= 60, "{long}");
    }

    #[test]
    fn a_long_board_stays_within_telegram_s_limits() {
        let rows: Vec<Row> = (0..300).map(|i| row(&format!("{i:036}"), &format!("terminal número {i} con un nombre largo"), "/x", TerminalState::Idle)).collect();
        let (text, buttons) = board("Mac", &rows, &[]);
        assert!(text.len() <= 4096 && text.ends_with("en la elegida.</i>"));
        assert!(buttons.len() <= 100);
        assert_eq!(board("Mac", &[], &[]).0.lines().nth(1), Some("No hay terminales abiertas."));
    }

    #[test]
    fn buttons_and_keys_say_what_they_do() {
        let id = "0b4c6a1e-9f8e-4d2a-b1c3-123456789abc";
        assert_eq!(press(&format!("term:{id}")), Some(Press::Pick(id)));
        assert_eq!(press(REFRESH), Some(Press::Refresh));
        assert_eq!(press(&format!("tk:enter:{id}")), Some(Press::Key("enter", id)));
        assert_eq!(press(&format!("tk:view:{id}")), Some(Press::Key("view", id)));
        assert_eq!(press("tk:rm:x"), None);
        assert_eq!(press("y:123"), None);
        assert_eq!(bytes("enter"), Some("\r"));
        assert_eq!(bytes("esc"), Some("\x1b"));
        assert_eq!(bytes("ctrlc"), Some("\x03"));
        assert!(keys(id).iter().flatten().all(|(_, data)| data.len() <= 64 && press(data).is_some()));
    }

    #[test]
    fn the_view_shows_the_last_lines_and_types_only_what_was_written() {
        let tail = (1..=40).map(|i| format!("\x1b[32mline {i}\x1b[0m <x>")).collect::<Vec<_>>().join("\r\n");
        let v = view_text("dev", "tms", &tail);
        assert!(v.starts_with("<b>🖥 dev</b> · tms\n<pre>line 16 &lt;x&gt;"), "{v}");
        assert!(v.contains("line 40") && !v.contains("line 15 ") && !v.contains('\x1b'));
        assert!(view_text("zsh", "📂 Downloads", "").starts_with("<b>🖥 zsh</b> · 📂 Downloads\n<pre>(sin salida aún)"));
        assert_eq!(unquote("(respondiendo a «$ ls») git status"), "git status");
        assert_eq!(unquote("git status"), "git status");
    }

    #[test]
    fn the_board_s_row_is_kept_per_connection() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!("CREATE TABLE chat_connections (id TEXT PRIMARY KEY); INSERT INTO chat_connections VALUES ('c1'); {DDL}")).unwrap();
        assert_eq!(load(&conn, "c1"), Board::default());
        let b = Board { message_id: 7, selected: "t1".into(), view_message_id: 9, hash: "h".into() };
        store(&conn, "c1", &b).unwrap();
        assert_eq!(load(&conn, "c1"), b);
        forget(&conn, "c1");
        assert_eq!(load(&conn, "c1"), Board::default());
    }
}
