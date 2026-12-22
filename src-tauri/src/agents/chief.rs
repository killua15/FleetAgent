//! The chief agent (spec 12): optional, one per user. Its session crosses the
//! agents it sees — what each has running, what waits, the backlog nobody
//! took — and it *proposes* how to split the work. Nothing moves until the
//! user approves the proposal in Hangar; then each task is queued on its
//! agent's board exactly as that agent's desk would (`cards::enqueue`, the
//! dependencies, the "in parallel" limit).
//!
//! It edits nothing (the desk's permissions), has no cards of its own, and
//! never gets a card, git, forge or desk tool: a test checks its list.

use super::cards::{self, Card, NewCard};
use super::mcp::Grant;
use super::Agent;
use crate::db::DbConnection;
use crate::terminals::{InitCommand, TargetKind, TerminalInfo, TerminalTarget};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// The chief's own tools.
pub const TOOLS: [&str; 5] = ["agents", "backlog", "propose_assignments", "propose_reassign", "status"];
/// The base tools it keeps: its memory. Everything else is taken away.
pub const KEEPS: [&str; 4] = ["remember", "forget_note", "memory_status", "propose_decision"];
/// How many backlog tasks one call lists.
const BACKLOG_MAX: usize = 150;

/// What the chief is told (spec 12).
pub const CHIEF_RULES: &str = "## You are the chief

This session crosses the user's agents: you see what each one has running and what waits, and you propose how to split the work. You don't program, and you don't act on cards: you can't edit files, push, open or merge merge requests, move tasks, or write to a card's session.

- `agents` lists the agents you see: their role, usual directories, \"in parallel\" limit, free slots, cards by state and what waits. Judge who fits a task by its role, its directories and what you remember about it.
- `backlog` lists the tasks assigned to the user that no agent has yet, with their dependencies.
- `propose_assignments` proposes, in one go, which agent takes each task, with a short reason; `propose_reassign` proposes moving a card that hasn't started to another agent. **Nothing happens until the user approves it in Hangar** — never take a «yes» in this conversation as an approval. A new proposal replaces the one the user hadn't decided yet.
- Approved tasks queue on each agent's board: they start in plan mode when their dependencies and the agent's \"in parallel\" limit allow, not before.
- `status` sums up everything: running, in review, paused, questions waiting, conflicts, merge requests with threads or ready by the policy.
- Questions the agents ask are the user's: remind the user of them, never answer them.
- When the user corrects a split («the database ones always to Dev TMS»), keep it with `remember` and use it next time.
";

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn clip(text: &str, max: usize) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > max {
        format!("{}…", one.chars().take(max).collect::<String>())
    } else {
        one
    }
}

