//! Spec 14: Hangar's channel into an agent's Claude Code session.
//!
//! A Claude Code *channel* is an MCP server that pushes events into a running
//! session (`notifications/claude/channel`): an idle session wakes up and acts
//! on them, without anybody typing into its terminal. It can also relay the
//! session's permission prompts (`claude/channel/permission`), so the user
//! approves a Bash or an Edit from Hangar's inbox or from a chat.
//!
//! Channels speak stdio only, so the server is Hangar's own binary started by
//! Claude Code — `hangar --agent-channel --port <n>` — which long-polls the
//! agents' HTTP server (`super::mcp`) with the terminal's token:
//!
//! ```text
//! Hangar ──(mailbox)──> /channel/wait <── hangar --agent-channel ──stdio──> claude
//! Hangar <── /channel/reply, /channel/permission ──┘
//! ```
//!
//! Everything degrades to the old way: a terminal whose channel isn't
//! connected (another CLI, the channel turned off, an older Claude Code) gets
//! its message typed in, with its Enter (`terminals::send_line_to_terminal`).
//!
//! Claude Code asks once, when the session starts, to confirm a development
//! channel; Hangar answers it in the agent's own terminal (`is_dev_prompt`).

use super::autonomy::{self, Party};
use super::mcp::Grant;
use crate::db::DbConnection;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, Write};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, Runtime};

pub const FLAG: &str = "--agent-channel";
pub const NAME: &str = "hangar-channel";
const PROTOCOL: &str = "2025-06-18";
/// How long a poll waits for a message before it comes back empty.
pub const WAIT: Duration = Duration::from_secs(25);
/// A channel that hasn't polled for this long is gone.
const ALIVE: Duration = Duration::from_secs(45);
/// How long a just-opened terminal gets to connect its channel.
const CONNECT: Duration = Duration::from_secs(90);
/// How long the agent's own terminal is watched for the dialog.
pub const PROMPT_WATCH: Duration = Duration::from_secs(120);
pub const TEXT_MAX: usize = 8000;

/// The flags that load it.
pub fn launch_args() -> Vec<String> {
    vec!["--dangerously-load-development-channels".to_string(), format!("server:{NAME}")]
}

/// Its entry in the terminal's `--mcp-config`. The token travels in the
/// environment, never in the file (`super::mcp::TOKEN_ENV`).
pub fn server_entry(port: u16) -> Option<Value> {
    let command = std::env::current_exe().ok()?.to_string_lossy().into_owned();
    let var = super::mcp::TOKEN_ENV;
    Some(json!({
        "type": "stdio",
        "command": command,
        "args": [FLAG, "--port", port.to_string()],
        "env": { var: format!("${{{var}}}") },
    }))
}

/// Whether Hangar's channel is on (Autonomía › canal).
pub fn enabled(conn: &Connection) -> bool {
    autonomy::load(conn).channel
}

/// Claude Code's «Loading development channels» dialog, in a terminal's
/// output stripped of escapes: its words may come apart by cursor moves, so
/// only letters count.
pub fn is_dev_prompt(text: &str) -> bool {
    let letters: String = text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    letters.contains("loadingdevelopmentchannels") || letters.contains("iamusingthisforlocaldevelopment")
}

/// Claude Code's notice that the session's organization blocks channels
/// (Team and Enterprise need `channelsEnabled` in managed settings): its
/// inbound messages are dropped without a word.
pub fn is_dropped_notice(text: &str) -> bool {
    let letters: String = text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    ["blockedbyorgpolicy", "inboundmessageswillbesilentlydropped", "channelsarenotcurrentlyavailable", "channelsnotenabledbyorgpolicy"].iter().any(|w| letters.contains(w))
}

