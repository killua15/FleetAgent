//! An agent's desk (spec 5): one Claude Code session per agent and project,
//! always the same conversation, where the user hands out work and asks how
//! it goes. It edits nothing — `Edit`, `Write` and `NotebookEdit` are denied
//! and its sandbox can't write in the project — and it has no git or tracker
//! tools: it works through the desk tools of the Hangar MCP server below,
//! which act on the agent's own cards in that project only.

use super::cards::{self, Card, NewCard};
use super::mcp::Grant;
use crate::db::DbConnection;
use crate::terminals::{InitCommand, TargetKind, TerminalInfo, TerminalTarget};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// The desk tools, by name.
pub const TOOLS: [&str; 9] = ["board", "cards", "give_cards", "tell_card", "pause_card", "resume_card", "dependencies", "propose_dependency", "check_merge_requests"];

/// Tools a desk never gets, refused even if called by name.
pub const DENIED: [&str; 7] = ["git_fetch", "git_push", "open_merge_request", "task_status", "mr_reply", "mr_threads", "merge_request_merge"];

/// A message for a card that wasn't open, typed in when it opens.
static PENDING: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// Leaves a message for a card that isn't open (the heartbeat, spec 7).
pub(crate) fn leave_message(card_id: &str, text: &str) {
    if let Ok(mut pending) = PENDING.lock() {
        pending.get_or_insert_with(HashMap::new).insert(card_id.to_string(), text.split_whitespace().collect::<Vec<_>>().join(" "));
    }
}

pub(crate) fn take_pending(card_id: &str) -> Option<String> {
    PENDING.lock().ok()?.get_or_insert_with(HashMap::new).remove(card_id)
}

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn clip(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > max {
        format!("{}…", text.chars().take(max).collect::<String>())
    } else {
        text
    }
}

/// The desk's `permissions` in its settings: nothing that edits, and its own
/// tools without asking (the user's choice).
pub fn permissions() -> Value {
    let allow: Vec<String> = TOOLS.iter().map(|t| format!("mcp__{}__{t}", super::mcp::SERVER_NAME)).collect();
    json!({ "deny": ["Edit", "Write", "NotebookEdit"], "allow": allow })
}

