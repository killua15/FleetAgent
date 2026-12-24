//! Hangar's own tools, handed to an agent block by block (spec 13).
//!
//! Hangar already reads every merge request of the user's projects, their
//! tasks, git history, the open terminals and the quotas. An agent got none of
//! it: only its card's merge request, git push and its memory. Here each
//! **block** of those features is declared once — its tools, and whether it
//! only reads or can also propose — and the agent's profile says which blocks
//! it gets (`Agent::tools`). What the profile offers and what the agent
//! receives come from the same table, so they can't drift.
//!
//! Every tool runs here, in Hangar, with Hangar's logins: no token reaches the
//! terminal. And nothing writes on its own: a `propose_*` tool stores an
//! `agent_actions` row, the user approves it in Agents › PENDIENTE DE APROBAR,
//! and only then does Hangar do it (`run`).

use super::mcp::Grant;
use super::Agent;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::db::DbConnection;

pub const READ: &str = "read";
pub const PROPOSE: &str = "propose";
/// Spec 14: what it would propose, it does — recorded, and told to the user.
pub const ACT: &str = "act";

/// One block of Hangar's features, as the profile offers it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Block {
    pub id: &'static str,
    pub label: &'static str,
    pub about: &'static str,
    /// The same, for the agent's instructions.
    pub brief: &'static str,
    /// What `propose` adds, when the block writes anything.
    pub proposes: Option<&'static str>,
    pub read: &'static [&'static str],
    pub propose: &'static [&'static str],
    /// The chief's level when its profile says nothing about this block
    /// (the chief is also this PC's Hangar in its chat topic).
    pub chief_default: Option<&'static str>,
}

/// A block the profile turned off on purpose: only stored where the chief
/// would otherwise get it by default.
pub const OFF: &str = "off";

/// The control block's writes: they run at once under «act», with no
/// hourly limit and even while paused — `resume_all` must work then.
const CONTROLS: [&str; 4] = ["pause_all", "resume_all", "run_round", "open_agent"];

pub const BLOCKS: [Block; 5] = [
    Block {
        id: "mrs_tasks",
        label: "MRs y tareas",
        about: "Las merge requests abiertas de sus proyectos (suyas, las que te piden revisar y las de otros): descripción, hilos, diff y checks. Y las tareas del gestor de sus proyectos.",
        brief: "read any open merge request of your projects (description, threads, diff, checks) and their tasks; propose comments, replies and task changes",
        proposes: Some("Proponer comentarios o respuestas en una MR, y cambios de estado o comentarios en una tarea."),
        read: &["mrs", "mr", "mr_diff", "tasks", "task_detail"],
        propose: &["propose_mr_comment", "propose_task_status", "propose_task_comment"],
        chief_default: None,
    },
    Block {
        id: "code",
        label: "Código y repos",
        about: "El historial de git de sus proyectos: ramas, commits y sus diffs, los cambios sin commitear, y los diagramas del proyecto.",
        brief: "read your projects' git history, branches, commits and their diffs, uncommitted changes and diagrams",
        proposes: None,
        read: &["git_log", "git_branches", "commit_files", "commit_diff", "worktree_changes", "diagrams"],
        propose: &[],
        chief_default: None,
    },
    Block {
        id: "coordination",
        label: "Coordinación",
        about: "Las terminales abiertas en sus proyectos y lo último que muestran, y el tablero de los agentes con sus preguntas pendientes.",
        brief: "see the terminals open in your projects and their last output, and the agents' board; write to another agent (Hangar opens its terminal if it has none) or to another terminal",
        proposes: Some("Escribir a otro agente (Hangar le abre terminal si no tiene) o a otra terminal."),
        read: &["sessions", "terminal_tail", "agents_board"],
        propose: &["message_agent", "request_work", "propose_message"],
        chief_default: None,
    },
    Block {
        id: "usage",
        label: "Uso y avisos",
        about: "Las cuotas de tus cuentas y el gasto y presupuesto de cada proyecto.",
        brief: "read the accounts' quotas and each project's budget; propose a notice for the user",
        proposes: Some("Proponer un aviso para ti (notificación y tu chat conectado)."),
        read: &["usage"],
        propose: &["propose_notify"],
        chief_default: Some(READ),
    },
    Block {
        id: "control",
        label: "Control de Hangar",
        about: "Este PC entero: sus terminales y qué hacen, la bandeja (permisos, preguntas, propuestas y repartos) y la salida de cualquier terminal. Pensado para el jefe, que te responde en el tema de este PC en Telegram. Aprobar permisos queda siempre para ti.",
        brief: "see this whole PC (its terminals and what they do, the inbox, any terminal's output) and control it: pause or resume autonomy, run a round, open an agent's terminal",
        proposes: Some("Parar o reanudar la autonomía, lanzar una ronda y abrir la terminal de un agente."),
        read: &["hangar_status", "pending", "terminal_output"],
        propose: &["pause_all", "resume_all", "run_round", "open_agent"],
        chief_default: Some(ACT),
    },
];

fn block_of(tool: &str) -> Option<&'static Block> {
    BLOCKS.iter().find(|b| b.read.contains(&tool) || b.propose.contains(&tool))
}

/// Whether `tool` is one of the toolbox's.
pub fn owns(tool: &str) -> bool {
    block_of(tool).is_some()
}

/// Only known blocks, and `propose` only where the block writes.
pub fn clean_levels(levels: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    levels
        .iter()
        .filter_map(|(id, level)| {
            let block = BLOCKS.iter().find(|b| b.id == id)?;
            match level.as_str() {
                OFF if block.chief_default.is_some() => Some((id.clone(), OFF.to_string())),
                READ => Some((id.clone(), READ.to_string())),
                PROPOSE | ACT if !block.propose.is_empty() => Some((id.clone(), level.clone())),
                PROPOSE | ACT => Some((id.clone(), READ.to_string())),
                _ => None,
            }
        })
        .collect()
}

/// A level, as the agent reads it.
fn level_words(level: &str) -> &'static str {
    match level {
        PROPOSE => "read and propose",
        ACT => "read and act: its `propose_*` tools do it at once",
        _ => "read only",
    }
}

fn level<'a>(agent: &'a Agent, block: &str) -> Option<&'a str> {
    match agent.tools.get(block).map(String::as_str) {
        Some(l) => [READ, PROPOSE, ACT].contains(&l).then_some(l),
        None if agent.is_chief() => BLOCKS.iter().find(|b| b.id == block).and_then(|b| b.chief_default),
        None => None,
    }
}

/// Whether the agent may call `tool`, and why not.
fn allowed(agent: &Agent, tool: &str) -> Result<&'static Block, String> {
    let block = block_of(tool).ok_or_else(|| format!("unknown tool '{tool}'"))?;
    match level(agent, block.id) {
        None => Err(format!(
            "`{tool}` belongs to «{}», which your profile doesn't give you. Ask the user to turn it on in Hangar › Agents › your profile › HERRAMIENTAS DE HANGAR: it works on your next call, no need to reopen anything. Don't ask the user to run commands instead.",
            block.label
        )),
        Some(READ) if block.propose.contains(&tool) => Err(format!(
            "your profile lets you read «{}» but not propose. Ask the user to set it to «leer y proponer» in Hangar › Agents › your profile: it works on your next call.",
            block.label
        )),
        Some(_) => Ok(block),
    }
}

/// The tools the agent's profile gives it.
#[cfg(test)]
pub fn tool_names(agent: &Agent) -> Vec<&'static str> {
    BLOCKS
        .iter()
        .flat_map(|b| {
            let lvl = level(agent, b.id);
            let read: &[&str] = if lvl.is_some() { b.read } else { &[] };
            let propose: &[&str] = if matches!(lvl, Some(PROPOSE | ACT)) { b.propose } else { &[] };
            read.iter().chain(propose.iter()).copied().collect::<Vec<_>>()
        })
        .collect()
}

#[cfg(test)]
pub fn tool_defs(agent: &Agent) -> Vec<Value> {
    tool_names(agent).into_iter().map(def).collect()
}