/// Whether the account in `config_dir` belongs to a Team or Enterprise
/// organization that hasn't turned channels on: Claude Code then drops what
/// the channel pushes, so Hangar types into the terminal instead.
pub fn blocked_by_policy(config_dir: &std::path::Path) -> bool {
    let read = |path: std::path::PathBuf| std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    // The default `~/.claude` keeps it beside the folder, as `~/.claude.json`.
    let profile = read(config_dir.join(".claude.json")).or_else(|| read(config_dir.with_extension("json")));
    let org = profile.and_then(|d| d.pointer("/oauthAccount/organizationType").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    if !matches!(org.as_str(), "claude_team" | "claude_enterprise") {
        return false;
    }
    let settings = [config_dir.join("remote-settings.json"), config_dir.join("managed-settings.json"), std::path::PathBuf::from("/Library/Application Support/ClaudeCode/managed-settings.json")];
    !settings.into_iter().filter_map(read).any(|d| d.get("channelsEnabled").and_then(Value::as_bool) == Some(true))
}

static DROPPED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// The terminal's session drops channel messages: from now on they're typed.
/// True the first time.
pub fn mark_dropped(terminal_id: &str) -> bool {
    DROPPED.lock().map(|mut set| set.insert(terminal_id.to_string())).unwrap_or(false)
}

static WARNED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Tells the user once per account (per run) why its agents get messages
/// typed in, and how to give them the channel back.
const DROPPED_TITLE: &str = "Canal de agentes bloqueado por la organización";

pub fn warn_dropped<R: Runtime>(app: &AppHandle<R>, account: &str) {
    if !WARNED.lock().map(|mut set| set.insert(account.to_string())).unwrap_or(false) {
        return;
    }
    // Once a day at most, across restarts too.
    let since = (chrono::Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
    let told = with_conn(app, |c| {
        c.query_row("SELECT EXISTS (SELECT 1 FROM notifications WHERE title = ?1 AND body LIKE ?2 AND created_at > ?3)", rusqlite::params![DROPPED_TITLE, format!("%«{account}»%"), since], |r| r.get::<_, bool>(0)).map_err(|e| e.to_string())
    })
    .unwrap_or(false);
    if told {
        return;
    }
    crate::notifications::record(
        app,
        crate::notifications::kind::AGENT,
        |_| true,
        DROPPED_TITLE,
        &format!("La cuenta «{account}» es de una organización Team o Enterprise sin canales activados (channelsEnabled). Hangar escribirá los mensajes en la terminal de sus agentes. Para usar el canal, pide a su admin que lo active o usa una cuenta personal."),
        crate::notifications::Target::new("agents", "autonomy"),
    );
}

pub fn is_dropped(terminal_id: &str) -> bool {
    DROPPED.lock().map(|set| set.contains(terminal_id)).unwrap_or(false)
}

// ---------------------------------------------------------------- terminals waiting for the dialog

static EXPECTING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// The terminal will show the dialog: its reader answers it.
pub fn expect(terminal_id: &str) {
    if let Ok(mut set) = EXPECTING.lock() {
        set.insert(terminal_id.to_string());
    }
}

/// Whether the terminal's reader should watch for it (asked once).
pub fn take_expected(terminal_id: &str) -> bool {
    EXPECTING.lock().map(|mut set| set.remove(terminal_id)).unwrap_or(false)
}

// ---------------------------------------------------------------- the mailbox

#[derive(Default)]
struct Boxes {
    queues: HashMap<String, VecDeque<Value>>,
    polled: HashMap<String, Instant>,
}

static MAILBOX: LazyLock<(Mutex<Boxes>, Condvar)> = LazyLock::new(|| (Mutex::new(Boxes::default()), Condvar::new()));

/// Leaves an event for the terminal's channel.
pub fn push(terminal_id: &str, event: Value) {
    let (lock, cv) = &*MAILBOX;
    if let Ok(mut boxes) = lock.lock() {
        boxes.queues.entry(terminal_id.to_string()).or_default().push_back(event);
    }
    cv.notify_all();
}

/// What waits for the terminal, waiting up to `timeout` for something.
pub fn wait(terminal_id: &str, timeout: Duration) -> Vec<Value> {
    let (lock, cv) = &*MAILBOX;
    let deadline = Instant::now() + timeout;
    let Ok(mut boxes) = lock.lock() else { return Vec::new() };
    loop {
        boxes.polled.insert(terminal_id.to_string(), Instant::now());
        if let Some(queue) = boxes.queues.get_mut(terminal_id) {
            if !queue.is_empty() {
                return queue.drain(..).collect();
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return Vec::new();
        }
        boxes = match cv.wait_timeout(boxes, deadline - now) {
            Ok((b, _)) => b,
            Err(_) => return Vec::new(),
        };
    }
}

/// Whether the terminal's channel is listening.
pub fn connected(terminal_id: &str) -> bool {
    !is_dropped(terminal_id)
        && MAILBOX.0.lock().ok().and_then(|b| b.polled.get(terminal_id).map(|at| at.elapsed() < ALIVE)).unwrap_or(false)
}

/// The terminal closed.
pub fn forget(terminal_id: &str) {
    if let Ok(mut boxes) = MAILBOX.0.lock() {
        boxes.queues.remove(terminal_id);
        boxes.polled.remove(terminal_id);
    }
    if let Ok(mut set) = EXPECTING.lock() {
        set.remove(terminal_id);
    }
    if let Ok(mut set) = DROPPED.lock() {
        set.remove(terminal_id);
    }
    forget_permissions(terminal_id);
}

/// A message, as the channel shows it: `<channel source="hangar-channel" from="…">`.
pub fn message_event(from: &Party, text: &str) -> Value {
    let mut meta = json!({ "from": from.label, "from_kind": from.kind });
    if from.kind == "agent" {
        meta["reply_to"] = json!(from.id);
    }
    json!({ "type": "message", "content": text, "meta": meta })
}

// ---------------------------------------------------------------- delivering

/// How a message went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Channel,
    Terminal,
}

impl Via {
    pub fn as_str(self) -> &'static str {
        match self {
            Via::Channel => "channel",
            Via::Terminal => "terminal",
        }
    }
}

/// Gives a message to an open terminal: through its channel when it listens,
/// typed in otherwise.
pub fn deliver<R: Runtime>(app: &AppHandle<R>, terminal_id: &str, from: &Party, text: &str) -> Result<Via, String> {
    if connected(terminal_id) {
        push(terminal_id, message_event(from, text));
        return Ok(Via::Channel);
    }
    let typed = match from.kind.as_str() {
        "user" if from.id == CHAT => format!("[{} · tú] {text} — contesta con la herramienta reply (to: \"user\"). Si es corto («abre», «sí»), se refiere a lo último que hablasteis: actúa; si necesita aprobación, propónlo (le llega un ✅).", from.label),
        "user" => text.to_string(),
        _ => format!("[{} → you] {text}", from.label),
    };
    crate::terminals::send_line_to_terminal(app, terminal_id, &typed).map(|_| Via::Terminal)
}

/// `Party::id` of the user writing from a chat.
pub const CHAT: &str = "chat";

/// The agent's terminal to talk to: its desk, else a session of its own
/// that isn't a card, else the chief's. Cards are reached by key.
pub fn terminal_of<R: Runtime>(app: &AppHandle<R>, agent_id: &str, card_key: Option<&str>) -> Option<String> {
    let open: Vec<crate::terminals::TerminalInfo> = crate::terminals::list_terminals(app.clone()).unwrap_or_default().into_iter().filter(|t| t.agent.as_ref().is_some_and(|b| b.id == agent_id && !b.remote)).collect();
    if let Some(key) = card_key {
        return open.iter().find(|t| t.agent.as_ref().and_then(|b| b.card.as_ref()).is_some_and(|c| c.key.eq_ignore_ascii_case(key))).map(|t| t.id.clone());
    }
    let badge = |t: &crate::terminals::TerminalInfo| t.agent.clone().expect("filtered");
    open.iter()
        .find(|t| badge(t).desk || badge(t).chief)
        .or_else(|| open.iter().find(|t| badge(t).card.is_none()))
        .map(|t| t.id.clone())
}

/// Opens a terminal for an agent that has none: the chief's session, or its
/// desk in its first project. The grid shows it.
pub fn open_for<R: Runtime>(app: &AppHandle<R>, agent: &super::Agent) -> Result<String, String> {
    let info = if agent.is_chief() {
        super::chief::open(app, 100, 30)?
    } else {
        let project = agent.projects.as_ref().and_then(|p| p.first().cloned()).ok_or_else(|| format!("{} has no terminal open and no project in its profile to open its desk in", agent.name))?;
        super::desk::open(app, &agent.id, &project, 100, 30)?
    };
    let _ = app.emit("terminal-opened", &info);
    Ok(info.id)
}

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

/// Finds an agent by slug, name or id; `chief`/`jefe` is the chief.
pub fn find_agent(conn: &Connection, who: &str) -> Result<super::Agent, String> {
    let who = who.trim().trim_start_matches('@');
    let all = super::list(conn)?;
    if ["chief", "jefe", "boss"].contains(&who.to_lowercase().as_str()) {
        return all.into_iter().find(super::Agent::is_chief).ok_or_else(|| "there's no chief agent".to_string());
    }
    all.into_iter()
        .find(|a| a.slug == who || a.id == who || a.name.eq_ignore_ascii_case(who))
        .ok_or_else(|| format!("no agent called «{who}» (use its console name, like `dev-tms`)"))
}

/// Gives `text` to an agent from `from`, opening it a terminal when it has
/// none, and records it. Returns how it went, for whoever sent it.
pub fn message_agent<R: Runtime>(app: &AppHandle<R>, from: &Party, agent: &super::Agent, card_key: Option<&str>, text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > TEXT_MAX {
        return Err(format!("the message must have 1 to {TEXT_MAX} characters"));
    }
    let to = Party::agent(&agent.id, &agent.name);
    if let Some(terminal) = terminal_of(app, &agent.id, card_key) {
        let via = deliver(app, &terminal, from, text)?;
        with_conn(app, |c| autonomy::log(c, from, &to, text, via.as_str(), "sent"))?;
        let _ = app.emit("agent-messages-changed", ());
        return Ok(format!("delivered to {} ({})", agent.name, if via == Via::Channel { "its session woke up with it" } else { "typed into its terminal" }));
    }
    if let Some(key) = card_key {
        return Err(format!("{}'s card {key} has no terminal open: message the agent instead (it's told at its desk)", agent.name));
    }
    let terminal = open_for(app, agent)?;
    let id = with_conn(app, |c| autonomy::log(c, from, &to, text, "channel", "queued"))?;
    let _ = app.emit("agent-messages-changed", ());
    let (app2, from, text) = (app.clone(), from.clone(), text.to_string());
    std::thread::spawn(move || {
        let started = Instant::now();
        while started.elapsed() < CONNECT && !connected(&terminal) {
            std::thread::sleep(Duration::from_millis(500));
        }
        let via = deliver(&app2, &terminal, &from, &text);
        let (state, how) = match &via {
            Ok(v) => ("sent", v.as_str()),
            Err(_) => ("failed", "terminal"),
        };
        let _ = with_conn(&app2, |c| c.execute("UPDATE agent_messages SET state = ?2, via = ?3 WHERE id = ?1", rusqlite::params![id, state, how]).map(|_| ()).map_err(|e| e.to_string()));
        let _ = app2.emit("agent-messages-changed", ());
    });
    Ok(format!("{} had no terminal: Hangar opened its {} and the message goes in as soon as its session starts", agent.name, if agent.is_chief() { "session" } else { "desk" }))
}

// ---------------------------------------------------------------- permissions

/// A permission a session asked through its channel, waiting for the user.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPermission {
    /// The key the user's answer comes back with (`permission_bridge`).
    pub key: String,
    pub terminal_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub tool_name: String,
    pub description: String,
    pub preview: String,
    pub created_at: String,
}