pub fn tool_defs() -> Vec<Value> {
    let read = |title: &str| json!({ "title": title, "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false });
    let empty = json!({ "type": "object", "properties": {}, "additionalProperties": false });
    vec![
        json!({ "name": "agents", "description": "The agents you see: role, usual directories, \"in parallel\" limit, free slots, cards by state, what waits and the machine each card runs on.",
            "inputSchema": empty, "annotations": read("Agents") }),
        json!({ "name": "backlog", "description": "Tasks assigned to the user that no agent has a card for yet, per project, with the dependencies the user approved. Reads the trackers; changes nothing.",
            "inputSchema": { "type": "object", "properties": { "project": { "type": "string", "description": "A project's name; all the projects your agents touch when left out." } }, "additionalProperties": false },
            "annotations": { "title": "Backlog", "readOnlyHint": true, "destructiveHint": false, "openWorldHint": true } }),
        json!({ "name": "propose_assignments", "description": "Proposes, in one go, which agent takes each task. Nothing moves until the user approves it in Hangar; this replaces your undecided proposal.",
            "inputSchema": { "type": "object", "properties": { "assignments": { "type": "array", "items": { "type": "object", "properties": {
                "task": { "type": "string", "description": "The task key, from `backlog`." },
                "project": { "type": "string", "description": "Its project's name, when the key could be in several." },
                "agent": { "type": "string", "description": "The agent's console name or name." },
                "reason": { "type": "string", "description": "Why this agent, in a line." } }, "required": ["task", "agent", "reason"] } } },
                "required": ["assignments"], "additionalProperties": false },
            "annotations": { "title": "Propose a split", "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false } }),
        json!({ "name": "propose_reassign", "description": "Proposes moving a card that hasn't started (queued, or paused before it ever opened) to another agent. Nothing moves until the user approves it.",
            "inputSchema": { "type": "object", "properties": {
                "card": { "type": "string", "description": "The card's task key." },
                "agent": { "type": "string", "description": "The agent that should take it." },
                "reason": { "type": "string" } }, "required": ["card", "agent", "reason"], "additionalProperties": false },
            "annotations": { "title": "Propose a move", "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false } }),
        json!({ "name": "status", "description": "Everything at once: per agent, what runs, is in review or paused; questions waiting for the user; conflicts; merge requests with threads to answer or ready by the policy.",
            "inputSchema": empty, "annotations": read("Status") }),
    ]
}

// ---------------------------------------------------------------- who it sees

/// The chief, if the user made one.
pub fn chief(conn: &Connection) -> Result<Option<Agent>, String> {
    Ok(super::list(conn)?.into_iter().find(Agent::is_chief))
}

/// The workers the chief sees: all, or the ones its profile names.
pub fn visible(conn: &Connection, chief: &Agent) -> Result<Vec<Agent>, String> {
    Ok(super::list(conn)?.into_iter().filter(|a| !a.is_chief() && chief.sees.as_ref().is_none_or(|s| s.contains(&a.id))).collect())
}

/// An agent it sees, by console name or name.
fn resolve(seen: &[Agent], who: &str) -> Result<Agent, String> {
    let w = who.trim().to_lowercase();
    seen.iter()
        .find(|a| a.slug == w || a.name.to_lowercase() == w)
        .cloned()
        .ok_or_else(|| format!("you don't see an agent called «{who}»: `agents` lists the ones you see"))
}

/// The projects its agents touch: where they have cards or a desk.
fn projects(conn: &Connection, seen: &[Agent]) -> Result<Vec<(String, String)>, String> {
    let ids: Vec<String> = seen.iter().map(|a| a.id.clone()).collect();
    let mut stmt = conn
        .prepare("SELECT DISTINCT p.id, p.name, c.agent_id FROM projects p JOIN (SELECT project_id, agent_id FROM agent_cards UNION SELECT project_id, agent_id FROM agent_desks) c ON c.project_id = p.id ORDER BY p.name")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    let mut out: Vec<(String, String)> = Vec::new();
    for (id, name, agent) in rows {
        if ids.contains(&agent) && !out.iter().any(|(i, _)| i == &id) {
            out.push((id, name));
        }
    }
    Ok(out)
}

/// A project by name (or id).
fn project_named(conn: &Connection, name: &str) -> Result<(String, String), String> {
    conn.query_row("SELECT id, name FROM projects WHERE id = ?1 OR name = ?1 COLLATE NOCASE", params![name.trim()], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no project called «{name}»"))
}

// ---------------------------------------------------------------- reading

/// `agents`.
pub fn agents_text(conn: &Connection, chief: &Agent) -> Result<String, String> {
    let seen = visible(conn, chief)?;
    if seen.is_empty() {
        return Ok("You see no agents: the user makes them in Hangar › Agents, and chooses in your profile which you see.".into());
    }
    let mut out = Vec::new();
    for a in &seen {
        let cards = cards::list(conn, Some(&a.id), None)?;
        let used = cards::slots_used(conn, &a.id)?;
        let mut by_state: HashMap<&str, usize> = HashMap::new();
        for c in &cards {
            *by_state.entry(c.state.as_str()).or_default() += 1;
        }
        let counts = ["queued", "planning", "working", "review", "paused"].iter().filter_map(|s| by_state.get(s).map(|n| format!("{n} {s}"))).collect::<Vec<_>>().join(", ");
        let mut line = format!("- {} (`{}`): {}/{} slots used", a.name, a.slug, used, a.max_parallel);
        if !counts.is_empty() {
            line.push_str(&format!("; cards: {counts}"));
        }
        let role = clip(&a.role_prompt, 220);
        if !role.is_empty() {
            line.push_str(&format!("\n  role: {role}"));
        }
        if !a.dirs.is_empty() {
            line.push_str(&format!("\n  usual directories: {}", a.dirs.join(", ")));
        }
        for c in cards.iter().filter(|c| c.state != "done") {
            let mut card = format!("\n  · {} «{}» — {}", c.key, clip(&c.title, 80), c.state);
            if let Some(why) = &c.waiting {
                card.push_str(&format!(", waits: {why}"));
            }
            if c.asking {
                card.push_str(", asks the user something");
            }
            if c.machine_id.is_some() {
                card.push_str(", on another machine");
            }
            line.push_str(&card);
        }
        out.push(line);
    }
    Ok(out.join("\n"))
}

/// The tasks of one project nobody has, with their approved dependencies.
pub fn backlog_lines(conn: &Connection, project: &(String, String), tasks: &[crate::task_sources::Task]) -> Result<Vec<String>, String> {
    let carded = cards::list(conn, None, Some(&project.0))?;
    let edges = super::deps::edges(conn, &project.0)?;
    let key_of: HashMap<String, String> = tasks.iter().map(|t| (super::deps::k(&t.source_id, &t.external_id), t.key.clone())).collect();
    let mut out = Vec::new();
    for t in tasks.iter().filter(|t| !carded.iter().any(|c| c.source_id == t.source_id && c.external_id == t.external_id)) {
        let mut line = format!("{} · {} «{}»", project.1, t.key, clip(&t.title, 120));
        if let Some(status) = &t.status {
            line.push_str(&format!(" [{status}]"));
        }
        let waits: Vec<String> = edges
            .iter()
            .filter(|e| e.state == "approved" && e.source_id == t.source_id && e.task_id == t.external_id)
            .map(|e| key_of.get(&super::deps::k(&e.source_id, &e.depends_on)).cloned().unwrap_or_else(|| e.depends_on.clone()))
            .collect();
        if !waits.is_empty() {
            line.push_str(&format!(" — waits on {}", waits.join(", ")));
        }
        out.push(line);
    }
    Ok(out)
}

fn fetch<R: Runtime>(app: &AppHandle<R>, project_id: &str) -> Result<crate::task_sources::TaskFetch, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    crate::task_sources::fetch_project(&db, project_id)
}

fn backlog<R: Runtime>(app: &AppHandle<R>, chief: &Agent, project: Option<&str>) -> Result<String, String> {
    let wanted = with_conn(app, |c| match project.map(str::trim).filter(|p| !p.is_empty()) {
        Some(name) => Ok(vec![project_named(c, name)?]),
        None => projects(c, &visible(c, chief)?),
    })?;
    if wanted.is_empty() {
        return Ok("Your agents touch no project yet: name one with `project`.".into());
    }
    let mut lines = Vec::new();
    for p in &wanted {
        let fetched = fetch(app, &p.0)?;
        lines.extend(with_conn(app, |c| backlog_lines(c, p, &fetched.tasks))?);
        for e in fetched.errors {
            lines.push(format!("({}: couldn't read — {e})", p.1));
        }
    }
    if lines.is_empty() {
        return Ok("Nothing waits: every task assigned to the user has a card.".into());
    }
    let more = lines.len().saturating_sub(BACKLOG_MAX);
    lines.truncate(BACKLOG_MAX);
    if more > 0 {
        lines.push(format!("…and {more} more."));
    }
    Ok(lines.join("\n"))
}

/// `status`.
pub fn status_text(conn: &Connection, chief: &Agent) -> Result<String, String> {
    let seen = visible(conn, chief)?;
    let mut out = Vec::new();
    let (mut questions, mut conflicts, mut threads, mut ready) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for a in &seen {
        let cards = cards::list(conn, Some(&a.id), None)?;
        let keys = |state: &str| cards.iter().filter(|c| c.state == state).map(|c| c.key.clone()).collect::<Vec<_>>();
        let running: Vec<String> = cards.iter().filter(|c| matches!(c.state.as_str(), "planning" | "working")).map(|c| c.key.clone()).collect();
        let (review, paused, queued) = (keys("review"), keys("paused"), keys("queued"));
        let part = |label: &str, k: &[String]| (!k.is_empty()).then(|| format!("{label} {}", k.join(", ")));
        let parts: Vec<String> = [part("running", &running), part("in review", &review), part("paused", &paused), part("queued", &queued)].into_iter().flatten().collect();
        out.push(format!("- {}: {}", a.name, if parts.is_empty() { "nothing".to_string() } else { parts.join("; ") }));
        for c in &cards {
            if c.asking {
                questions.push(format!("{} ({})", c.key, a.name));
            }
            if c.sync_state.as_deref() == Some("conflict") {
                conflicts.push(format!("{} ({}): {}", c.key, a.name, c.sync_note.clone().unwrap_or_default()));
            }
            if c.pending_threads > 0 {
                threads.push(format!("{} ({}): {} thread(s)", c.key, a.name, c.pending_threads));
            }
        }
        let mut stmt = conn
            .prepare("SELECT c.key, m.number FROM card_mrs m JOIN agent_cards c ON c.id = m.card_id WHERE c.agent_id = ?1 AND m.state = 'opened' AND m.ready_notified = 1")
            .map_err(|e| e.to_string())?;
        let rows = stmt.query_map(params![a.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map_err(|e| e.to_string())?;
        ready.extend(rows.filter_map(Result::ok).map(|(k, n)| format!("{k} (!{n}, {})", a.name)));
    }
    if seen.is_empty() {
        out.push("You see no agents.".into());
    }
    let section = |title: &str, items: &[String]| (!items.is_empty()).then(|| format!("{title}: {}", items.join("; ")));
    out.extend(
        [
            section("Questions waiting for the user (theirs to answer)", &questions),
            section("Conflicts", &conflicts),
            section("Threads waiting for an answer", &threads),
            section("Merge requests that meet the policy (a person merges)", &ready),
        ]
        .into_iter()
        .flatten(),
    );
    Ok(out.join("\n"))
}

// ---------------------------------------------------------------- proposing

/// One proposal, as the screen shows it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    pub id: String,
    pub kind: String,
    pub project_id: String,
    pub project_name: String,
    pub task_key: String,
    pub task_title: String,
    pub card_id: Option<String>,
    pub agent_id: String,
    pub agent_name: String,
    pub reason: String,
    pub state: String,
    pub note: Option<String>,
    pub created_at: String,
}

/// The chief's proposals still to decide, oldest first.
pub fn pending(conn: &Connection) -> Result<Vec<Proposal>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT p.id, p.kind, p.project_id, COALESCE(pr.name, ''), p.task_key, p.task_title, p.card_id, p.agent_id, COALESCE(a.name, ''), p.reason, p.state, p.note, p.created_at
             FROM chief_proposals p LEFT JOIN projects pr ON pr.id = p.project_id LEFT JOIN agents a ON a.id = p.agent_id
             WHERE p.state = 'proposed' ORDER BY p.created_at, p.rowid",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(Proposal {
                id: r.get(0)?,
                kind: r.get(1)?,
                project_id: r.get(2)?,
                project_name: r.get(3)?,
                task_key: r.get(4)?,
                task_title: r.get(5)?,
                card_id: r.get(6)?,
                agent_id: r.get(7)?,
                agent_name: r.get(8)?,
                reason: r.get(9)?,
                state: r.get(10)?,
                note: r.get(11)?,
                created_at: r.get(12)?,
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// One assignment the chief asks for.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Ask {
    pub task: String,
    #[serde(default)]
    pub project: Option<String>,
    pub agent: String,
    #[serde(default)]
    pub reason: String,
}

/// Saves a split. `tasks` are the projects' tasks as just read. Every task
/// must exist and have no card, every agent must be one it sees. Says, per
/// agent, what would start now and what would wait.
pub fn propose_assignments(conn: &Connection, chief: &Agent, asks: &[Ask], tasks: &[((String, String), Vec<crate::task_sources::Task>)]) -> Result<String, String> {
    if asks.is_empty() {
        return Err("propose at least one assignment: task, agent and why".into());
    }
    let seen = visible(conn, chief)?;
    let mut rows = Vec::new();
    let mut refused = Vec::new();
    for ask in asks {
        let agent = match resolve(&seen, &ask.agent) {
            Ok(a) => a,
            Err(e) => {
                refused.push(format!("{}: {e}", ask.task));
                continue;
            }
        };
        let key = ask.task.trim();
        let wanted_project = ask.project.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(str::to_lowercase);
        let found: Vec<(&(String, String), &crate::task_sources::Task)> = tasks
            .iter()
            .filter(|(p, _)| wanted_project.as_ref().is_none_or(|w| &p.1.to_lowercase() == w || &p.0 == w))
            .flat_map(|(p, ts)| ts.iter().filter(move |t| t.key.eq_ignore_ascii_case(key) || t.external_id == key).map(move |t| (p, t)))
            .collect();
        let (project, task) = match found.as_slice() {
            [one] => *one,
            [] => {
                refused.push(format!("{key}: not in the backlog of the projects your agents touch (`backlog` lists them)"));
                continue;
            }
            _ => {
                refused.push(format!("{key}: in several projects — say which with `project`"));
                continue;
            }
        };
        let carded = cards::list(conn, None, Some(&project.0))?.into_iter().find(|c| c.source_id == task.source_id && c.external_id == task.external_id);
        if let Some(card) = carded {
            let owner = super::get(conn, &card.agent_id).map(|a| a.name).unwrap_or_default();
            refused.push(format!("{key}: already a card of {owner} — `propose_reassign` moves one that hasn't started"));
            continue;
        }
        rows.push((project.clone(), task.clone(), agent, ask.reason.trim().to_string()));
    }
    if rows.is_empty() {
        return Err(format!("nothing proposed:\n- {}", refused.join("\n- ")));
    }
    replace_pending(conn, &chief.id)?;
    let at = now();
    let mut outlook: HashMap<String, (Agent, Vec<String>)> = HashMap::new();
    for (project, task, agent, reason) in &rows {
        conn.execute(
            "INSERT INTO chief_proposals (id, chief_id, kind, project_id, source_id, external_id, task_key, task_title, task_json, agent_id, reason, created_at)
             VALUES (?1, ?2, 'assign', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![uuid::Uuid::new_v4().to_string(), chief.id, project.0, task.source_id, task.external_id, task.key, task.title, serde_json::to_string(task).map_err(|e| e.to_string())?, agent.id, reason, at],
        )
        .map_err(|e| e.to_string())?;
        let waits: Vec<String> = super::deps::edges(conn, &project.0)?.into_iter().filter(|e| e.state == "approved" && e.source_id == task.source_id && e.task_id == task.external_id).map(|e| e.depends_on).collect();
        let entry = outlook.entry(agent.id.clone()).or_insert_with(|| (agent.clone(), Vec::new()));
        entry.1.push(if waits.is_empty() { task.key.clone() } else { format!("{} (waits on a dependency)", task.key) });
    }
    let mut out = vec![format!("Proposed {} assignment(s). The user approves or rejects them in Hangar › Agents; nothing moves before.", rows.len())];
    for (agent, keys) in outlook.values() {
        let free = (agent.max_parallel - cards::slots_used(conn, &agent.id)?).max(0) as usize;
        let queued = cards::list(conn, Some(&agent.id), None)?.into_iter().filter(|c| c.state == "queued" && c.waiting.is_none()).count();
        let now_n = free.saturating_sub(queued).min(keys.len());
        out.push(format!("- {}: {} — {} would start now, the rest would queue ({} free slot(s), {} already queued)", agent.name, keys.join(", "), now_n, free, queued));
    }
    if !refused.is_empty() {
        out.push(format!("Left out:\n- {}", refused.join("\n- ")));
    }
    Ok(out.join("\n"))
}

/// A card hasn't started: queued, or paused before it ever opened.
pub fn not_started(card: &Card) -> bool {
    card.terminal_id.is_none() && card.conversation_id.is_none() && matches!(card.state.as_str(), "queued" | "paused")
}

/// `propose_reassign`.
pub fn propose_reassign(conn: &Connection, chief: &Agent, key: &str, who: &str, reason: &str) -> Result<String, String> {
    let seen = visible(conn, chief)?;
    let agent = resolve(&seen, who)?;
    let ids: Vec<String> = seen.iter().map(|a| a.id.clone()).collect();
    let found: Vec<Card> = cards::list(conn, None, None)?.into_iter().filter(|c| ids.contains(&c.agent_id) && c.state != "done" && (c.key.eq_ignore_ascii_case(key.trim()) || c.external_id == key.trim())).collect();
    let card = match found.as_slice() {
        [one] => one.clone(),
        [] => return Err(format!("no card {key} among the agents you see")),
        _ => return Err(format!("{key} is a card of several agents: it can't be told apart")),
    };
    if card.agent_id == agent.id {
        return Err(format!("{key} is already {}'s", agent.name));
    }
    if !not_started(&card) {
        return Err(format!("{key} already started ({}): moving it would lose its work — only a card that hasn't started moves", card.state));
    }
    replace_pending(conn, &chief.id)?;
    conn.execute(
        "INSERT INTO chief_proposals (id, chief_id, kind, project_id, task_key, task_title, card_id, agent_id, reason, created_at) VALUES (?1, ?2, 'reassign', ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![uuid::Uuid::new_v4().to_string(), chief.id, card.project_id, card.key, card.title, card.id, agent.id, reason.trim(), now()],
    )
    .map_err(|e| e.to_string())?;
    Ok(format!("Proposed: {key} to {}. The user approves or rejects it in Hangar › Agents.", agent.name))
}

/// A new proposal replaces the one the user hadn't decided.
fn replace_pending(conn: &Connection, chief_id: &str) -> Result<(), String> {
    conn.execute("UPDATE chief_proposals SET state = 'stale', note = 'replaced by a newer proposal', decided_at = ?2 WHERE chief_id = ?1 AND state = 'proposed'", params![chief_id, now()])
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- deciding

/// What the user's decision did.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Decided {
    pub approved: Vec<String>,
    pub rejected: Vec<String>,
    /// Couldn't be done any more, with why.
    pub stale: Vec<String>,
    /// The agents whose queue moved.
    #[serde(skip)]
    pub agents: Vec<String>,
}

fn set_state(conn: &Connection, id: &str, state: &str, note: Option<&str>) -> Result<(), String> {
    conn.execute("UPDATE chief_proposals SET state = ?2, note = ?3, decided_at = ?4 WHERE id = ?1", params![id, state, note, now()]).map(|_| ()).map_err(|e| e.to_string())
}

/// Applies the user's decision. Approved tasks queue on their agent's board
/// as its desk would queue them; a card moves only if it still hasn't
/// started. What can't be done any more goes stale, with why.
pub fn decide(conn: &Connection, approve: &[String], reject: &[String]) -> Result<Decided, String> {
    let mut out = Decided::default();
    for p in pending(conn)? {
        if reject.contains(&p.id) {
            set_state(conn, &p.id, "rejected", None)?;
            out.rejected.push(p.task_key);
            continue;
        }
        if !approve.contains(&p.id) {
            continue;
        }
        let agent = match super::get(conn, &p.agent_id) {
            Ok(a) if !a.is_chief() => a,
            _ => {
                set_state(conn, &p.id, "stale", Some("the agent is gone"))?;
                out.stale.push(format!("{}: the agent is gone", p.task_key));
                continue;
            }
        };
        let done = match p.kind.as_str() {
            "assign" => {
                let task_json: Option<String> = conn.query_row("SELECT task_json FROM chief_proposals WHERE id = ?1", params![p.id], |r| r.get(0)).map_err(|e| e.to_string())?;
                let task: crate::task_sources::Task = serde_json::from_str(task_json.as_deref().unwrap_or_default()).map_err(|e| format!("{}: {e}", p.task_key))?;
                let taken = cards::list(conn, None, Some(&p.project_id))?.into_iter().find(|c| c.source_id == task.source_id && c.external_id == task.external_id);
                match taken {
                    Some(c) => Err(format!("already a card of {}", super::get(conn, &c.agent_id).map(|a| a.name).unwrap_or_default())),
                    None => {
                        let new = NewCard { branch: task.suggested_branch.clone(), task, create: true, base_branch: None, notes: None, feature: None };
                        cards::enqueue(conn, &agent.id, &p.project_id, &new).map(|_| ())
                    }
                }
            }
            _ => {
                let card = p.card_id.as_deref().map(|id| cards::get(conn, id)).transpose()?;
                match card {
                    None => Err("the card is gone".to_string()),
                    Some(c) if !not_started(&c) => Err(format!("it started meanwhile ({})", c.state)),
                    Some(c) => {
                        out.agents.push(c.agent_id.clone());
                        conn.execute("UPDATE agent_cards SET agent_id = ?2, stacked_on = NULL, updated_at = ?3 WHERE id = ?1", params![c.id, agent.id, now()]).map(|_| ()).map_err(|e| e.to_string())
                    }
                }
            }
        };
        match done {
            Ok(()) => {
                set_state(conn, &p.id, "approved", None)?;
                out.approved.push(format!("{} → {}", p.task_key, agent.name));
                out.agents.push(agent.id.clone());
            }
            Err(why) => {
                set_state(conn, &p.id, "stale", Some(&why))?;
                out.stale.push(format!("{}: {why}", p.task_key));
            }
        }
    }
    out.agents.sort();
    out.agents.dedup();
    Ok(out)
}

/// What the chief hears on its next message: the user's decisions since it
/// last heard, and how many questions wait for the user.
pub fn news(conn: &Connection, chief_id: &str) -> Result<Vec<String>, String> {
    let seen_at: String = conn.query_row("SELECT seen_at FROM chief_sessions WHERE agent_id = ?1", params![chief_id], |r| r.get(0)).optional().map_err(|e| e.to_string())?.unwrap_or_default();
    let mut stmt = conn
        .prepare("SELECT task_key, state, COALESCE(note, ''), COALESCE((SELECT name FROM agents WHERE id = agent_id), '') FROM chief_proposals WHERE chief_id = ?1 AND state IN ('approved', 'rejected', 'stale') AND decided_at > ?2 AND COALESCE(note, '') != 'replaced by a newer proposal' ORDER BY decided_at")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String, String, String)> = stmt.query_map(params![chief_id, seen_at], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    let mut lines: Vec<String> = rows
        .into_iter()
        .map(|(key, state, note, agent)| match state.as_str() {
            "approved" => format!("the user approved {key} → {agent}"),
            "rejected" => format!("the user rejected {key} → {agent}"),
            _ => format!("{key} → {agent} couldn't be done: {note}"),
        })
        .collect();
    let asking: i64 = conn.query_row("SELECT COUNT(*) FROM agent_questions WHERE state = 'pending'", [], |r| r.get(0)).unwrap_or(0);
    if asking > 0 && !lines.is_empty() {
        lines.push(format!("{asking} question(s) from the agents wait for the user"));
    }
    conn.execute("INSERT INTO chief_sessions (agent_id, seen_at) VALUES (?1, ?2) ON CONFLICT(agent_id) DO UPDATE SET seen_at = ?2", params![chief_id, now()]).map_err(|e| e.to_string())?;
    Ok(lines)
}

pub fn notice<R: Runtime>(app: &AppHandle<R>, grant: &Grant) -> Option<String> {
    if !grant.chief {
        return None;
    }
    let lines = with_conn(app, |c| news(c, &grant.agent_id)).ok()?;
    (!lines.is_empty()).then(|| format!("Hangar — since you last heard:\n- {}", lines.join("\n- ")))
}

// ---------------------------------------------------------------- tools

/// A chief tool call. `None` when `name` isn't one.
pub fn call<R: Runtime>(app: &AppHandle<R>, grant: &Grant, name: &str, args: &Value) -> Option<Result<String, String>> {
    if !TOOLS.contains(&name) {
        return None;
    }
    let chief = match with_conn(app, |c| super::get(c, &grant.agent_id)) {
        Ok(a) if a.is_chief() => a,
        Ok(_) => return Some(Err("this agent isn't the chief any more".into())),
        Err(e) => return Some(Err(e)),
    };
    let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
    Some(match name {
        "agents" => with_conn(app, |c| agents_text(c, &chief)),
        "status" => with_conn(app, |c| status_text(c, &chief)),
        "backlog" => backlog(app, &chief, text("project").as_deref()),
        "propose_assignments" => {
            let asks: Vec<Ask> = match args.get("assignments").cloned().map(serde_json::from_value) {
                Some(Ok(a)) => a,
                _ => return Some(Err("give `assignments`: a list of {task, agent, reason}".into())),
            };
            propose_now(app, &chief, &asks)
        }
        "propose_reassign" => match (text("card"), text("agent")) {
            (Some(card), Some(agent)) => {
                let out = with_conn(app, |c| propose_reassign(c, &chief, &card, &agent, &text("reason").unwrap_or_default()));
                if out.is_ok() {
                    proposed(app, 1);
                }
                out
            }
            _ => Err("give the card's key and the agent".into()),
        },
        _ => return None,
    })
}

fn propose_now<R: Runtime>(app: &AppHandle<R>, chief: &Agent, asks: &[Ask]) -> Result<String, String> {
    let projects = with_conn(app, |c| {
        let mut wanted = projects(c, &visible(c, chief)?)?;
        for name in asks.iter().filter_map(|a| a.project.as_deref()).filter(|p| !p.trim().is_empty()) {
            let p = project_named(c, name)?;
            if !wanted.contains(&p) {
                wanted.push(p);
            }
        }
        Ok(wanted)
    })?;
    let mut tasks = Vec::new();
    for p in projects {
        let fetched = fetch(app, &p.0)?;
        tasks.push((p, fetched.tasks));
    }
    let out = with_conn(app, |c| propose_assignments(c, chief, asks, &tasks))?;
    let n = with_conn(app, |c| pending(c)).map(|p| p.len()).unwrap_or(0);
    proposed(app, n);
    Ok(out)
}

fn proposed<R: Runtime>(app: &AppHandle<R>, n: usize) {
    let _ = app.emit("chief-proposals-changed", ());
    crate::notifications::record(app, crate::notifications::kind::TASK, |_| true, &format!("The chief proposes {n} assignment(s)"), "Approve or reject them in Agents.", crate::notifications::Target::new("agents", "chief"));
}

// ---------------------------------------------------------------- session

/// The chief's own folder: empty, nothing to edit in it.
fn folder<R: Runtime>(app: &AppHandle<R>, chief_id: &str) -> Result<std::path::PathBuf, String> {
    let dir = crate::app_data::root(app)?.join("agents").join("chief").join(chief_id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not make the chief's folder: {e}"))?;
    Ok(dir)
}

/// Opens the chief's session, or returns it when it's open.
pub fn open<R: Runtime>(app: &AppHandle<R>, cols: u16, rows: u16) -> Result<TerminalInfo, String> {
    let (agent, session, config_dir) = with_conn(app, |c| {
        let agent = chief(c)?.ok_or("there's no chief: make one in Agents (type «chief»)")?;
        let session: Option<(Option<String>, Option<String>)> = c.query_row("SELECT conversation_id, terminal_id FROM chief_sessions WHERE agent_id = ?1", params![agent.id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(|e| e.to_string())?;
        let config_dir: Option<String> = match &agent.account_id {
            Some(acc) => c.query_row("SELECT config_dir_path FROM accounts WHERE id = ?1", params![acc], |r| r.get(0)).optional().map_err(|e| e.to_string())?,
            None => None,
        };
        Ok((agent, session.unwrap_or((None, None)), config_dir))
    })?;
    let account_id = agent.account_id.clone().ok_or_else(|| format!("'{}' has no account: choose one in its profile", agent.name))?;
    if let Some(info) = session.1.as_deref().and_then(|id| crate::terminals::terminal_by_id(app, id)) {
        return Ok(info);
    }
    let dir = folder(app, &agent.id)?;
    let resume = session.0.filter(|uuid| config_dir.as_deref().is_some_and(|d| crate::terminals::session_is_resumable(app, &account_id, d, uuid)));
    let target = TerminalTarget { kind: TargetKind::Directory, id: dir.to_string_lossy().to_string() };
    let chief_id = agent.id.clone();
    let launch = super::AgentLaunch { agent, read_only: false, card: None, desk: None, remote: None };
    let info = match resume {
        Some(uuid) => crate::terminals::open_agent_terminal_with(app.clone(), target, launch, InitCommand::Resume, Some(uuid), None, cols, rows)?,
        None => crate::terminals::open_agent_terminal_with(app.clone(), target, launch, InitCommand::Start, None, None, cols, rows)?,
    };
    with_conn(app, |c| {
        c.execute(
            "INSERT INTO chief_sessions (agent_id, conversation_id, terminal_id, seen_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(agent_id) DO UPDATE SET terminal_id = ?3, conversation_id = COALESCE(?2, conversation_id)",
            params![chief_id, info.session_uuid, info.id, now()],
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    })?;
    Ok(info)
}

pub fn terminal_closed<R: Runtime>(app: &AppHandle<R>, terminal_id: &str) {
    let _ = with_conn(app, |c| c.execute("UPDATE chief_sessions SET terminal_id = NULL WHERE terminal_id = ?1", params![terminal_id]).map(|_| ()).map_err(|e| e.to_string()));
}

#[tauri::command]
pub async fn open_chief<R: Runtime>(app: AppHandle<R>, cols: u16, rows: u16) -> Result<TerminalInfo, String> {
    crate::blocking::run_blocking(move || open(&app, cols, rows)).await?
}

#[tauri::command]
pub fn chief_proposals<R: Runtime>(app: AppHandle<R>) -> Result<Vec<Proposal>, String> {
    with_conn(&app, pending)
}

#[tauri::command]
pub fn decide_chief_proposals<R: Runtime>(app: AppHandle<R>, approve: Vec<String>, reject: Vec<String>) -> Result<Decided, String> {
    let decided = with_conn(&app, |c| decide(c, &approve, &reject))?;
    for agent in &decided.agents {
        super::board::kick(&app, agent);
    }
    if !decided.approved.is_empty() {
        super::deps::wake();
    }
    let _ = app.emit("chief-proposals-changed", ());
    let _ = app.emit("agent-cards-changed", ());
    Ok(decided)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let conn = cards::tests::conn();
        conn.execute_batch(crate::db::CHIEF_DDL).unwrap();
        conn
    }

    fn agent(conn: &Connection, slug: &str, kind: &str, max: i64, role: &str) -> Agent {
        let mut input = super::super::tests_input(slug);
        input.name = slug.to_string();
        input.kind = kind.to_string();
        input.max_parallel = max;
        input.role_prompt = role.to_string();
        input.account_id = None;
        super::super::save(conn, input).unwrap()
    }

    fn task(id: &str) -> crate::task_sources::Task {
        let mut t = cards::tests::task(id);
        t.suggested_branch = format!("feat/CU-{id}");
        t
    }

    fn p1() -> (String, String) {
        ("p1".to_string(), "TMS".to_string())
    }

    fn ask(task: &str, agent: &str) -> Ask {
        Ask { task: task.into(), project: None, agent: agent.into(), reason: "fits".into() }
    }

    #[test]
    fn one_chief_that_sees_whom_it_is_told_and_never_gets_a_card() {
        let conn = conn();
        let chief = agent(&conn, "boss", "chief", 3, "");
        let err = super::super::save(&conn, {
            let mut i = super::super::tests_input("boss2");
            i.kind = "chief".into();
            i.account_id = None;
            i
        })
        .unwrap_err();
        assert!(err.contains("already your chief"), "{err}");
        assert_eq!(chief.heartbeat_minutes, 0, "no cards, no heartbeat");
        let dev = agent(&conn, "dev-tms", "worker", 2, "Backend, database");
        let _docs = agent(&conn, "docs", "worker", 1, "Writes docs");
        assert_eq!(visible(&conn, &chief).unwrap().len(), 3, "all, the test's 'a1' included");
        let mut only = super::super::tests_input("boss");
        only.id = Some(chief.id.clone());
        only.kind = "chief".into();
        only.sees = Some(vec![dev.id.clone()]);
        only.account_id = None;
        let chief = super::super::save(&conn, only).unwrap();
        let seen = visible(&conn, &chief).unwrap();
        assert_eq!(seen.iter().map(|a| a.slug.as_str()).collect::<Vec<_>>(), vec!["dev-tms"]);
        let new = NewCard { task: task("1"), branch: "feat/CU-1".into(), create: true, base_branch: None, notes: None, feature: None };
        assert!(cards::enqueue(&conn, &chief.id, "p1", &new).unwrap_err().contains("chief"));
        let tasks = vec![(p1(), vec![task("1")])];
        assert!(propose_assignments(&conn, &chief, &[ask("CU-1", "docs")], &tasks).unwrap_err().contains("don't see"));
    }

    #[test]
    fn the_split_moves_nothing_until_approved_and_then_respects_slots_and_dependencies() {
        let conn = conn();
        let chief = agent(&conn, "boss", "chief", 3, "");
        let dev = agent(&conn, "dev-tms", "worker", 1, "Backend, database");
        let docs = agent(&conn, "docs", "worker", 2, "Writes docs");
        // CU-3 waits on CU-2, approved by the user (spec 6).
        conn.execute("INSERT INTO task_deps (project_id, source_id, task_id, depends_on, origin, state, mode, created_at) VALUES ('p1', 'src', '3', '2', 'user', 'approved', 'auto', 'x')", []).unwrap();
        let tasks = vec![(p1(), vec![task("1"), task("2"), task("3"), task("4")])];
        let lines = backlog_lines(&conn, &p1(), &tasks[0].1).unwrap();
        assert!(lines.iter().any(|l| l.contains("CU-3") && l.contains("waits on CU-2")), "{lines:?}");

        let said = propose_assignments(&conn, &chief, &[ask("CU-1", "dev-tms"), ask("CU-2", "dev-tms"), ask("CU-3", "Docs"), ask("CU-9", "docs")], &tasks).unwrap();
        assert!(said.contains("Proposed 3"), "{said}");
        assert!(said.contains("CU-9: not in the backlog"), "{said}");
        assert!(said.contains("1 would start now"), "dev has one slot: {said}");
        assert!(cards::list(&conn, None, None).unwrap().is_empty(), "nothing moved yet");

        let props = pending(&conn).unwrap();
        assert_eq!(props.len(), 3);
        let id_of = |key: &str| props.iter().find(|p| p.task_key == key).unwrap().id.clone();
        let decided = decide(&conn, &[id_of("CU-1"), id_of("CU-3")], &[id_of("CU-2")]).unwrap();
        assert_eq!(decided.approved.len(), 2);
        assert_eq!(decided.rejected, vec!["CU-2".to_string()]);
        let all = cards::list(&conn, None, None).unwrap();
        assert_eq!(all.iter().find(|c| c.key == "CU-1").unwrap().agent_id, dev.id);
        assert_eq!(all.iter().find(|c| c.key == "CU-3").unwrap().agent_id, docs.id);
        // Dependencies and slots decide when they start, as for the desk.
        let start = super::super::deps::startable(&conn, &docs.id, docs.max_parallel).unwrap();
        assert!(start.is_empty(), "CU-3 waits on CU-2, which no one has");
        assert!(super::super::deps::startable(&conn, &dev.id, dev.max_parallel).unwrap().len() <= 1);
        // The chief hears what the user decided, once.
        let news = news(&conn, &chief.id).unwrap();
        assert!(news.iter().any(|l| l.contains("approved CU-1")) && news.iter().any(|l| l.contains("rejected CU-2")), "{news:?}");
        assert!(super::news(&conn, &chief.id).unwrap().is_empty());
        // Approving it twice can't make a second card.
        let again = propose_assignments(&conn, &chief, &[ask("CU-1", "docs")], &tasks).unwrap_err();
        assert!(again.contains("already a card of dev-tms"), "{again}");
    }

    #[test]
    fn only_a_card_that_has_not_started_moves() {
        let conn = conn();
        let chief = agent(&conn, "boss", "chief", 3, "");
        let dev = agent(&conn, "dev-tms", "worker", 1, "");
        let docs = agent(&conn, "docs", "worker", 1, "");
        let mk = |id: &str| cards::enqueue(&conn, &dev.id, "p1", &NewCard { task: task(id), branch: format!("feat/CU-{id}"), create: true, base_branch: None, notes: None, feature: None }).unwrap();
        let queued = mk("5");
        let running = mk("6");
        conn.execute("UPDATE agent_cards SET state = 'working', terminal_id = 't', conversation_id = 'c' WHERE id = ?1", params![running.id]).unwrap();
        assert!(propose_reassign(&conn, &chief, "CU-6", "docs", "free").unwrap_err().contains("already started"));
        propose_reassign(&conn, &chief, "CU-5", "docs", "free").unwrap();
        let p = pending(&conn).unwrap();
        // It starts meanwhile: the approval can't move it.
        conn.execute("UPDATE agent_cards SET conversation_id = 'c' WHERE id = ?1", params![queued.id]).unwrap();
        let d = decide(&conn, &[p[0].id.clone()], &[]).unwrap();
        assert!(d.stale[0].contains("started meanwhile"), "{d:?}");
        conn.execute("UPDATE agent_cards SET conversation_id = NULL WHERE id = ?1", params![queued.id]).unwrap();
        propose_reassign(&conn, &chief, "CU-5", "docs", "free").unwrap();
        let p = pending(&conn).unwrap();
        decide(&conn, &[p[0].id.clone()], &[]).unwrap();
        assert_eq!(cards::get(&conn, &queued.id).unwrap().agent_id, docs.id);
    }

    #[test]
    fn status_crosses_agents_with_questions_conflicts_and_ready_merge_requests() {
        let conn = conn();
        let chief = agent(&conn, "boss", "chief", 3, "");
        let dev = agent(&conn, "dev-tms", "worker", 2, "");
        let mk = |id: &str| cards::enqueue(&conn, &dev.id, "p1", &NewCard { task: task(id), branch: format!("feat/CU-{id}"), create: true, base_branch: None, notes: None, feature: None }).unwrap();
        let a = mk("1");
        let b = mk("2");
        conn.execute("UPDATE agent_cards SET state = 'working', terminal_id = 't1', sync_state = 'conflict', sync_note = 'over dev' WHERE id = ?1", params![a.id]).unwrap();
        conn.execute("UPDATE agent_cards SET state = 'review' WHERE id = ?1", params![b.id]).unwrap();
        conn.execute("INSERT INTO agent_questions (id, terminal_id, card_id, agent_id, questions_json, state, asked_at) VALUES ('q1', 't1', ?1, ?2, '[]', 'pending', 'x')", params![a.id, dev.id]).unwrap();
        conn.execute("INSERT INTO card_mrs (card_id, number, state, ready_notified) VALUES (?1, 42, 'opened', 1)", params![b.id]).unwrap();
        let s = status_text(&conn, &chief).unwrap();
        assert!(s.contains("dev-tms: running CU-1; in review CU-2"), "{s}");
        assert!(s.contains("Questions waiting for the user (theirs to answer): CU-1"), "{s}");
        assert!(s.contains("Conflicts: CU-1"), "{s}");
        assert!(s.contains("CU-2 (!42"), "{s}");
    }

    #[test]
    fn the_chief_sees_its_tools_and_memory_and_nothing_of_cards_git_forge_or_desk() {
        let grant = Grant { agent_id: "boss".into(), agent_name: "Boss".into(), terminal_id: "t".into(), chief: true, ..Default::default() };
        let listed = super::super::mcp::listed_tools(&grant);
        let names: Vec<&str> = listed.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        let mut expected: Vec<&str> = KEEPS.iter().chain(TOOLS.iter()).copied().collect();
        let mut got = names.clone();
        expected.sort();
        got.sort();
        assert_eq!(got, expected);

        let conn = conn();
        let boss = agent(&conn, "boss", "chief", 3, "");
        let app = tauri::test::mock_app();
        app.manage(DbConnection(std::sync::Mutex::new(conn)));
        let h = app.handle().clone();
        let grant = Grant { agent_id: boss.id.clone(), agent_name: "boss".into(), terminal_id: "t".into(), cwd: std::env::temp_dir(), chief: true, ..Default::default() };
        let forbidden = ["git_push", "git_fetch", "open_merge_request", "merge_check", "mr_reply", "mr_threads", "task_status", "merge_request_merge", "give_cards", "tell_card", "pause_card", "resume_card", "board", "cards"];
        for name in forbidden {
            assert!(super::super::mcp::call_tool(&h, &grant, name, &json!({})).is_err(), "{name}");
        }
        assert!(super::super::mcp::call_tool(&h, &grant, "remember", &json!({ "text": "DB tasks go to Dev TMS" })).unwrap().starts_with("Saved"));
        // And no other terminal gets the chief's tools.
        let worker = Grant { agent_id: "a1".into(), agent_name: "Dev".into(), terminal_id: "t2".into(), cwd: std::env::temp_dir(), ..Default::default() };
        assert!(super::super::mcp::call_tool(&h, &worker, "propose_assignments", &json!({})).unwrap_err().contains("chief's"));
    }

    #[test]
    fn its_session_is_named_told_what_it_may_do_and_edits_nothing() {
        let conn = conn();
        let boss = agent(&conn, "boss", "chief", 3, "Splits the work");
        let launch = super::super::AgentLaunch { agent: boss, read_only: false, card: None, desk: None, remote: None };
        let args = launch.cli_args("x");
        assert_eq!(args[args.iter().position(|a| a == "--name").unwrap() + 1], "boss · Jefe");
        let role = launch.role_section().unwrap();
        assert!(role.contains("You are the chief") && role.contains("Nothing happens until the user approves"));
        assert!(!role.contains("git_push"), "the chief isn't told about pushing");
        assert!(launch.badge().chief);
        let denied = super::super::desk::permissions();
        assert!(denied.to_string().contains("Edit") && denied.to_string().contains("Write"));
    }
}