/// Every tool of the catalog. The agent's session asks for its tools once,
/// when it starts, so they are all listed and each call checks the profile
/// as it is now: turning a block on works without reopening the terminal.
pub fn all_defs() -> Vec<Value> {
    BLOCKS.iter().flat_map(|b| b.read.iter().chain(b.propose.iter())).map(|t| def(t)).collect()
}

/// What the profile gives, in one line per block: `None` when nothing.
fn levels_line(agent: &Agent) -> Option<String> {
    let on: Vec<String> = BLOCKS
        .iter()
        .filter_map(|b| level(agent, b.id).map(|l| format!("{} ({})", b.label, level_words(l))))
        .collect();
    (!on.is_empty()).then(|| on.join(", "))
}

/// The terminal's last known levels → a line when they changed since. A first
/// sighting with blocks on says so too: the session's instructions may predate
/// the profile.
pub(crate) fn levels_change(seen: &mut std::collections::HashMap<String, String>, terminal_id: &str, agent: &Agent) -> Option<String> {
    let now = serde_json::to_string(&agent.tools).unwrap_or_default();
    let before = seen.insert(terminal_id.to_string(), now.clone());
    if before.as_deref() == Some(now.as_str()) || (before.is_none() && agent.tools.is_empty()) {
        return None;
    }
    Some(match levels_line(agent) {
        Some(line) => format!("Hangar — your profile now gives you: {line}. Those tools work right away."),
        None => "Hangar — your profile no longer gives you any of Hangar's tool blocks.".to_string(),
    })
}

static SEEN_LEVELS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, String>>> = std::sync::LazyLock::new(Default::default);

fn s(desc: &str) -> Value {
    json!({ "type": "string", "description": desc })
}

fn tool(name: &str, description: &str, props: Value, required: &[&str]) -> Value {
    json!({ "name": name, "description": description, "inputSchema": { "type": "object", "properties": props, "required": required, "additionalProperties": false } })
}

const PROJECT: &str = "The project's name (or id). Omit when you work on just one.";

fn def(name: &str) -> Value {
    match name {
        "mrs" => tool("mrs", "The open merge requests of your projects, as Hangar last polled them: number, title, author, whether it's the user's, asks the user's review or is someone else's, branches, pending comments and link. Read only.", json!({ "project": s(PROJECT), "relation": { "type": "string", "enum": ["mine", "review", "other"], "description": "Only the user's own, the ones waiting for the user's review, or others'." } }), &[]),
        "mr" => tool("mr", "One merge request whole: description, state, approvals, pipeline, conflicts and its threads (id, file:line, who wrote, resolved or not). Read only.", json!({ "project": s(PROJECT), "number": { "type": "integer" } }), &["number"]),
        "mr_diff" => tool("mr_diff", "A merge request's diff, cut at 1500 lines. Give `path` for one file. Read only.", json!({ "project": s(PROJECT), "number": { "type": "integer" }, "path": s("Only this file.") }), &["number"]),
        "tasks" => tool("tasks", "The tasks assigned to the user in your projects' tracker: key, title, status, link. Read only.", json!({ "project": s(PROJECT) }), &[]),
        "task_detail" => tool("task_detail", "One task whole: title, status, link, description, dependencies and the agents' cards for it. Read only.", json!({ "task": s("Its key (CU-12) or id."), "project": s(PROJECT) }), &["task"]),
        "propose_mr_comment" => tool("propose_mr_comment", "Propose a comment on a merge request, or a reply in one of its threads. Nothing is posted until the user approves it in Hangar; then it goes out with the user's account and a mark saying an agent wrote it.", json!({ "project": s(PROJECT), "number": { "type": "integer" }, "body": s("The comment, markdown, up to 4000 characters."), "thread": s("Reply in this thread (its id, from `mr`) instead of a new comment.") }), &["number", "body"]),
        "propose_task_status" => tool("propose_task_status", "Propose moving a task to another status in the tracker. Nothing changes until the user approves it.", json!({ "task": s("Its key or id."), "status": s("The status, as the tracker names it."), "project": s(PROJECT) }), &["task", "status"]),
        "propose_task_comment" => tool("propose_task_comment", "Propose a comment on a task in the tracker. Nothing is posted until the user approves it.", json!({ "task": s("Its key or id."), "body": s("The comment, up to 4000 characters."), "project": s(PROJECT) }), &["task", "body"]),
        "git_log" => tool("git_log", "The commits of a project's repository, newest first: hash, date, author, subject. Read only.", json!({ "project": s(PROJECT), "branch": s("A branch or ref. Omit for the current one."), "path": s("Only commits touching this path."), "limit": { "type": "integer", "description": "How many, up to 200 (default 40)." } }), &[]),
        "git_branches" => tool("git_branches", "A project's branches, local and remote, most recently changed first. Read only.", json!({ "project": s(PROJECT) }), &[]),
        "commit_files" => tool("commit_files", "One commit: author, date, message and the files it changed. Read only.", json!({ "project": s(PROJECT), "sha": s("The commit.") }), &["sha"]),
        "commit_diff" => tool("commit_diff", "One commit's diff, cut at 1500 lines; give `path` for one file. Read only.", json!({ "project": s(PROJECT), "sha": s("The commit."), "path": s("Only this file.") }), &["sha"]),
        "worktree_changes" => tool("worktree_changes", "What is changed and not committed in a project's folder. Read only.", json!({ "project": s(PROJECT) }), &[]),
        "diagrams" => tool("diagrams", "The diagrams saved for a project in Hangar. Read only.", json!({ "project": s(PROJECT) }), &[]),
        "sessions" => tool("sessions", "The terminals open in your projects: id, title, folder, account, agent and whether it works, waits or is idle. Read only.", json!({ "project": s(PROJECT) }), &[]),
        "terminal_tail" => tool("terminal_tail", "The last lines a terminal of your projects shows. Read only.", json!({ "terminal": s("Its id, from `sessions`.") }), &["terminal"]),
        "agents_board" => tool("agents_board", "The agents' board: each agent's cards by state, questions waiting for the user, conflicts and merge requests. Read only.", json!({}), &[]),
        "request_work" => tool("request_work", "Ask for work of a kind you don't do (like `dev` after a review, or `prd`): Hangar finds the agent that takes it (by the user's rules and what each agent accepts) or the chief, and writes to it. Same level rules as `message_agent`.", json!({ "kind": s("The kind of work, as a tag: dev, prd, bug, review…"), "text": s("What needs doing and why, with keys and links."), "task": s("Optional: the task key it's about."), "project": s(PROJECT) }), &["kind", "text"]),
        "message_agent" => tool("message_agent", "Write to another agent of the team, by its console name (`chief` for the chief). It wakes its session; if it has no terminal, Hangar opens its desk and gives it the message. Under «read and act» it goes at once; under «read and propose» the user approves it first.", json!({ "agent": s("Its console name, like dev-tms, or chief."), "text": s("The message, up to 4000 characters: what you need and why, with keys and links."), "card": s("Optional: the task key of one of its cards (like CE-3.2) to reach that session.") }), &["agent", "text"]),
        "propose_message" => tool("propose_message", "Propose a message for another terminal (typed in as if the user wrote it). Nothing is sent until the user approves it.", json!({ "terminal": s("Its id, from `sessions`."), "text": s("The message, up to 4000 characters.") }), &["terminal", "text"]),
        "usage" => tool("usage", "Each account's quota (5-hour and weekly windows, hours left at this pace) and each project's weekly budget and spend. Read only.", json!({}), &[]),
        "propose_notify" => tool("propose_notify", "Propose a notice for the user: a Hangar notification, also sent to the user's connected chats. Sent only once the user approves it.", json!({ "title": s("Up to 120 characters."), "body": s("Up to 2000 characters.") }), &["title", "body"]),
        "hangar_status" => tool("hangar_status", "This whole PC at a glance: autonomy running or paused, the inbox (permissions, questions, proposals, assignments waiting for the user), every open terminal with its state (working, waiting, idle) and its agent or card, and the agents' board. Read only.", json!({}), &[]),
        "pending" => tool("pending", "What waits for the user, in detail: each permission (who asks to run what), question and proposal. The user approves permissions, proposals, the chief's assignments and dependencies with the ✅/❌ buttons in the chat (or in Hangar) — you can't, and never say you did. Never tell the user something can only be approved on the Mac. Read only.", json!({}), &[]),
        "terminal_output" => tool("terminal_output", "The last lines of any terminal open on this PC. Read only.", json!({ "terminal": s("Its id or its name, as `hangar_status` lists them.") }), &["terminal"]),
        "pause_all" => tool("pause_all", "«Parar todo»: no agent acts by itself, no rules assign and no events wake anyone until resumed. Terminals stay open.", json!({}), &[]),
        "resume_all" => tool("resume_all", "Undo «Parar todo»: agents act again by their profiles.", json!({}), &[]),
        "run_round" => tool("run_round", "Run a round now: triage the backlog by the rules, look for stalled cards, deliver pending events. Answers with what it did.", json!({}), &[]),
        "open_agent" => tool("open_agent", "Open an agent's terminal on this PC (its desk, or the chief's session) if it has none.", json!({ "agent": s("Its console name, name or id.") }), &["agent"]),
        _ => json!({ "name": name }),
    }
}