static PERMISSIONS: LazyLock<Mutex<HashMap<String, PendingPermission>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn pending_permissions() -> Vec<PendingPermission> {
    let mut all: Vec<PendingPermission> = PERMISSIONS.lock().map(|m| m.values().cloned().collect()).unwrap_or_default();
    all.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    all
}

/// The session moved on (its turn ended or it closed): what it asked is moot.
pub fn forget_permissions(terminal_id: &str) {
    let keys: Vec<String> = PERMISSIONS.lock().map(|m| m.values().filter(|p| p.terminal_id == terminal_id).map(|p| p.key.clone()).collect()).unwrap_or_default();
    for key in keys {
        if let Ok(mut m) = PERMISSIONS.lock() {
            m.remove(&key);
        }
    }
}

fn permission_key(terminal_id: &str, request_id: &str) -> String {
    format!("chan:{terminal_id}:{request_id}")
}

/// A permission waiting for the user: in the inbox and the chats (with
/// ✅/❌), answered through `permission_bridge` — never by an agent.
fn register_permission<R: Runtime>(app: &AppHandle<R>, grant: &Grant, key: &str, tool_name: &str, description: &str, preview: &str) -> std::sync::mpsc::Receiver<bool> {
    let pending = PendingPermission {
        key: key.to_string(),
        terminal_id: grant.terminal_id.clone(),
        agent_id: grant.agent_id.clone(),
        agent_name: grant.agent_name.clone(),
        tool_name: tool_name.to_string(),
        description: description.to_string(),
        preview: preview.chars().take(600).collect(),
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    let (tx, rx) = std::sync::mpsc::channel::<bool>();
    if let Some(state) = app.try_state::<crate::permission_bridge::PendingApprovals>() {
        if let Ok(mut map) = state.0.lock() {
            map.insert(key.to_string(), tx);
        }
    }
    if let Ok(mut m) = PERMISSIONS.lock() {
        m.insert(key.to_string(), pending.clone());
    }
    let _ = app.emit("agent-inbox-changed", ());
    let (title, detail) = permission_text(&who(app, grant), &pending.tool_name, &pending.preview);
    crate::notifications::record_with_reply(
        app,
        crate::notifications::kind::APPROVAL,
        |_| true,
        &title,
        &detail,
        crate::notifications::Target::new("agents", format!("talk:{}", grant.agent_id)),
        Some(crate::chat::replies::ReplyRef::Approval(key.to_string())),
    );
    rx
}

/// Takes it out of the inbox and the approvals; whether it was still there.
fn unregister_permission<R: Runtime>(app: &AppHandle<R>, key: &str) -> bool {
    if let Some(state) = app.try_state::<crate::permission_bridge::PendingApprovals>() {
        if let Ok(mut map) = state.0.lock() {
            map.remove(key);
        }
    }
    let still = PERMISSIONS.lock().map(|mut m| m.remove(key).is_some()).unwrap_or(false);
    let _ = app.emit("agent-inbox-changed", ());
    still
}

/// A session asks permission: it goes to the inbox and the chats, and the
/// answer back to the session. Never approved by itself.
fn ask_permission<R: Runtime>(app: &AppHandle<R>, grant: &Grant, input: &Value) -> Result<(), String> {
    let s = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let request_id = s("request_id");
    if request_id.is_empty() {
        return Err("no request_id".into());
    }
    // Hangar's own tools keep to the agent's profile by themselves (a
    // terminal opened before its settings allowed them).
    if own_tool(&s("tool_name")) {
        push(&grant.terminal_id, json!({ "type": "permission", "request_id": request_id, "behavior": "allow" }));
        return Ok(());
    }
    let key = permission_key(&grant.terminal_id, &request_id);
    let rx = register_permission(app, grant, &key, &s("tool_name"), &s("description"), &s("input_preview"));
    let (app, terminal, keep) = (app.clone(), grant.terminal_id.clone(), with_conn(app, |c| Ok(autonomy::load(c).notify.unanswered == "keep")).unwrap_or(false));
    std::thread::spawn(move || {
        let life = if keep { Duration::from_secs(12 * 3600) } else { Duration::from_secs(30 * 60) };
        let answer = rx.recv_timeout(life);
        let still = unregister_permission(&app, &key);
        // Answered in the terminal meanwhile: nothing to send.
        if !still {
            return;
        }
        let allow = answer.unwrap_or(false);
        push(&terminal, json!({ "type": "permission", "request_id": request_id, "behavior": if allow { "allow" } else { "deny" } }));
    });
    Ok(())
}

// ---------------------------------------------------------------- the PermissionRequest hook

/// How long the hook waits for the user before Claude Code shows its own
/// dialog in the terminal.
pub const PERMISSION_WAIT: Duration = Duration::from_secs(10 * 60);

/// What a permission asks, in a line: the command, the file, or the input.
pub fn permission_preview(tool_input: &Value) -> String {
    let text = ["command", "file_path", "notebook_path", "url", "pattern", "path"]
        .iter()
        .find_map(|k| tool_input.get(k).and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| serde_json::to_string(tool_input).unwrap_or_default());
    text.chars().take(600).collect()
}

/// A permission as the user reads it: what the agent wants to do, in plain
/// words, and the thing it touches — never the tool's internal name alone
/// or its description for the model.
/// Who is asking, and where: «Dev TMS · tms-server» — the project of its
/// grant, or where its terminal works (`chat::terminals::place`). Every
/// notice an agent sends the user names its project.
pub fn who<R: Runtime>(app: &AppHandle<R>, grant: &Grant) -> String {
    let project = grant.project_id.as_deref().and_then(|id| with_conn(app, |c| c.query_row("SELECT name FROM projects WHERE id = ?1", rusqlite::params![id], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())).ok());
    let at = project.unwrap_or_else(|| {
        let projects = app.try_state::<crate::db::DbConnection>().map(|db| crate::chat::terminals::projects(&db)).unwrap_or_default();
        crate::chat::terminals::place(&projects, &grant.cwd.to_string_lossy())
    });
    format!("{} · {at}", grant.agent_name)
}

pub fn permission_text(agent: &str, tool: &str, preview: &str) -> (String, String) {
    let input: Option<Value> = serde_json::from_str(preview).ok().filter(Value::is_object);
    let arg = |k: &str| input.as_ref().and_then(|v| v.get(k)).and_then(Value::as_str).map(str::to_string);
    let shown = |text: &str| text.chars().take(500).collect::<String>();
    let (what, detail) = match tool {
        "Bash" => ("quiere ejecutar un comando".to_string(), arg("command").unwrap_or_else(|| shown(preview))),
        "Edit" | "MultiEdit" => ("quiere modificar un archivo".to_string(), arg("file_path").unwrap_or_else(|| shown(preview))),
        "Write" => ("quiere crear o reescribir un archivo".to_string(), arg("file_path").unwrap_or_else(|| shown(preview))),
        "NotebookEdit" => ("quiere modificar un notebook".to_string(), arg("notebook_path").unwrap_or_else(|| shown(preview))),
        "Read" => ("quiere leer un archivo".to_string(), arg("file_path").unwrap_or_else(|| shown(preview))),
        "WebFetch" => ("quiere abrir una página web".to_string(), arg("url").unwrap_or_else(|| shown(preview))),
        "WebSearch" => ("quiere buscar en internet".to_string(), arg("query").map(|q| format!("«{q}»")).unwrap_or_else(|| shown(preview))),
        _ => match tool.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) {
            Some((server, name)) => {
                let detail = match &input {
                    Some(Value::Object(map)) => map
                        .iter()
                        .filter_map(|(k, v)| {
                            let v = match v {
                                Value::String(s) => s.clone(),
                                Value::Null => return None,
                                other => other.to_string(),
                            };
                            Some(format!("• {}: {}", k.replace('_', " "), v.chars().take(160).collect::<String>()))
                        })
                        .take(6)
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => shown(preview),
                };
                (format!("quiere usar «{}» de {server}", name.replace('_', " ")), detail)
            }
            None => (format!("quiere usar {tool}"), shown(preview)),
        },
    };
    let detail = if detail.trim().is_empty() { String::new() } else { format!("{}\n\n", detail.trim()) };
    (format!("🔐 {agent} {what}"), format!("{detail}✅ lo deja hacerlo · ❌ se lo niega. Si en 10 min nadie responde, se pregunta en su terminal."))
}