/// The tool definitions a desk terminal lists.
pub fn tool_defs() -> Vec<Value> {
    let key = json!({ "type": "string", "description": "The task key, as `cards` or `board` show it (CU-86abc, 128…)" });
    vec![
        json!({ "name": "board", "description": "The tasks assigned to the user in this project's trackers, marking the ones that are already a card and whose. Read only.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "title": "Read the board", "readOnlyHint": true, "openWorldHint": true } }),
        json!({ "name": "cards", "description": "Your cards in this project: state (queued, planning, working, paused, review, done), queue place, tracker status, branch, a pending question to the user, and what the card's session said when its last turn ended. Answer \"how is X going\" from this.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "title": "Your cards", "readOnlyHint": true, "openWorldHint": false } }),
        json!({ "name": "give_cards", "description": "Turn board tasks into your cards, like the user's «Give to the agent»: each gets its own worktree, branch and session, starts in plan mode, and waits in your queue when your \"in parallel\" limit is reached.",
            "inputSchema": { "type": "object", "properties": {
                "keys": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Task keys from `board`" },
                "feature": { "type": "string", "description": "Optional: the feature they belong to (its code or title), to narrow their memory" } },
                "required": ["keys"], "additionalProperties": false },
            "annotations": { "title": "Take tasks", "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false } }),
        json!({ "name": "tell_card", "description": "Write to one of your cards' sessions, as if the user typed it. When its terminal is closed it is reopened with the message (or queued first when no slot is free). Refused while the card waits for the user's answer to its question: the user answers questions, never you.",
            "inputSchema": { "type": "object", "properties": { "key": key, "text": { "type": "string", "description": "The message" } }, "required": ["key", "text"], "additionalProperties": false },
            "annotations": { "title": "Tell a card", "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false } }),
        json!({ "name": "pause_card", "description": "Stop one of your cards: its terminal closes (the conversation is kept), the card goes to paused and its task to paused when it was in progress. Frees its slot, so the next queued card starts.",
            "inputSchema": { "type": "object", "properties": { "key": key }, "required": ["key"], "additionalProperties": false },
            "annotations": { "title": "Pause a card", "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true } }),
        json!({ "name": "resume_card", "description": "Resume one of your cards in its own conversation: now if a slot is free, otherwise first in your queue.",
            "inputSchema": { "type": "object", "properties": { "key": key }, "required": ["key"], "additionalProperties": false },
            "annotations": { "title": "Resume a card", "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false } }),
        json!({ "name": "dependencies", "description": "The dependency graph around your cards in this project: which task waits on which, where each arrow comes from (tracker, subtask order, an agent, the user), which are approved, proposed or rejected, each task's status, and why a card waits (or what it's stacked on). Read only.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "title": "Dependencies", "readOnlyHint": true, "openWorldHint": true } }),
        json!({ "name": "propose_dependency", "description": "Propose that a task waits on another (for example, it uses a table the other creates). Only proposes: the user approves or rejects it in Hangar, and the cards involved wait until then. You can't approve it, and an arrow the user rejected can't be proposed again.",
            "inputSchema": { "type": "object", "properties": {
                "task": { "type": "string", "description": "The key of the task that waits" },
                "depends_on": { "type": "string", "description": "The key of the task it waits on" },
                "reason": { "type": "string", "description": "Why, in one sentence the user will read" } },
                "required": ["task", "depends_on", "reason"], "additionalProperties": false },
            "annotations": { "title": "Propose a dependency", "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false } }),
        json!({ "name": "check_merge_requests", "description": "Run a heartbeat round now over your cards' merge requests in this project: reads their threads and state (no model), wakes a card whose comments wait for an answer, and says what each one still needs. Never merges or approves.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "title": "Check merge requests now", "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true } }),
    ]
}

// ---------------------------------------------------------------- the desk

#[derive(Debug, Clone, PartialEq)]
pub struct Desk {
    pub agent_id: String,
    pub project_id: String,
    pub conversation_id: Option<String>,
    pub terminal_id: Option<String>,
    pub seen_event: i64,
    pub seen_question_at: String,
}

pub fn get(conn: &Connection, agent_id: &str, project_id: &str) -> Result<Option<Desk>, String> {
    conn.query_row(
        "SELECT agent_id, project_id, conversation_id, terminal_id, seen_event, seen_question_at FROM agent_desks WHERE agent_id = ?1 AND project_id = ?2",
        params![agent_id, project_id],
        |r| Ok(Desk { agent_id: r.get(0)?, project_id: r.get(1)?, conversation_id: r.get(2)?, terminal_id: r.get(3)?, seen_event: r.get(4)?, seen_question_at: r.get(5)? }),
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// The desk, made when it doesn't exist yet. A new desk has seen everything
/// up to now: it hears about what happens from here on.
pub fn ensure(conn: &Connection, agent_id: &str, project_id: &str) -> Result<Desk, String> {
    if let Some(desk) = get(conn, agent_id, project_id)? {
        return Ok(desk);
    }
    let last: i64 = conn.query_row("SELECT COALESCE(MAX(id), 0) FROM card_events", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO agent_desks (agent_id, project_id, seen_event, seen_question_at, created_at) VALUES (?1, ?2, ?3, ?4, ?4)",
        params![agent_id, project_id, last, now()],
    )
    .map_err(|e| e.to_string())?;
    get(conn, agent_id, project_id)?.ok_or_else(|| "the desk could not be made".to_string())
}

/// What happened to the desk's cards since it last heard, as lines; marks it
/// heard. Empty when nothing did.
pub fn news(conn: &Connection, agent_id: &str, project_id: &str) -> Result<Vec<String>, String> {
    let desk = ensure(conn, agent_id, project_id)?;
    let mut lines = Vec::new();
    let mut last = desk.seen_event;
    {
        let mut stmt = conn
            .prepare(
                "SELECT e.id, c.key, e.from_state, e.to_state, e.status, e.note, e.by_whom FROM card_events e JOIN agent_cards c ON c.id = e.card_id
                 WHERE c.agent_id = ?1 AND c.project_id = ?2 AND e.id > ?3 ORDER BY e.id LIMIT 50",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![agent_id, project_id, desk.seen_event], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?))
            })
            .map_err(|e| e.to_string())?;
        for (id, key, from, to, status, note, by) in rows.filter_map(Result::ok) {
            last = last.max(id);
            let (from, to) = (from.unwrap_or_default(), to.unwrap_or_default());
            let mut line = if from == to { format!("{key}: {note}") } else { format!("{key}: {from} → {to}") };
            if from != to && !note.is_empty() {
                line.push_str(&format!(" ({note})"));
            }
            if let Some(status) = status.filter(|s| !s.is_empty()) {
                line.push_str(&format!(" · tracker: {status}"));
            }
            if by == "outside" {
                line.push_str(" · moved outside Hangar");
            }
            lines.push(line);
        }
    }
    let mut seen_question = desk.seen_question_at.clone();
    {
        let mut stmt = conn
            .prepare(
                "SELECT q.asked_at, c.key, q.questions_json FROM agent_questions q JOIN agent_cards c ON c.id = q.card_id
                 WHERE c.agent_id = ?1 AND c.project_id = ?2 AND q.state = 'pending' AND q.asked_at > ?3 ORDER BY q.asked_at",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![agent_id, project_id, desk.seen_question_at], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
            .map_err(|e| e.to_string())?;
        for (at, key, questions) in rows.filter_map(Result::ok) {
            if at > seen_question {
                seen_question = at;
            }
            let questions: Value = serde_json::from_str(&questions).unwrap_or(Value::Null);
            lines.push(format!("{key} asks the user: {}", super::questions::describe(&questions).replace('\n', " · ")));
        }
    }
    conn.execute(
        "UPDATE agent_desks SET seen_event = ?3, seen_question_at = ?4 WHERE agent_id = ?1 AND project_id = ?2",
        params![agent_id, project_id, last, seen_question],
    )
    .map_err(|e| e.to_string())?;
    Ok(lines)
}

/// For the prompt hook: the news, as a message for the desk.
pub fn notice<R: Runtime>(app: &AppHandle<R>, grant: &Grant) -> Option<String> {
    let project = grant.desk.as_deref()?;
    let lines = with_conn(app, |c| news(c, &grant.agent_id, project)).ok()?;
    (!lines.is_empty()).then(|| format!("Hangar — since you last heard, on your cards:\n- {}", lines.join("\n- ")))
}

/// Opens the agent's desk for a project, or returns it when it's open.
pub fn open<R: Runtime>(app: &AppHandle<R>, agent_id: &str, project_id: &str, cols: u16, rows: u16) -> Result<TerminalInfo, String> {
    let (agent, desk, config_dir) = with_conn(app, |c| {
        let agent = super::get(c, agent_id)?;
        let desk = ensure(c, agent_id, project_id)?;
        let config_dir: Option<String> = match &agent.account_id {
            Some(acc) => c.query_row("SELECT config_dir_path FROM accounts WHERE id = ?1", params![acc], |r| r.get(0)).optional().map_err(|e| e.to_string())?,
            None => None,
        };
        Ok((agent, desk, config_dir))
    })?;
    let account_id = agent.account_id.clone().ok_or_else(|| format!("'{}' has no account: choose one in its profile", agent.name))?;
    if let Some(info) = desk.terminal_id.as_deref().and_then(|id| crate::terminals::terminal_by_id(app, id)) {
        return Ok(info);
    }
    // Its own conversation when the CLI still has it, else a fresh one.
    let resume = desk.conversation_id.clone().filter(|uuid| config_dir.as_deref().is_some_and(|dir| crate::terminals::session_is_resumable(app, &account_id, dir, uuid)));
    let target = TerminalTarget { kind: TargetKind::Project, id: project_id.to_string() };
    let launch = super::AgentLaunch { agent, read_only: false, card: None, desk: Some(project_id.to_string()) };
    let info = match resume {
        Some(uuid) => crate::terminals::open_agent_terminal_with(app.clone(), target, launch, InitCommand::Resume, Some(uuid), None, cols, rows)?,
        None => crate::terminals::open_agent_terminal_with(app.clone(), target, launch, InitCommand::Start, None, None, cols, rows)?,
    };
    with_conn(app, |c| {
        c.execute(
            "UPDATE agent_desks SET terminal_id = ?3, conversation_id = COALESCE(?4, conversation_id) WHERE agent_id = ?1 AND project_id = ?2",
            params![agent_id, project_id, info.id, info.session_uuid],
        )
        .map_err(|e| e.to_string())
    })?;
    Ok(info)
}

/// A terminal closed: a desk lets go of it (its conversation stays).
pub fn terminal_closed<R: Runtime>(app: &AppHandle<R>, terminal_id: &str) {
    let _ = with_conn(app, |c| c.execute("UPDATE agent_desks SET terminal_id = NULL WHERE terminal_id = ?1", params![terminal_id]).map_err(|e| e.to_string()));
}

// ---------------------------------------------------------------- tools

/// A desk tool call. `None` when `name` isn't a desk tool.
pub fn call<R: Runtime>(app: &AppHandle<R>, grant: &Grant, name: &str, args: &Value) -> Option<Result<String, String>> {
    let project = grant.desk.as_deref()?;
    let key = || args.get("key").and_then(Value::as_str).map(str::trim).filter(|k| !k.is_empty()).ok_or("which card? give its key".to_string());
    Some(match name {
        "board" => board(app, grant, project),
        "cards" => list_cards(app, grant, project),
        "give_cards" => {
            let keys: Vec<String> = args.get("keys").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
            give(app, grant, project, &keys, args.get("feature").and_then(Value::as_str))
        }
        "tell_card" => match (key(), args.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty())) {
            (Ok(k), Some(text)) => tell(app, grant, project, k, text),
            (Err(e), _) => Err(e),
            (_, None) => Err("what should the card be told?".to_string()),
        },
        "pause_card" => key().and_then(|k| pause(app, grant, project, k)),
        "resume_card" => key().and_then(|k| resume(app, grant, project, k, None)),
        "dependencies" => dependencies(app, project),
        "check_merge_requests" => {
            let rounds = super::heartbeat::check_agent(app, &grant.agent_id, Some(project));
            if rounds.is_empty() {
                return Some(Ok("None of your cards in this project has a merge request to watch.".to_string()));
            }
            let lines = rounds
                .into_iter()
                .map(|(id, r)| {
                    let key = with_conn(app, |c| cards::get(c, &id)).map(|c| c.key).unwrap_or(id);
                    match r {
                        Ok(r) if r.merged => format!("{key}: merged — its card is done."),
                        Ok(r) if r.closed => format!("{key}: closed without merging."),
                        Ok(r) if r.woke.is_some() => format!("{key}: {} thread(s) wait for an answer — its session was told.", r.pending),
                        Ok(r) if r.pending > 0 => format!("{key}: {} thread(s) wait for an answer (told already, or waiting two quiet minutes).", r.pending),
                        Ok(r) if r.ready => format!("{key}: every thread answered; it meets the policy — a person merges it."),
                        Ok(_) => format!("{key}: every thread answered."),
                        Err(e) => format!("{key}: couldn't be read — {e}"),
                    }
                })
                .collect::<Vec<_>>();
            Ok(lines.join("\n"))
        }
        "propose_dependency" => {
            let text = |name: &str| args.get(name).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
            match (text("task"), text("depends_on"), text("reason")) {
                (Some(task), Some(on), Some(reason)) => propose_dependency(app, project, &task, &on, &reason),
                _ => Err("give the task, the task it waits on, and why".to_string()),
            }
        }
        _ => return None,
    })
}

fn dependencies<R: Runtime>(app: &AppHandle<R>, project: &str) -> Result<String, String> {
    if let Err(e) = super::deps::refresh(app, project) {
        log::info!("desk: reading the tasks failed ({e}); using the last read");
    }
    let view = with_conn(app, |c| super::deps::graph(c, project, &[]))?;
    Ok(super::deps::describe(&view))
}

/// A task of the project by its key (or id), as the last read saw it.
fn task_by_key(conn: &Connection, project: &str, key: &str) -> Result<Option<(String, String)>, String> {
    conn.query_row(
        "SELECT source_id, external_id FROM task_status_seen WHERE project_id = ?1 AND (key = ?2 COLLATE NOCASE OR external_id = ?2) LIMIT 1",
        params![project, key],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

fn propose_dependency<R: Runtime>(app: &AppHandle<R>, project: &str, task: &str, on: &str, reason: &str) -> Result<String, String> {
    let find = |key: &str| with_conn(app, |c| task_by_key(c, project, key));
    if find(task)?.is_none() || find(on)?.is_none() {
        // Not read yet: read the board once.
        let _ = super::deps::refresh(app, project);
    }
    let (source, task_id) = find(task)?.ok_or_else(|| format!("{task} isn't a task Hangar has read in this project"))?;
    let (on_source, on_id) = find(on)?.ok_or_else(|| format!("{on} isn't a task Hangar has read in this project"))?;
    if source != on_source {
        return Err("both tasks have to be in the same tracker".into());
    }
    let added = with_conn(app, |c| super::deps::propose(c, project, &source, &task_id, &on_id, reason))?;
    if !added {
        return Ok(format!("{task} waiting on {on} is already known: see `dependencies`."));
    }
    super::deps::evaluate(app, project)?;
    Ok(format!("Proposed: {task} waits on {on}. The user approves or rejects it in Hangar; until then the cards involved wait."))
}

fn board<R: Runtime>(app: &AppHandle<R>, grant: &Grant, project: &str) -> Result<String, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let fetched = crate::task_sources::fetch_project(&db, project)?;
    let (all_cards, agents) = with_conn(app, |c| Ok((cards::list(c, None, Some(project))?, super::list(c)?)))?;
    let name_of = |id: &str| agents.iter().find(|a| a.id == id).map(|a| a.name.clone()).unwrap_or_default();
    let mut lines: Vec<String> = fetched
        .tasks
        .iter()
        .take(100)
        .map(|t| {
            let mut line = format!("{} «{}»", t.key, clip(&t.title, 120));
            if let Some(status) = &t.status {
                line.push_str(&format!(" [{status}]"));
            }
            if let Some(card) = all_cards.iter().find(|c| c.source_id == t.source_id && c.external_id == t.external_id) {
                let whose = if card.agent_id == grant.agent_id { "yours".to_string() } else { name_of(&card.agent_id) };
                line.push_str(&format!(" — card ({whose}, {})", card.state));
            }
            line
        })
        .collect();
    if lines.is_empty() {
        lines.push("Nothing assigned to the user in this project's trackers.".to_string());
    }
    if fetched.tasks.len() > 100 {
        lines.push(format!("…and {} more.", fetched.tasks.len() - 100));
    }
    for e in fetched.errors {
        lines.push(format!("(couldn't read: {e})"));
    }
    Ok(lines.join("\n"))
}

pub fn describe_card(card: &Card, question: Option<&str>) -> String {
    let mut line = format!("{} «{}» — {}", card.key, clip(&card.title, 120), card.state);
    if let Some(pos) = card.queue_position {
        line.push_str(&format!(" ({pos}º in the queue)"));
    }
    if let Some(status) = &card.last_status {
        line.push_str(&format!(" · tracker: {status}"));
    }
    if let Some(why) = &card.waiting {
        line.push_str(&format!(" · waits: {why}"));
    }
    if let Some(below) = &card.stacked_on_key {
        line.push_str(&format!(" · stacked on {below}"));
    }
    line.push_str(&format!(" · branch {}", card.branch));
    if let (Some(_), Some(note)) = (&card.sync_state, &card.sync_note) {
        line.push_str(&format!(" · {note}"));
    }
    if let Some(n) = card.mr_number {
        line.push_str(&match (card.pending_threads, card.fixing) {
            (0, _) => format!(" · MR !{n}: every thread answered"),
            (p, true) => format!(" · MR !{n}: fixing, {p} thread(s) pending"),
            (p, false) => format!(" · MR !{n}: {p} thread(s) pending"),
        });
    }
    if let Some((v, at)) = super::policy::last_verdict(&card.id) {
        let missing: Vec<&str> = v.conditions.iter().filter(|c| c.ok != Some(true)).map(|c| c.kind).collect();
        line.push_str(&if missing.is_empty() { format!(" · MR !{} meets the policy ({at})", v.number) } else { format!(" · MR !{} still needs: {} ({at})", v.number, missing.join(", ")) });
    }
    line.push_str(if card.terminal_id.is_some() { " · session open" } else { " · session closed" });
    if let Some(q) = question {
        line.push_str(&format!("\n  waits for the user's answer: {}", q.replace('\n', " · ")));
    }
    if let (Some(msg), Some(at)) = (&card.last_message, &card.last_message_at) {
        line.push_str(&format!("\n  last message ({at}): {}", clip(msg, 600)));
    }
    line
}

fn list_cards<R: Runtime>(app: &AppHandle<R>, grant: &Grant, project: &str) -> Result<String, String> {
    with_conn(app, |c| {
        let list = cards::list(c, Some(&grant.agent_id), Some(project))?;
        if list.is_empty() {
            return Ok("You have no cards in this project yet: `board` shows the tasks, `give_cards` takes them.".to_string());
        }
        let pending = super::questions::list(c, true)?;
        Ok(list
            .iter()
            .map(|card| {
                let q = pending.iter().find(|q| q.card_id.as_deref() == Some(card.id.as_str())).map(|q| super::questions::describe(&q.questions));
                describe_card(card, q.as_deref())
            })
            .collect::<Vec<_>>()
            .join("\n"))
    })
}

fn give<R: Runtime>(app: &AppHandle<R>, grant: &Grant, project: &str, keys: &[String], feature: Option<&str>) -> Result<String, String> {
    if keys.is_empty() {
        return Err("which tasks? give their keys from `board`".to_string());
    }
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let tasks = crate::task_sources::fetch_project(&db, project)?.tasks;
    let feature = match feature.map(str::trim).filter(|f| !f.is_empty()) {
        Some(f) => {
            let wanted = f.to_lowercase();
            let options = super::board::feature_options_for(&db, project)?;
            Some(options.into_iter().find(|o| o.title.to_lowercase().contains(&wanted) || o.path.to_lowercase().contains(&wanted)).ok_or_else(|| format!("no feature matches «{f}»"))?)
        }
        None => None,
    };
    let mut made = Vec::new();
    let mut missing = Vec::new();
    for key in keys {
        let Some(task) = tasks.iter().find(|t| t.key.eq_ignore_ascii_case(key.trim()) || t.external_id == key.trim()) else {
            missing.push(key.clone());
            continue;
        };
        let new = NewCard { task: task.clone(), branch: task.suggested_branch.clone(), create: true, base_branch: None, notes: None, feature: feature.clone() };
        made.push(with_conn(app, |c| cards::enqueue(c, &grant.agent_id, project, &new))?);
    }
    if !made.is_empty() {
        // Say now which ones wait on a dependency (spec 6).
        let _ = with_conn(app, |c| {
            let max = super::get(c, &grant.agent_id)?.max_parallel;
            super::deps::startable(c, &grant.agent_id, max)
        });
        made = made.into_iter().map(|card| with_conn(app, |c| cards::get(c, &card.id)).unwrap_or(card)).collect();
        let _ = app.emit("agent-cards-changed", ());
        super::board::kick(app, &grant.agent_id);
        super::deps::wake();
    }
    let mut out: Vec<String> = made
        .iter()
        .map(|c| match &c.waiting {
            Some(why) => format!("{} is your card now; it waits: {why}.", c.key),
            None => format!("{} is your card now ({}).", c.key, c.state),
        })
        .collect();
    if !missing.is_empty() {
        out.push(format!("Not on the board: {}.", missing.join(", ")));
    }
    out.push("Cards start in plan mode as slots free up; `cards` shows where each one is.".to_string());
    Ok(out.join("\n"))
}

fn tell<R: Runtime>(app: &AppHandle<R>, grant: &Grant, project: &str, key: &str, text: &str) -> Result<String, String> {
    let card = with_conn(app, |c| cards::by_key(c, &grant.agent_id, project, key))?;
    if card.asking {
        return Err(format!("{} is waiting for the user's answer to its question: the user answers it, not you. Tell the user.", card.key));
    }
    if text.chars().count() > 4_000 {
        return Err("keep the message under 4000 characters".to_string());
    }
    let open = card.terminal_id.as_deref().and_then(|id| crate::terminals::terminal_by_id(app, id));
    match open {
        Some(info) => {
            // One line: a newline would send what comes before it alone.
            let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
            crate::terminals::send_line_to_terminal(app, &info.id, &line)?;
            Ok(format!("Told {}.", card.key))
        }
        None => resume(app, grant, project, key, Some(text)),
    }
}

fn pause<R: Runtime>(app: &AppHandle<R>, grant: &Grant, project: &str, key: &str) -> Result<String, String> {
    let card = with_conn(app, |c| cards::by_key(c, &grant.agent_id, project, key))?;
    if matches!(card.state.as_str(), "done" | "paused") && card.terminal_id.is_none() {
        return Ok(format!("{} is already {}.", card.key, card.state));
    }
    let said = super::board::pause_card(app, &card, "agent", "paused from the desk")?;
    // Paused by hand: it doesn't come back by itself.
    with_conn(app, |c| c.execute("UPDATE agent_cards SET dep_paused = 0 WHERE id = ?1", rusqlite::params![card.id]).map_err(|e| e.to_string()))?;
    Ok(format!("{} is paused; its conversation is kept{}.", card.key, said.iter().map(|s| format!(", {s}")).collect::<String>()))
}

fn resume<R: Runtime>(app: &AppHandle<R>, grant: &Grant, project: &str, key: &str, message: Option<&str>) -> Result<String, String> {
    let card = with_conn(app, |c| cards::by_key(c, &grant.agent_id, project, key))?;
    if card.terminal_id.as_deref().and_then(|id| crate::terminals::terminal_by_id(app, id)).is_some() {
        return Ok(format!("{} is already open.", card.key));
    }
    if let Some(text) = message {
        if let Ok(mut pending) = PENDING.lock() {
            pending.get_or_insert_with(HashMap::new).insert(card.id.clone(), text.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    }
    let starts_now = with_conn(app, |c| {
        cards::queue_first(c, &card.id, "agent")?;
        let max = super::get(c, &grant.agent_id)?.max_parallel;
        Ok(cards::startable(c, &grant.agent_id, max)?.contains(&card.id))
    })?;
    let _ = app.emit("agent-cards-changed", ());
    super::board::kick(app, &grant.agent_id);
    let told = if message.is_some() { " with your message" } else { "" };
    if let Some(why) = with_conn(app, |c| cards::get(c, &card.id))?.waiting {
        return Ok(format!("{} is first in your queue, but it waits: {why}. It reopens{told} by itself when that allows it.", card.key));
    }
    Ok(if starts_now {
        format!("{} is reopening in its own conversation{told}.", card.key)
    } else {
        format!("No free slot: {} is first in your queue and reopens{told} when one frees up.", card.key)
    })
}

// ---------------------------------------------------------------- commands

#[tauri::command]
pub async fn open_agent_desk<R: Runtime>(app: AppHandle<R>, agent_id: String, project_id: String, cols: u16, rows: u16) -> Result<TerminalInfo, String> {
    crate::blocking::run_blocking(move || open(&app, &agent_id, &project_id, cols, rows)).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desk_hears_what_happened_since_it_last_did() {
        let conn = cards::tests::conn();
        let new = |id: &str| NewCard { task: cards::tests::task(id), branch: format!("feat/CU-{id}"), create: true, base_branch: None, notes: None, feature: None };
        let before = cards::enqueue(&conn, "a1", "p1", &new("1")).unwrap();
        cards::set_state(&conn, &before.id, "planning", "hangar", None, "opened").unwrap();
        // A new desk starts from now: the past isn't news.
        assert!(news(&conn, "a1", "p1").unwrap().is_empty());
        cards::set_state(&conn, &before.id, "review", "hangar", Some("verificar"), "merge request opened").unwrap();
        super::super::questions::record(&conn, "q1", "t1", Some(&before.id), "a1", &json!([{ "question": "api or core?", "options": [] }])).unwrap();
        let lines = news(&conn, "a1", "p1").unwrap();
        assert_eq!(lines, vec!["CU-1: planning → review (merge request opened) · tracker: verificar".to_string(), "CU-1 asks the user: api or core?".to_string()]);
        assert!(news(&conn, "a1", "p1").unwrap().is_empty(), "told once");
    }

    #[test]
    fn a_desk_edits_nothing_and_needs_no_confirmation_for_its_tools() {
        let p = permissions();
        assert_eq!(p["deny"], json!(["Edit", "Write", "NotebookEdit"]));
        assert_eq!(p["allow"].as_array().unwrap().len(), TOOLS.len());
        assert!(p["allow"][0].as_str().unwrap().starts_with("mcp__hangar__"));
        let names: Vec<String> = tool_defs().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, TOOLS);
    }

    #[test]
    fn describing_a_card_says_what_a_desk_needs() {
        let conn = cards::tests::conn();
        let card = cards::enqueue(&conn, "a1", "p1", &NewCard { task: cards::tests::task("7"), branch: "feat/CU-7".into(), create: true, base_branch: None, notes: None, feature: None }).unwrap();
        cards::set_last_message(&conn, &card.id, "Tests pass; opening the MR next.").unwrap();
        let card = cards::get(&conn, &card.id).unwrap();
        let text = describe_card(&card, Some("api or core?"));
        assert!(text.contains("CU-7") && text.contains("session closed") && text.contains("waits for the user's answer: api or core?") && text.contains("Tests pass"), "{text}");
        assert_eq!(cards::by_key(&conn, "a1", "p1", "cu-7").unwrap().id, card.id);
        assert!(cards::by_key(&conn, "a1", "p1", "CU-8").is_err());
    }
}