/// The lines its instructions get: which blocks it has, and the rule that
/// proposals wait for the user.
/// Always present: the blocks it has, and the ones it hasn't — so an agent
/// that needs one asks the user to turn it on instead of asking the user to
/// run commands its sandbox blocks on purpose.
pub fn rules(agent: &Agent) -> Option<String> {
    let mut on = Vec::new();
    let mut off = Vec::new();
    for b in BLOCKS.iter() {
        match level(agent, b.id) {
            Some(lvl) => {
                let tools: Vec<&str> = b.read.iter().chain(if lvl != READ { b.propose.iter() } else { [].iter() }).copied().collect();
                on.push(format!("- {} ({}): {}", b.label, level_words(lvl), tools.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", ")));
            }
            None => off.push(format!("- {}: {}", b.label, b.brief)),
        }
    }
    let mut text = String::from("## Hangar's tools\n\n");
    if on.is_empty() {
        text.push_str("Your profile gives you none of Hangar's tool blocks yet.\n");
    } else {
        text.push_str(&format!(
            "Your profile gives you these blocks of Hangar's features, scoped to your projects:\n{}\n\nUnder «read and propose», a `propose_*` tool does nothing by itself: the user approves or rejects it with ✅/❌ (in the chat or in Hangar), and you hear what happened in a later message — never say it is done before that. Under «read and act», the same tool does it at once and tells you the outcome.\n",
            on.join("\n")
        ));
    }
    if !off.is_empty() {
        text.push_str(&format!(
            "\nOff in your profile:\n{}\n\nTheir tools are listed but answer how to turn them on. If your task needs one (for example reading a merge request's threads), ask the user to turn that block on in Hangar › Agents › your profile › HERRAMIENTAS DE HANGAR, then call it again: it works at once, no reopening. Don't ask the user to run commands to get around your sandbox.\n",
            off.join("\n")
        ));
    }
    Some(text)
}

// ---------------------------------------------------------------- scope

/// A project the agent may look at.
#[derive(Debug, Clone, PartialEq)]
pub struct Proj {
    pub id: String,
    pub name: String,
    pub path: String,
}

fn proj(conn: &Connection, id: &str) -> Option<Proj> {
    conn.query_row("SELECT id, name, path FROM projects WHERE id = ?1", params![id], |r| Ok(Proj { id: r.get(0)?, name: r.get(1)?, path: r.get(2)? })).ok()
}

/// Its projects: the profile's; else the chief's; else its terminal's.
pub fn scope(conn: &Connection, agent: &Agent, terminal_project: Option<&str>) -> Result<Vec<Proj>, String> {
    if let Some(ids) = agent.projects.as_ref().filter(|l| !l.is_empty()) {
        return Ok(ids.iter().filter_map(|id| proj(conn, id)).collect());
    }
    if agent.is_chief() {
        return Ok(super::chief::chief_projects(conn, agent)?.into_iter().filter_map(|(id, _)| proj(conn, &id)).collect());
    }
    Ok(terminal_project.and_then(|id| proj(conn, id)).into_iter().collect())
}

/// The project a call names, among its own.
pub fn pick<'a>(scope: &'a [Proj], wanted: Option<&str>) -> Result<&'a Proj, String> {
    if scope.is_empty() {
        return Err("you have no project to look at: the user lists your projects in your profile (Agents › PROYECTOS Y REPOS)".into());
    }
    match wanted.map(str::trim).filter(|w| !w.is_empty()) {
        None if scope.len() == 1 => Ok(&scope[0]),
        None => Err(format!("say which project: {}", names(scope))),
        Some(w) => {
            let found: Vec<&Proj> = scope.iter().filter(|p| p.id == w || p.name.eq_ignore_ascii_case(w)).collect();
            match found.as_slice() {
                [one] => Ok(one),
                [] => Err(format!("«{w}» isn't one of your projects ({})", names(scope))),
                many => many.iter().find(|p| Path::new(&p.path).is_dir()).copied().ok_or_else(|| format!("several of your projects are called «{w}»: pass the id")),
            }
        }
    }
}

fn names(scope: &[Proj]) -> String {
    scope.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn ids(scope: &[Proj]) -> Vec<String> {
    scope.iter().map(|p| p.id.clone()).collect()
}

// ---------------------------------------------------------------- helpers

const DIFF_LINES: usize = 1500;
const TAIL_LINES: usize = 120;
const BODY_MAX: usize = 4000;

fn cap_lines(text: &str, max: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= max {
        return text.to_string();
    }
    format!("{}\n… cut: {} more lines (ask for one `path`)", lines[..max].join("\n"), lines.len() - max)
}

fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn text_arg(args: &Value, key: &str, max: usize) -> Result<String, String> {
    let text = arg(args, key).ok_or_else(|| format!("give `{key}`"))?;
    if text.chars().count() > max {
        return Err(format!("`{key}` is too long: at most {max} characters"));
    }
    Ok(text.to_string())
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().map_err(|e| format!("could not run git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn repo_dir(p: &Proj) -> Result<&Path, String> {
    let dir = Path::new(&p.path);
    if dir.is_dir() {
        Ok(dir)
    } else {
        Err(format!("the folder of «{}» ({}) isn't on this machine: the user fixes it in an agent's profile (PROYECTOS Y REPOS)", p.name, p.path))
    }
}

pub(crate) fn strip_ansi(text: &str) -> String {
    let re = regex::Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b[@-_]").expect("valid regex");
    re.replace_all(text, "").replace('\r', "")
}

fn sha_ok(sha: &str) -> Result<&str, String> {
    if sha.is_empty() || sha.starts_with('-') || sha.len() > 80 {
        return Err("give a commit hash or ref".into());
    }
    Ok(sha)
}

// ---------------------------------------------------------------- reading (pure, over the DB)

/// `mrs`.
pub fn mrs_text(conn: &Connection, scope: &[Proj], project: Option<&str>, relation: Option<&str>) -> Result<String, String> {
    let wanted: Vec<String> = match project {
        Some(_) => vec![pick(scope, project)?.id.clone()],
        None => ids(scope),
    };
    if wanted.is_empty() {
        return Err(pick(scope, None).err().unwrap_or_default());
    }
    let mut stmt = conn
        .prepare(
            "SELECT p.name, pr.number, COALESCE(pr.title, ''), COALESCE(pr.author_login, ''), pr.relation, COALESCE(pr.head_branch, ''), COALESCE(pr.base_branch, ''), pr.url, pr.forge,
                    (SELECT count(*) FROM pr_review_comments c WHERE c.pull_request_id = pr.id AND c.resolved_at IS NULL), COALESCE(pr.last_check_error, '')
             FROM pull_requests pr JOIN projects p ON p.id = pr.project_id
             WHERE pr.state = 'open' ORDER BY p.name, pr.relation, pr.number DESC",
        )
        .map_err(|e| e.to_string())?;
    type Row = (String, i64, String, String, String, String, String, String, String, i64, String);
    let rows: Vec<(String, Row)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?)))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|row: Row| (row.0.clone(), row))
        .collect();
    let in_scope: Vec<String> = scope.iter().filter(|p| wanted.contains(&p.id)).map(|p| p.name.clone()).collect();
    let mut out = Vec::new();
    for (_, (project, number, title, author, rel, head, base, url, forge, pending, check)) in rows.into_iter().filter(|(name, _)| in_scope.contains(name)) {
        if relation.is_some_and(|r| r != rel) {
            continue;
        }
        let sigil = if forge == "gitlab" { "!" } else { "#" };
        let who = match rel.as_str() {
            "mine" => "the user's".to_string(),
            "review" => format!("by @{author}, asks the user's review"),
            _ => format!("by @{author}"),
        };
        let mut line = format!("- {project} {sigil}{number} «{title}» — {who}; {head} → {base}");
        if pending > 0 {
            line.push_str(&format!("; {pending} comment(s) pending"));
        }
        if !check.is_empty() {
            line.push_str(&format!("; last check: {check}"));
        }
        line.push_str(&format!("\n  {url}"));
        out.push(line);
    }
    Ok(if out.is_empty() { "No open merge requests in your projects (as Hangar last polled them).".into() } else { out.join("\n") })
}