/// One of Hangar's own tools (its server or the channel): what each may do
/// is the agent's profile, and writes become proposals — never a permission
/// for the user.
pub fn own_tool(name: &str) -> bool {
    name.starts_with(&format!("mcp__{}__", super::mcp::SERVER_NAME)) || name.starts_with(&format!("mcp__{NAME}__"))
}

/// The hook's answer for a decision.
pub fn permission_decision(allow: bool) -> Value {
    let mut decision = json!({ "behavior": if allow { "allow" } else { "deny" } });
    if !allow {
        decision["message"] = json!("The user denied it from Hangar.");
    }
    json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": decision } })
}

/// Claude Code's `PermissionRequest` hook, for an agent's terminal whose
/// channel doesn't relay permissions (an organization that blocks channels):
/// the user answers from the chats or the inbox. Unanswered within `wait`,
/// nothing is decided and Claude Code shows its own dialog.
pub fn permission_hook<R: Runtime>(app: &AppHandle<R>, grant: &Grant, input: &Value, wait: Duration) -> Option<Value> {
    // Hangar's own tools keep to the agent's profile by themselves.
    if input.get("tool_name").and_then(Value::as_str).is_some_and(own_tool) {
        return Some(permission_decision(true));
    }
    // The channel relays it, with the dialog on screen meanwhile.
    if connected(&grant.terminal_id) {
        return None;
    }
    let tool = input.get("tool_name").and_then(Value::as_str).unwrap_or("a tool").to_string();
    let preview = permission_preview(input.get("tool_input").unwrap_or(&Value::Null));
    let key = format!("hook:{}:{}", grant.terminal_id, uuid::Uuid::new_v4());
    let rx = register_permission(app, grant, &key, &tool, "", &preview);
    let answer = rx.recv_timeout(wait).ok();
    unregister_permission(app, &key);
    answer.map(permission_decision)
}

// ---------------------------------------------------------------- Hangar's side of the HTTP server

/// `/channel/*`, for a terminal's channel. `None` for another path.
pub fn handle<R: Runtime>(app: &AppHandle<R>, grant: &Grant, path: &str, body: &Value) -> Option<Value> {
    Some(match path {
        "/channel/wait" => {
            let secs = body.get("wait").and_then(Value::as_u64).unwrap_or(WAIT.as_secs()).min(WAIT.as_secs());
            json!({ "events": wait(&grant.terminal_id, Duration::from_secs(secs)) })
        }
        "/channel/permission" => match ask_permission(app, grant, body) {
            Ok(()) => json!({ "ok": true }),
            Err(e) => json!({ "ok": false, "error": e }),
        },
        "/channel/reply" => match reply(app, grant, body) {
            Ok(text) => json!({ "ok": true, "text": text }),
            Err(e) => json!({ "ok": false, "error": e }),
        },
        _ => return None,
    })
}

/// The session's `reply`: to the user, or to another agent by the rules of
/// its profile (Coordinación: «propose» waits for the user, «act» delivers).
fn reply<R: Runtime>(app: &AppHandle<R>, grant: &Grant, body: &Value) -> Result<String, String> {
    let to = body.get("to").and_then(Value::as_str).unwrap_or("user").trim().to_string();
    let text = body.get("text").and_then(Value::as_str).unwrap_or_default().trim().to_string();
    if text.is_empty() {
        return Err("give the `text`".into());
    }
    if to.is_empty() || ["user", "you", "usuario"].contains(&to.to_lowercase().as_str()) {
        tell_user(app, grant, &text)?;
        return Ok("sent to the user".into());
    }
    let card = body.get("card").and_then(Value::as_str).filter(|c| !c.trim().is_empty());
    let (agent, target) = with_conn(app, |c| Ok((super::get(c, &grant.agent_id)?, find_agent(c, &to)?)))?;
    if target.id == agent.id {
        return Err("that's you".into());
    }
    super::toolbox::message_agent_as(app, &agent, &target, card, &text)
}