/// The stored pull request `number` of a project.
fn stored_pr(conn: &Connection, project_id: &str, number: i64) -> Result<crate::models::PullRequestInfo, String> {
    use crate::commands::pull_requests::{pr_columns_from, row_to_pull_request};
    conn.query_row(&format!("SELECT {} FROM pull_requests pr WHERE pr.project_id = ?1 AND pr.number = ?2 ORDER BY pr.created_at DESC LIMIT 1", pr_columns_from("pr")), params![project_id, number], row_to_pull_request)
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Hangar doesn't know a merge request {number} in this project (`mrs` lists them)"))
}

// ---------------------------------------------------------------- proposals

/// One proposal, as the panel shows it.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentAction {
    pub id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub block: String,
    pub tool: String,
    pub project_name: Option<String>,
    pub target: String,
    pub summary: String,
    /// The text the user may edit before approving.
    pub text: Option<String>,
    pub state: String,
    pub note: Option<String>,
    pub created_at: String,
}

/// The field of a proposal's payload the user may edit.
fn editable(tool: &str) -> Option<&'static str> {
    match tool {
        "propose_mr_comment" | "propose_task_comment" | "propose_notify" => Some("body"),
        "propose_message" | "message_agent" => Some("text"),
        "propose_task_status" => Some("status"),
        _ => None,
    }
}

pub fn propose(conn: &Connection, agent: &Agent, tool: &str, project_id: Option<&str>, target: &str, summary: &str, payload: Value) -> Result<String, String> {
    let block = allowed(agent, tool)?;
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO agent_actions (id, agent_id, block, tool, project_id, target, summary, payload_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![id, agent.id, block.id, tool, project_id, target, summary, payload.to_string(), chrono::Utc::now().to_rfc3339()],
    )
    .map_err(|e| e.to_string())?;
    Ok(id)
}

const ACTION_COLUMNS: &str = "a.id, a.agent_id, COALESCE(g.name, ''), a.block, a.tool, p.name, a.target, a.summary, a.payload_json, a.state, a.note, a.created_at";

fn row_to_action(r: &rusqlite::Row) -> rusqlite::Result<(AgentAction, Value)> {
    let tool: String = r.get(4)?;
    let payload: Value = serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or(Value::Null);
    let text = editable(&tool).and_then(|k| payload.get(k)).and_then(Value::as_str).map(str::to_string);
    Ok((
        AgentAction { id: r.get(0)?, agent_id: r.get(1)?, agent_name: r.get(2)?, block: r.get(3)?, tool, project_name: r.get(5)?, target: r.get(6)?, summary: r.get(7)?, text, state: r.get(9)?, note: r.get(10)?, created_at: r.get(11)? },
        payload,
    ))
}

/// What waits for the user, then the last decided ones.
pub fn list(conn: &Connection) -> Result<Vec<AgentAction>, String> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {ACTION_COLUMNS} FROM agent_actions a LEFT JOIN agents g ON g.id = a.agent_id LEFT JOIN projects p ON p.id = a.project_id
             WHERE a.state = 'proposed' OR a.decided_at > datetime('now', '-2 days')
             ORDER BY a.state != 'proposed', a.created_at DESC LIMIT 60"
        ))
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], row_to_action).map_err(|e| e.to_string())?.filter_map(Result::ok).map(|(a, _)| a).collect();
    Ok(rows)
}

/// One proposal still waiting, with its payload — what `run` needs.
pub fn load(conn: &Connection, id: &str) -> Result<(AgentAction, Value), String> {
    let (action, payload) = conn
        .query_row(&format!("SELECT {ACTION_COLUMNS} FROM agent_actions a LEFT JOIN agents g ON g.id = a.agent_id LEFT JOIN projects p ON p.id = a.project_id WHERE a.id = ?1"), params![id], row_to_action)
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or("that proposal no longer exists")?;
    if action.state != "proposed" {
        return Err(format!("that proposal was already decided ({})", action.state));
    }
    Ok((action, payload))
}

/// The user's edit, put in the payload before running it.
pub fn edited(action: &AgentAction, mut payload: Value, text: Option<&str>) -> Result<Value, String> {
    if let (Some(key), Some(text)) = (editable(&action.tool), text.map(str::trim)) {
        if text.is_empty() {
            return Err("the text can't be empty".into());
        }
        payload[key] = Value::String(text.to_string());
    }
    Ok(payload)
}