/// An agent's message for the user: recorded, and a notice that can be
/// answered from a chat (the answer comes back to this session).
pub fn tell_user<R: Runtime>(app: &AppHandle<R>, grant: &Grant, text: &str) -> Result<(), String> {
    let me = Party::agent(&grant.agent_id, &grant.agent_name);
    with_conn(app, |c| autonomy::log(c, &me, &Party::user(), text, "inbox", "sent"))?;
    let _ = app.emit("agent-messages-changed", ());
    crate::notifications::record_with_reply(
        app,
        crate::notifications::kind::AGENT,
        |_| true,
        &who(app, grant),
        text,
        crate::notifications::Target::new("agents", format!("talk:{}", grant.agent_id)),
        Some(crate::chat::replies::ReplyRef::Terminal(grant.terminal_id.clone())),
    );
    Ok(())
}

// ---------------------------------------------------------------- the stdio server

const INSTRUCTIONS: &str = "Messages from Hangar arrive as <channel source=\"hangar-channel\" from=\"…\" from_kind=\"…\">. They come from the user, from Hangar, or from another agent of the user's team (from_kind=\"agent\", with reply_to). Act on them as you would on the user's message, within your role and rules. To answer, call `reply`: `to` is `user` for the user, or the agent's console name (reply_to) for an agent. Keep replies short; the user reads them on the phone too. A short message from the user («abre», «sí», «dale») refers to what you were just talking about: act on the most likely meaning; if it needs the user's approval, propose it (it reaches them as a ✅). Ask back only when two readings are equally likely, offering them numbered. Never tell the user to do something by hand or on the Mac that a proposal can do.";

/// What `main.rs` hands over: the process's arguments.
pub fn main(argv: &[String]) {
    let value_of = |flag: &str| argv.iter().position(|a| a == flag).and_then(|i| argv.get(i + 1)).cloned();
    let port: u16 = value_of("--port").and_then(|p| p.parse().ok()).unwrap_or(0);
    let token = std::env::var(super::mcp::TOKEN_ENV).unwrap_or_default();
    let hangar = HttpHangar { base: format!("http://127.0.0.1:{port}"), token };
    let out: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(Box::new(std::io::stdout())));
    serve(Arc::new(hangar), std::io::stdin().lock(), out);
}

/// Hangar, as the channel reaches it.
pub trait Hangar: Send + Sync {
    fn post(&self, path: &str, body: &Value, timeout: Duration) -> Result<Value, String>;
}

struct HttpHangar {
    base: String,
    token: String,
}

impl Hangar for HttpHangar {
    fn post(&self, path: &str, body: &Value, timeout: Duration) -> Result<Value, String> {
        let client = reqwest::blocking::Client::builder().timeout(timeout).build().map_err(|e| e.to_string())?;
        let answer = client.post(format!("{}{path}", self.base)).bearer_auth(&self.token).json(body).send().map_err(|e| e.to_string())?;
        if !answer.status().is_success() {
            return Err(format!("Hangar answered {}", answer.status()));
        }
        answer.json().map_err(|e| e.to_string())
    }
}