pub fn finish(conn: &Connection, id: &str, state: &str, note: &str) -> Result<(), String> {
    conn.execute(
        "UPDATE agent_actions SET state = ?2, note = ?3, decided_at = datetime('now'), told = 0 WHERE id = ?1 AND state = 'proposed'",
        params![id, state, note],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// What Hangar does once the user approves. Live does it for real; the tests
/// use a fake.
pub trait Effects {
    fn mr_comment(&self, pr_id: &str, thread: Option<&str>, body: &str) -> Result<String, String>;
    fn task_status(&self, source_id: &str, task_id: &str, status: &str) -> Result<(), String>;
    fn task_comment(&self, source_id: &str, task_id: &str, body: &str) -> Result<(), String>;
    fn message(&self, from: &str, terminal: &str, text: &str) -> Result<(), String>;
    fn message_agent(&self, from_agent_id: &str, to: &str, card: Option<&str>, text: &str) -> Result<String, String>;
    fn notify(&self, title: &str, body: &str);
    fn pause(&self, _paused: bool) -> Result<(), String> {
        Err("pausing isn't available here".into())
    }
    fn round(&self) -> Result<String, String> {
        Err("rounds aren't available here".into())
    }
    fn open_agent(&self, _who: &str) -> Result<String, String> {
        Err("opening terminals isn't available here".into())
    }
}

/// Does an approved proposal. Its note on success.
pub fn run(action: &AgentAction, payload: &Value, effects: &dyn Effects) -> Result<String, String> {
    let p = |k: &str| payload.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    match action.tool.as_str() {
        "propose_mr_comment" => {
            let body = format!("{}\n\n{}", super::heartbeat::mark(&action.agent_name), p("body"));
            let thread = payload.get("thread").and_then(Value::as_str);
            effects.mr_comment(&p("pr_id"), thread, &body)
        }
        "propose_task_status" => effects.task_status(&p("source_id"), &p("task_id"), &p("status")).map(|_| format!("moved to «{}»", p("status"))),
        "propose_task_comment" => {
            let body = format!("{}\n\n{}", super::heartbeat::mark(&action.agent_name), p("body"));
            effects.task_comment(&p("source_id"), &p("task_id"), &body).map(|_| "commented".into())
        }
        "propose_message" => effects.message(&action.agent_name, &p("terminal"), &p("text")).map(|_| "sent".into()),
        "message_agent" => effects.message_agent(&action.agent_id, &p("agent"), payload.get("card").and_then(Value::as_str), &p("text")),
        "propose_notify" => {
            effects.notify(&p("title"), &p("body"));
            Ok("notified".into())
        }
        "pause_all" => effects.pause(true).map(|_| "everything paused: no rules, events or «act» steps until resumed".into()),
        "resume_all" => effects.pause(false).map(|_| "resumed: agents act again by their profiles".into()),
        "run_round" => effects.round(),
        "open_agent" => effects.open_agent(&p("agent")),
        other => Err(format!("unknown proposal '{other}'")),
    }
}

/// What the user decided on its proposals since it last heard.
pub fn news(conn: &Connection, agent_id: &str) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare("SELECT id, target, summary, state, COALESCE(note, '') FROM agent_actions WHERE agent_id = ?1 AND state != 'proposed' AND told = 0 ORDER BY decided_at")
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String, String, String, String)> = stmt.query_map(params![agent_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    let mut out = Vec::new();
    for (id, target, summary, state, note) in rows {
        let verdict = match state.as_str() {
            "done" => "the user approved it and Hangar did it",
            "rejected" => "the user rejected it",
            _ => "the user approved it but it failed",
        };
        out.push(format!("{summary} ({target}): {verdict}{}", if note.is_empty() { String::new() } else { format!(" — {note}") }));
        conn.execute("UPDATE agent_actions SET told = 1 WHERE id = ?1", params![id]).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

// ---------------------------------------------------------------- the live side

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

/// The real effects, through Hangar's own logins.
pub struct Live<R: Runtime>(pub AppHandle<R>);

impl<R: Runtime> Effects for Live<R> {
    fn mr_comment(&self, pr_id: &str, thread: Option<&str>, body: &str) -> Result<String, String> {
        use crate::commands::pull_requests::{pr_columns_from, repo_ref_for_pr, row_to_pull_request};
        use crate::forges::threads::ThreadForge;
        let pr = with_conn(&self.0, |c| {
            c.query_row(&format!("SELECT {} FROM pull_requests pr WHERE pr.id = ?1", pr_columns_from("pr")), params![pr_id], row_to_pull_request).map_err(|e| e.to_string())
        })?;
        let repo = repo_ref_for_pr(&pr);
        match thread {
            None => crate::forges::merge::comment(&repo, pr.number, body).map(|_| format!("commented on {}", pr.url)),
            Some(id) => {
                let forge = crate::forges::threads::Live(repo);
                let found = forge.threads(pr.number)?.into_iter().find(|t| t.id == id).ok_or_else(|| format!("thread {id} is no longer on {}", pr.url))?;
                forge.reply(pr.number, &found, body).map(|_| format!("replied in a thread of {}", pr.url))
            }
        }
    }
    fn task_status(&self, source_id: &str, task_id: &str, status: &str) -> Result<(), String> {
        let db = self.0.try_state::<DbConnection>().ok_or("no database")?;
        let token = crate::task_sources::credential_for(&db, source_id)?;
        crate::task_sources::clickup::set_status(crate::task_sources::clickup::API_ROOT, &token, task_id, status)
    }
    fn task_comment(&self, source_id: &str, task_id: &str, body: &str) -> Result<(), String> {
        let db = self.0.try_state::<DbConnection>().ok_or("no database")?;
        let token = crate::task_sources::credential_for(&db, source_id)?;
        crate::task_sources::clickup::add_comment(crate::task_sources::clickup::API_ROOT, &token, task_id, body)
    }
    fn message(&self, from: &str, terminal: &str, text: &str) -> Result<(), String> {
        super::channel::deliver(&self.0, terminal, &super::autonomy::Party { kind: "agent".into(), id: String::new(), label: from.into() }, text).map(|_| ())
    }
    fn message_agent(&self, from_agent_id: &str, to: &str, card: Option<&str>, text: &str) -> Result<String, String> {
        let (from, target) = with_conn(&self.0, |c| Ok((super::get(c, from_agent_id)?, super::channel::find_agent(c, to)?)))?;
        super::channel::message_agent(&self.0, &super::autonomy::Party::agent(&from.id, &from.name), &target, card, text)
    }
    fn notify(&self, title: &str, body: &str) {
        crate::notifications::record(&self.0, crate::notifications::kind::AGENT, |_| true, title, body, crate::notifications::Target::new("agents", "actions"));
    }
    fn pause(&self, paused: bool) -> Result<(), String> {
        let now = with_conn(&self.0, |c| {
            super::autonomy::set_paused(c, paused)?;
            Ok(super::autonomy::load(c))
        })?;
        let _ = self.0.emit("autonomy-changed", &now);
        Ok(())
    }
    fn round(&self) -> Result<String, String> {
        let t = super::routing::round(&self.0, &chrono::Local::now().format("%H:%M").to_string())?;
        let mut out = vec![format!("round done: {} assigned by rule, {} proposed to the user, {} sent to the chief", t.assigned.len(), t.proposed.len(), t.unrouted.len())];
        out.extend(t.assigned.iter().map(|l| format!("- {l}")));
        out.extend(t.errors.iter().map(|e| format!("(error: {e})")));
        Ok(out.join("\n"))
    }
    fn open_agent(&self, who: &str) -> Result<String, String> {
        let agent = with_conn(&self.0, |c| super::channel::find_agent(c, who))?;
        if let Some(id) = super::channel::terminal_of(&self.0, &agent.id, None) {
            return Ok(format!("{} already has a terminal open ({id})", agent.name));
        }
        super::channel::open_for(&self.0, &agent).map(|id| format!("opened {}'s terminal ({id})", agent.name))
    }
}

/// `tools/call` for a toolbox tool: `None` when it isn't one.
pub fn call<R: Runtime>(app: &AppHandle<R>, grant: &Grant, name: &str, args: &Value) -> Option<Result<String, String>> {
    if !owns(name) {
        return None;
    }
    Some(call_inner(app, grant, name, args))
}

fn call_inner<R: Runtime>(app: &AppHandle<R>, grant: &Grant, name: &str, args: &Value) -> Result<String, String> {
    let (agent, scope) = with_conn(app, |c| {
        let agent = super::get(c, &grant.agent_id)?;
        let scope = scope(c, &agent, grant.project_id.as_deref())?;
        Ok((agent, scope))
    })?;
    allowed(&agent, name)?;
    let project = arg(args, "project");
    let number = || args.get("number").and_then(Value::as_i64).ok_or("give the merge request's `number`");
    match name {
        "mrs" => with_conn(app, |c| mrs_text(c, &scope, project, arg(args, "relation"))),
        "mr" => {
            let p = pick(&scope, project)?;
            let n = number()?;
            let pr = with_conn(app, |c| stored_pr(c, &p.id, n))?;
            let repo = crate::commands::pull_requests::repo_ref_for_pr(&pr);
            let mut out = vec![format!("{} «{}» — {}", pr.url, pr.title.clone().unwrap_or_default(), pr.state)];
            out.push(format!("{} → {}, by @{}", pr.head_branch.clone().unwrap_or_default(), pr.base_branch.clone().unwrap_or_default(), pr.author_login.clone().unwrap_or_default()));
            match crate::forges::merge::merge_facts(&repo, n) {
                Ok(f) => out.push(format!(
                    "approved by: {}; approvals left: {}; pipeline: {}; conflicts: {}; draft: {}; unresolved threads: {}",
                    if f.approved_by.is_empty() { "nobody".into() } else { f.approved_by.join(", ") },
                    f.approvals_left.map(|n| n.to_string()).unwrap_or_else(|| "?".into()),
                    f.pipeline.unwrap_or_else(|| "none".into()),
                    f.conflicts.map(|c| c.to_string()).unwrap_or_else(|| "?".into()),
                    f.draft,
                    f.unresolved_threads.map(|n| n.to_string()).unwrap_or_else(|| "?".into())
                )),
                Err(e) => out.push(format!("(its merge state couldn't be read: {e})")),
            }
            match crate::forges::fetch_body(&repo, n) {
                Ok(body) if !body.trim().is_empty() => out.push(format!("description:\n{}", cap_lines(body.trim(), 200))),
                Ok(_) => out.push("description: (empty)".into()),
                Err(e) => out.push(format!("(its description couldn't be read: {e})")),
            }
            match crate::forges::threads::ThreadForge::threads(&crate::forges::threads::Live(repo), n) {
                Ok(threads) if threads.is_empty() => out.push("threads: none".into()),
                Ok(threads) => {
                    out.push("threads:".into());
                    for t in threads {
                        let place = match (&t.path, t.line) {
                            (Some(p), Some(l)) => format!(" {p}:{l}"),
                            (Some(p), None) => format!(" {p}"),
                            _ => String::new(),
                        };
                        out.push(format!("[{}] {}{place}{}", t.id, t.kind, if t.resolved { " — resolved" } else { "" }));
                        for note in t.notes.iter().rev().take(4).rev() {
                            out.push(format!("  @{}: {}", note.author, note.body.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(400).collect::<String>()));
                        }
                    }
                }
                Err(e) => out.push(format!("(its threads couldn't be read: {e})")),
            }
            Ok(out.join("\n"))
        }
        "mr_diff" => {
            let p = pick(&scope, project)?;
            let n = number()?;
            let pr = with_conn(app, |c| stored_pr(c, &p.id, n))?;
            let diff = crate::forges::fetch_diff(&crate::commands::pull_requests::repo_ref_for_pr(&pr), n)?;
            let diff = match arg(args, "path") {
                Some(path) => only_file(&diff, path),
                None => diff,
            };
            Ok(if diff.trim().is_empty() { "No changes (or none in that file).".into() } else { cap_lines(&diff, DIFF_LINES) })
        }
        "tasks" => {
            let wanted: Vec<&Proj> = match project {
                Some(_) => vec![pick(&scope, project)?],
                None => scope.iter().collect(),
            };
            if wanted.is_empty() {
                return Err(pick(&scope, None).err().unwrap_or_default());
            }
            let db = app.try_state::<DbConnection>().ok_or("no database")?;
            let mut out = Vec::new();
            for p in wanted {
                let fetched = crate::task_sources::fetch_project(&db, &p.id)?;
                out.push(format!("{} ({} tasks assigned to the user):", p.name, fetched.tasks.len()));
                for t in fetched.tasks.iter().take(150) {
                    out.push(format!("- {} «{}» — {} · {}", t.key, t.title, t.status.clone().unwrap_or_default(), t.url));
                }
            }
            Ok(out.join("\n"))
        }
        "task_detail" | "propose_task_status" | "propose_task_comment" => {
            let key = arg(args, "task").ok_or("give the task's key")?;
            let (p, task) = find_task(app, &scope, project, key)?;
            match name {
                "task_detail" => with_conn(app, |c| super::chief::task_text(c, &(p.id.clone(), p.name.clone()), &task)),
                "propose_task_status" => {
                    let status = text_arg(args, "status", 120)?;
                    let payload = json!({ "source_id": task.source_id, "task_id": task.external_id, "status": status });
                    let summary = format!("move {} to «{status}»", task.key);
                    proposed(app, &agent, name, Some(&p.id), &task.key, &summary, payload)
                }
                _ => {
                    let body = text_arg(args, "body", BODY_MAX)?;
                    let payload = json!({ "source_id": task.source_id, "task_id": task.external_id, "body": body });
                    proposed(app, &agent, name, Some(&p.id), &task.key, &format!("comment on {}", task.key), payload)
                }
            }
        }
        "propose_mr_comment" => {
            let p = pick(&scope, project)?;
            let n = number()?;
            let body = text_arg(args, "body", BODY_MAX)?;
            let pr = with_conn(app, |c| stored_pr(c, &p.id, n))?;
            let thread = arg(args, "thread").map(str::to_string);
            let sigil = if pr.forge == "gitlab" { "!" } else { "#" };
            let summary = if thread.is_some() { format!("reply in a thread of {sigil}{n}") } else { format!("comment on {sigil}{n}") };
            let payload = json!({ "pr_id": pr.id, "thread": thread, "body": body });
            proposed(app, &agent, name, Some(&p.id), &format!("{} {sigil}{n}", p.name), &summary, payload)
        }
        "git_log" => {
            let p = pick(&scope, project)?;
            let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(40).clamp(1, 200).to_string();
            let mut a = vec!["log", "--date=short", "--format=%h %ad %an — %s", "-n", &limit];
            let branch = arg(args, "branch").map(sha_ok).transpose()?;
            if let Some(b) = branch {
                a.push(b);
            }
            let path = arg(args, "path");
            if let Some(path) = path {
                a.push("--");
                a.push(path);
            }
            let out = git(repo_dir(p)?, &a)?;
            Ok(if out.trim().is_empty() { "No commits.".into() } else { out })
        }
        "git_branches" => {
            let p = pick(&scope, project)?;
            let out = git(repo_dir(p)?, &["for-each-ref", "--sort=-committerdate", "--count=80", "--format=%(refname:short) · %(committerdate:short) · %(subject)", "refs/heads", "refs/remotes"])?;
            Ok(out)
        }
        "commit_files" => {
            let p = pick(&scope, project)?;
            let sha = sha_ok(arg(args, "sha").unwrap_or_default())?;
            git(repo_dir(p)?, &["show", "--stat", "--date=short", "--format=%H%n%an · %ad%n%n%B", sha])
        }
        "commit_diff" => {
            let p = pick(&scope, project)?;
            let sha = sha_ok(arg(args, "sha").unwrap_or_default())?;
            let mut a = vec!["show", "--format=%H %s", sha];
            if let Some(path) = arg(args, "path") {
                a.push("--");
                a.push(path);
            }
            Ok(cap_lines(&git(repo_dir(p)?, &a)?, DIFF_LINES))
        }
        "worktree_changes" => {
            let p = pick(&scope, project)?;
            let dir = repo_dir(p)?;
            let status = git(dir, &["status", "--short", "--branch"])?;
            let stat = git(dir, &["diff", "--stat"]).unwrap_or_default();
            Ok(format!("{}\n{}", status.trim_end(), stat.trim_end()).trim().to_string())
        }
        "diagrams" => {
            let p = pick(&scope, project)?;
            let root = crate::app_data::root(app)?;
            let found = crate::diagrams::list(&crate::diagrams::dir(&root, &p.id));
            Ok(if found.is_empty() { format!("{} has no diagrams in Hangar.", p.name) } else { found.iter().map(|d| format!("- {} ({})", d.title, d.file_name)).collect::<Vec<_>>().join("\n") })
        }
        "sessions" => {
            let wanted: Vec<&Proj> = match project {
                Some(_) => vec![pick(&scope, project)?],
                None => scope.iter().collect(),
            };
            let terminals = terminals_in(app, &wanted);
            Ok(if terminals.is_empty() {
                "No terminals open in your projects.".into()
            } else {
                terminals.iter().map(|(info, state)| format!("- [{}] {} · {} · {}{}{}", info.id, info.display_name.clone().unwrap_or_else(|| info.title.clone()), info.cwd, state, info.account_name.as_ref().map(|a| format!(" · account {a}")).unwrap_or_default(), if info.id == grant.terminal_id { " · (you)" } else { "" })).collect::<Vec<_>>().join("\n")
            })
        }
        "terminal_tail" => {
            let id = arg(args, "terminal").ok_or("give the terminal's id (from `sessions`)")?;
            let all: Vec<&Proj> = scope.iter().collect();
            if !terminals_in(app, &all).iter().any(|(t, _)| t.id == id) {
                return Err("that terminal isn't open in one of your projects (`sessions` lists them)".into());
            }
            let tail = crate::terminals::get_terminal_tail(app.clone(), id.to_string())?;
            let clean = strip_ansi(&tail);
            let lines: Vec<&str> = clean.lines().filter(|l| !l.trim().is_empty()).collect();
            Ok(lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n"))
        }
        "request_work" => {
            let kind = arg(args, "kind").ok_or("give the `kind` of work (a tag like dev)")?;
            let text = text_arg(args, "text", BODY_MAX)?;
            let project_id = match project {
                Some(_) => Some(pick(&scope, project)?.id.clone()),
                None => grant.project_id.clone(),
            };
            super::routing::request_work(app, &agent, project_id.as_deref(), kind, &text, arg(args, "task"))
        }
        "message_agent" => {
            let who = arg(args, "agent").ok_or("give the agent's console name (`agent`)")?;
            let text = text_arg(args, "text", BODY_MAX)?;
            let target = with_conn(app, |c| super::channel::find_agent(c, who))?;
            if target.id == agent.id {
                return Err("that's you".into());
            }
            message_agent_as(app, &agent, &target, arg(args, "card"), &text)
        }
        "propose_message" => {
            let id = arg(args, "terminal").ok_or("give the terminal's id (from `sessions`)")?;
            let text = text_arg(args, "text", BODY_MAX)?;
            let all: Vec<&Proj> = scope.iter().collect();
            let found = terminals_in(app, &all).into_iter().find(|(t, _)| t.id == id).ok_or("that terminal isn't open in one of your projects (`sessions` lists them)")?;
            if found.0.id == grant.terminal_id {
                return Err("that's your own terminal".into());
            }
            let name_of = found.0.display_name.clone().unwrap_or(found.0.title.clone());
            proposed(app, &agent, name, None, &name_of, &format!("send a message to «{name_of}»"), json!({ "terminal": id, "text": text }))
        }
        "agents_board" => with_conn(app, |c| super::chief::status_text(c, &agent)),
        "hangar_status" => status_text(app, &agent),
        "pending" => with_conn(app, pending_text),
        "terminal_output" => {
            let wanted = arg(args, "terminal").ok_or("give the terminal's id or name (from `hangar_status`)")?;
            let found = crate::terminals::list_terminals(app.clone())
                .unwrap_or_default()
                .into_iter()
                .find(|t| t.id == wanted || t.display_name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(wanted)) || t.title.eq_ignore_ascii_case(wanted))
                .ok_or("no terminal with that id or name on this PC (`hangar_status` lists them)")?;
            let tail = crate::terminals::get_terminal_tail(app.clone(), found.id.clone())?;
            let clean = strip_ansi(&tail);
            let lines: Vec<&str> = clean.lines().filter(|l| !l.trim().is_empty()).collect();
            Ok(lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n"))
        }
        "pause_all" => proposed(app, &agent, name, None, "Hangar", "pause every agent («Parar todo»)", json!({})),
        "resume_all" => proposed(app, &agent, name, None, "Hangar", "resume the agents", json!({})),
        "run_round" => proposed(app, &agent, name, None, "Hangar", "run a round now", json!({})),
        "open_agent" => {
            let who = arg(args, "agent").ok_or("give the agent's console name (`agent`)")?;
            let target = with_conn(app, |c| super::channel::find_agent(c, who))?;
            proposed(app, &agent, name, None, &target.name, &format!("open {}'s terminal", target.name), json!({ "agent": target.slug }))
        }
        "usage" => with_conn(app, usage_text),
        "propose_notify" => {
            let title = text_arg(args, "title", 120)?;
            let body = text_arg(args, "body", 2000)?;
            proposed(app, &agent, name, None, "you", &format!("notify you: «{title}»"), json!({ "title": title, "body": body }))
        }
        other => Err(format!("unknown tool '{other}'")),
    }
}

/// Decides a proposal: rejected, or run with the user's edit. The note says
/// what happened.
pub fn decide_with<R: Runtime>(app: &AppHandle<R>, id: &str, approve: bool, text: Option<&str>, effects: &dyn Effects) -> Result<String, String> {
    let (action, payload) = with_conn(app, |c| load(c, id))?;
    if action.state != "proposed" {
        return Err("no longer pending".into());
    }
    let note = if !approve {
        with_conn(app, |c| finish(c, id, "rejected", ""))?;
        "rechazada".to_string()
    } else {
        let payload = edited(&action, payload, text)?;
        let outcome = run(&action, &payload, effects);
        with_conn(app, |c| match &outcome {
            Ok(note) => finish(c, id, "done", note),
            Err(e) => finish(c, id, "failed", e),
        })?;
        match outcome {
            Ok(note) => format!("hecho: {note}"),
            Err(e) => format!("falló: {e}"),
        }
    };
    let _ = app.emit("agent-actions-changed", ());
    Ok(note)
}

/// ✅/❌ on a proposal's message in a chat.
pub fn decide_from_chat<R: Runtime>(app: &AppHandle<R>, id: &str, approve: bool) -> Result<String, String> {
    decide_with(app, id, approve, None, &Live(app.clone()))
}

/// Keeps one file's section of a unified diff.
pub fn only_file(diff: &str, path: &str) -> String {
    let mut out = Vec::new();
    let mut keep = false;
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            keep = line.ends_with(&format!(" b/{path}")) || line.contains(&format!(" a/{path} "));
        }
        if keep {
            out.push(line);
        }
    }
    out.join("\n")
}

fn find_task<R: Runtime>(app: &AppHandle<R>, scope: &[Proj], project: Option<&str>, key: &str) -> Result<(Proj, crate::task_sources::Task), String> {
    let wanted: Vec<&Proj> = match project {
        Some(_) => vec![pick(scope, project)?],
        None => scope.iter().collect(),
    };
    if wanted.is_empty() {
        return Err(pick(scope, None).err().unwrap_or_default());
    }
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let mut found = Vec::new();
    for p in wanted {
        let fetched = crate::task_sources::fetch_project(&db, &p.id)?;
        for t in fetched.tasks.into_iter().filter(|t| t.key.eq_ignore_ascii_case(key) || t.external_id == key) {
            if !found.iter().any(|(_, f): &(Proj, crate::task_sources::Task)| f.source_id == t.source_id && f.external_id == t.external_id) {
                found.push((p.clone(), t));
            }
        }
    }
    match found.len() {
        0 => Err(format!("no task {key} assigned to the user in your projects")),
        1 => Ok(found.remove(0)),
        _ => Err(format!("{key} is in several of your projects: say which with `project`")),
    }
}

fn terminals_in<R: Runtime>(app: &AppHandle<R>, projects: &[&Proj]) -> Vec<(crate::terminals::TerminalInfo, String)> {
    let states = terminal_states(app);
    crate::terminals::list_terminals(app.clone())
        .unwrap_or_default()
        .into_iter()
        .filter(|t| projects.iter().any(|p| !p.path.is_empty() && (t.cwd == p.path || t.cwd.starts_with(&format!("{}/", p.path.trim_end_matches('/'))) || t.source_id == p.id)))
        .map(|t| {
            let state = states.get(&t.id).cloned().unwrap_or_else(|| "?".into());
            (t, state)
        })
        .collect()
}

/// `usage`.
pub fn usage_text(conn: &Connection) -> Result<String, String> {
    let pct = |f: &Option<crate::quota::Forecast>| match f {
        Some(f) => format!("{:.0}%{}", f.pct, f.hours_left.map(|h| format!(" (~{h:.1} h left at this pace)")).unwrap_or_default()),
        None => "?".into(),
    };
    let mut out = vec!["accounts:".to_string()];
    for q in crate::quota::account_quotas(conn)? {
        out.push(format!("- {} — {}: 5-hour {}, weekly {}", q.account_name, q.status, pct(&q.session), pct(&q.weekly)));
    }
    let budgets = crate::quota::project_budgets(conn)?;
    if !budgets.is_empty() {
        out.push("projects (this week):".into());
        for b in budgets {
            out.push(format!("- {}: spent ~{:.0}%{}", b.project_name, b.spent_pct, b.weekly_pct.map(|w| format!(" of a {w:.0}% budget")).unwrap_or_default()));
        }
    }
    Ok(out.join("\n"))
}

/// The terminals' states by id, as words.
fn terminal_states<R: Runtime>(app: &AppHandle<R>) -> BTreeMap<String, String> {
    crate::terminals::list_terminal_states(app.clone())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|a| {
            let v = serde_json::to_value(&a).ok()?;
            Some((v.get("id")?.as_str()?.to_string(), v.get("state").map(|s| s.as_str().map(str::to_string).unwrap_or_else(|| s.to_string())).unwrap_or_default()))
        })
        .collect()
}

/// `hangar_status`: the whole PC.
fn status_text<R: Runtime>(app: &AppHandle<R>, agent: &Agent) -> Result<String, String> {
    let machine = app.try_state::<DbConnection>().map(|db| crate::bridge::session::machine_name(&db)).unwrap_or_default();
    let (inbox, board) = with_conn(app, |c| Ok((super::inbox::inbox(c), super::chief::status_text(c, agent)?)))?;
    let mut out = vec![format!("PC: {machine}")];
    out.push(format!("autonomy: {}", if inbox.paused { "PAUSED («Parar todo» is on)" } else { "running" }));
    out.push(format!(
        "waiting for the user: {} permission(s), {} question(s), {} proposal(s), {} assignment(s)",
        inbox.permissions.len(),
        inbox.questions,
        inbox.proposals,
        inbox.assignments
    ));
    let states = terminal_states(app);
    let terminals = crate::terminals::list_terminals(app.clone()).unwrap_or_default();
    out.push(format!("terminals ({}):", terminals.len()));
    for t in &terminals {
        let who = match &t.agent {
            Some(b) => match &b.card {
                Some(card) => format!(" · {} on {}", b.name, card.key),
                None if b.chief => format!(" · {} (chief)", b.name),
                None => format!(" · {} (desk)", b.name),
            },
            None => String::new(),
        };
        out.push(format!("- [{}] {} · {}{who} · {}", t.id, t.display_name.clone().unwrap_or_else(|| t.title.clone()), states.get(&t.id).map(String::as_str).unwrap_or("?"), t.cwd));
    }
    out.push(String::new());
    out.push(board);
    Ok(out.join("\n"))
}

/// `pending`: the inbox in detail.
pub fn pending_text(conn: &Connection) -> Result<String, String> {
    let inbox = super::inbox::inbox(conn);
    let mut out = Vec::new();
    for p in &inbox.permissions {
        out.push(format!("- permission: {} asks to use {} — {}", p.agent_name, p.tool_name, if p.preview.is_empty() { &p.description } else { &p.preview }));
    }
    let mut stmt = conn
        .prepare("SELECT COALESCE(a.name, ''), q.questions_json FROM agent_questions q LEFT JOIN agents a ON a.id = q.agent_id WHERE q.state = 'pending' ORDER BY q.asked_at")
        .map_err(|e| e.to_string())?;
    let questions: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    for (who, json) in questions {
        let asked: Value = serde_json::from_str(&json).unwrap_or(Value::Null);
        let first = asked.as_array().and_then(|a| a.first()).and_then(|q| q.get("question")).and_then(Value::as_str).unwrap_or("(a question)");
        out.push(format!("- question from {who}: {first}"));
    }
    let mut stmt = conn
        .prepare("SELECT COALESCE(g.name, ''), a.summary FROM agent_actions a LEFT JOIN agents g ON g.id = a.agent_id WHERE a.state = 'proposed' ORDER BY a.created_at")
        .map_err(|e| e.to_string())?;
    let proposals: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    for (who, summary) in proposals {
        out.push(format!("- proposal from {who}: {summary}"));
    }
    if inbox.assignments > 0 {
        out.push(format!("- {} assignment(s) proposed by the chief, in Agents › JEFE", inbox.assignments));
    }
    if out.is_empty() {
        return Ok("Nothing waits for the user.".into());
    }
    out.push("Only the user approves: permissions, proposals, the chief's assignments and dependencies all reach them with ✅/❌ in the chat (and in Hangar).".into());
    Ok(out.join("\n"))
}

fn proposed<R: Runtime>(app: &AppHandle<R>, agent: &Agent, tool: &str, project_id: Option<&str>, target: &str, summary: &str, payload: Value) -> Result<String, String> {
    let id = with_conn(app, |c| propose(c, agent, tool, project_id, target, summary, payload))?;
    let mut held = None;
    if block_of(tool).and_then(|b| level(agent, b.id)) == Some(ACT) {
        if CONTROLS.contains(&tool) {
            return acted(app, agent, &id, summary);
        }
        match with_conn(app, |c| super::autonomy::may_act(c, &agent.id)) {
            Ok(()) => return acted(app, agent, &id, summary),
            Err(why) => held = Some(why),
        }
    }
    let _ = app.emit("agent-actions-changed", ());
    // ✅/❌ in its chat topic too: only the user's answer decides it. What
    // it would write goes with it, so the user decides on the text itself.
    let text = with_conn(app, |c| load(c, &id)).ok().and_then(|(a, _)| a.text).filter(|t| !t.trim().is_empty());
    let body = match text {
        Some(t) => format!("Texto:\n{}\n\n✅ lo hace tal cual · ❌ lo descarta.", t.chars().take(1500).collect::<String>()),
        None => "✅ lo hace · ❌ lo descarta.".to_string(),
    };
    crate::notifications::record_with_reply(
        app,
        crate::notifications::kind::APPROVAL,
        |_| true,
        &format!("📝 {} propone: {summary}", agent.name),
        &body,
        crate::notifications::Target::new("agents", format!("talk:{}", agent.id)),
        Some(crate::chat::replies::ReplyRef::Approval(format!("action:{id}"))),
    );
    Ok(match held {
        Some(why) => format!("Not done by itself: {why}. It became a proposal: {summary}. You'll hear the outcome in a later message."),
        None => format!("Proposed: {summary}. It reached the user with ✅/❌ (the chat and Hangar); nothing is done until they approve it, and you'll hear the outcome in a later message."),
    })
}

/// Spec 14, level «act»: does it now, keeps the record, tells the user.
fn acted<R: Runtime>(app: &AppHandle<R>, agent: &Agent, id: &str, summary: &str) -> Result<String, String> {
    let (action, payload) = with_conn(app, |c| load(c, id))?;
    let outcome = run(&action, &payload, &Live(app.clone()));
    with_conn(app, |c| {
        match &outcome {
            Ok(note) => finish(c, id, "done", &format!("auto: {note}"))?,
            Err(e) => finish(c, id, "failed", &format!("auto: {e}"))?,
        }
        c.execute("UPDATE agent_actions SET told = 1 WHERE id = ?1", params![id]).map_err(|e| e.to_string())?;
        Ok(())
    })?;
    let _ = app.emit("agent-actions-changed", ());
    match outcome {
        // Its own reply says it: no second notice.
        Ok(note) if action.tool == "message_agent" || CONTROLS.contains(&action.tool.as_str()) => Ok(format!("Done: {note}.")),
        Ok(note) => {
            crate::notifications::record(app, crate::notifications::kind::AGENT, |_| true, &format!("{} did: {summary}", agent.name), &note, crate::notifications::Target::new("agents", format!("talk:{}", agent.id)));
            Ok(format!("Done: {summary} — {note}."))
        }
        Err(e) => Err(format!("{summary} failed: {e}")),
    }
}

/// A message from `agent` to `target`, by its Coordinación level.
pub fn message_agent_as<R: Runtime>(app: &AppHandle<R>, agent: &Agent, target: &Agent, card: Option<&str>, text: &str) -> Result<String, String> {
    allowed(agent, "message_agent")?;
    let mut payload = json!({ "agent": target.slug, "text": text });
    if let Some(card) = card {
        payload["card"] = json!(card);
    }
    let place = card.map(|c| format!(" ({c})")).unwrap_or_default();
    proposed(app, agent, "message_agent", None, &format!("{}{place}", target.name), &format!("write to {}{place}", target.name), payload)
}

/// The line its next message carries about decided proposals.
pub fn notice<R: Runtime>(app: &AppHandle<R>, grant: &Grant) -> Option<String> {
    let changed = with_conn(app, |c| super::get(c, &grant.agent_id))
        .ok()
        .and_then(|agent| SEEN_LEVELS.lock().ok().and_then(|mut seen| levels_change(&mut seen, &grant.terminal_id, &agent)));
    let lines = with_conn(app, |c| news(c, &grant.agent_id)).unwrap_or_default();
    let proposals = (!lines.is_empty()).then(|| format!("Hangar — your proposals:\n- {}", lines.join("\n- ")));
    let parts: Vec<String> = [changed, proposals].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

// ---------------------------------------------------------------- commands

#[tauri::command]
pub fn list_tool_blocks() -> Vec<Block> {
    BLOCKS.to_vec()
}

#[tauri::command]
pub fn list_agent_actions(db: tauri::State<DbConnection>) -> Result<Vec<AgentAction>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    list(&conn)
}

#[tauri::command]
pub async fn decide_agent_action<R: Runtime>(app: AppHandle<R>, id: String, approve: bool, text: Option<String>) -> Result<AgentAction, String> {
    crate::blocking::run_blocking(move || {
        decide_with(&app, &id, approve, text.as_deref(), &Live(app.clone()))?;
        // Its message in the chats says it was decided here.
        crate::chat::replies::settled(&app, &format!("action:{id}"), approve);
        let all = with_conn(&app, list)?;
        all.into_iter().find(|a| a.id == id).ok_or_else(|| "decided".to_string())
    })
    .await?
}

#[cfg(test)]
mod tests;