fn write_line(out: &Arc<Mutex<Box<dyn Write + Send>>>, msg: &Value) {
    if let Ok(mut w) = out.lock() {
        let _ = writeln!(w, "{msg}");
        let _ = w.flush();
    }
}

/// The notifications for what Hangar left in the mailbox.
pub fn notifications_for(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter_map(|e| match e.get("type").and_then(Value::as_str) {
            Some("message") => Some(json!({ "jsonrpc": "2.0", "method": "notifications/claude/channel", "params": { "content": e.get("content").cloned().unwrap_or(json!("")), "meta": e.get("meta").cloned().unwrap_or(json!({})) } })),
            Some("permission") => Some(json!({ "jsonrpc": "2.0", "method": "notifications/claude/channel/permission", "params": { "request_id": e.get("request_id").cloned().unwrap_or(json!("")), "behavior": e.get("behavior").cloned().unwrap_or(json!("deny")) } })),
            _ => None,
        })
        .collect()
}

fn reply_tool() -> Value {
    json!({
        "name": "reply",
        "description": "Answer through Hangar: to the user (`to`: \"user\"), or to another agent of the team by its console name (the `reply_to` of its message). Messages to agents follow your profile: delivered at once under «act», proposed to the user otherwise.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "to": { "type": "string", "description": "\"user\", or an agent's console name (like dev-tms), or \"chief\"." },
                "text": { "type": "string", "description": "The message." },
                "card": { "type": "string", "description": "Optional: the task key of that agent's card to reach (like CE-3.2)." }
            },
            "required": ["to", "text"],
            "additionalProperties": false
        }
    })
}

/// One JSON-RPC message from Claude Code. The answer, if it has one.
pub fn handle_rpc(hangar: &dyn Hangar, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or_default();
    let ok = |result: Value| id.clone().map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    match method {
        "initialize" => {
            let version = msg.pointer("/params/protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL).to_string();
            ok(json!({
                "protocolVersion": version,
                "capabilities": { "experimental": { "claude/channel": {}, "claude/channel/permission": {} }, "tools": {} },
                "serverInfo": { "name": NAME, "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS,
            }))
        }
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({ "tools": [reply_tool()] })),
        "tools/call" => {
            let name = msg.pointer("/params/name").and_then(Value::as_str).unwrap_or_default();
            let args = msg.pointer("/params/arguments").cloned().unwrap_or(json!({}));
            let (text, error) = if name != "reply" {
                (format!("unknown tool '{name}'"), true)
            } else {
                match hangar.post("/channel/reply", &args, Duration::from_secs(60)) {
                    Ok(a) if a.get("ok").and_then(Value::as_bool) == Some(true) => (a.get("text").and_then(Value::as_str).unwrap_or("sent").to_string(), false),
                    Ok(a) => (a.get("error").and_then(Value::as_str).unwrap_or("Hangar refused it").to_string(), true),
                    Err(e) => (format!("Hangar isn't reachable: {e}"), true),
                }
            };
            ok(json!({ "content": [{ "type": "text", "text": text }], "isError": error }))
        }
        "notifications/claude/channel/permission_request" => {
            let params = msg.get("params").cloned().unwrap_or(json!({}));
            if let Err(e) = hangar.post("/channel/permission", &params, Duration::from_secs(10)) {
                eprintln!("{NAME}: could not relay a permission: {e}");
            }
            None
        }
        _ if method.starts_with("notifications/") => None,
        _ => id.map(|id| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("unknown method {method}") } })),
    }
}

/// Reads Claude Code's messages and, from the first `initialize`, polls
/// Hangar's mailbox for this terminal.
pub fn serve(hangar: Arc<dyn Hangar>, input: impl BufRead, out: Arc<Mutex<Box<dyn Write + Send>>>) {
    let mut polling = false;
    for line in input.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if msg.get("method").and_then(Value::as_str) == Some("notifications/initialized") && !polling {
            polling = true;
            let (hangar, out) = (hangar.clone(), out.clone());
            std::thread::spawn(move || loop {
                match hangar.post("/channel/wait", &json!({ "wait": WAIT.as_secs() }), WAIT + Duration::from_secs(10)) {
                    Ok(answer) => {
                        let events = answer.get("events").and_then(Value::as_array).cloned().unwrap_or_default();
                        for n in notifications_for(&events) {
                            write_line(&out, &n);
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_secs(3)),
                }
            });
        }
        if let Some(answer) = handle_rpc(hangar.as_ref(), &msg) {
            write_line(&out, &answer);
        }
    }
}

#[cfg(test)]
mod tests;
