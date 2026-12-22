//! Agents on another machine of the account (spec 11).
//!
//! An agent has one main machine — where it was made, where its profile,
//! memory, board and each project's policy live. A card may run on another
//! machine of the account: that machine sets up the worktree, opens the
//! terminal with one of *its* accounts and runs the git tools with *its* git
//! credential, and asks the main machine for everything that needs the main
//! machine's state. So memory and the board never split, and an old policy
//! never decides.
//!
//! Two halves: the main machine's (`remote_agent_call`: what the other
//! machine may ask and how it is checked) and the other machine's
//! (`remote_agent_start`: the worktree, the terminal, forwarding the tools
//! and hooks, and a heartbeat).

use super::cards::{self, Card};
use super::mcp::Grant;
use crate::db::DbConnection;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// The Hangar MCP tools a card on another machine asks of the main machine:
/// they need its database, its tracker token or its forge view. `git_fetch`
/// and `git_push` aren't here: they run on the machine with the worktree.
pub const FORWARDED: [&str; 10] = ["task_status", "open_merge_request", "merge_check", "merge_request_merge", "mr_threads", "mr_reply", "remember", "forget_note", "propose_decision", "memory_status"];

/// What the other machine's own plumbing asks: its hooks, its heartbeat and
/// how the start went.
pub const PLUMBING: [&str; 10] = ["ping", "started", "failed", "closed", "pushed", "turn_end", "memory_notice", "ask", "ask_poll", "asked"];

/// The prefix of the documentation tools Hangar proxies (spec 3), which the
/// main machine serves with its own tokens.
pub const DOCS_PREFIX: &str = "docs_";

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// The card's own terminal id on the main machine: the questions it asks and
/// the documents it loaded are kept under it.
pub fn terminal_key(card_id: &str) -> String {
    format!("remote:{card_id}")
}

/// Whether `peer` may ask `tool` for `card`: the card runs on that machine,
/// and the tool is one the main machine decides.
pub fn authorize(card: &Card, peer: &str, tool: &str) -> Result<(), String> {
    if card.machine_id.as_deref() != Some(peer) {
        return Err(format!("{} doesn't run on that machine", card.key));
    }
    if !(FORWARDED.contains(&tool) || PLUMBING.contains(&tool) || tool.starts_with(DOCS_PREFIX)) {
        return Err(format!("`{tool}` isn't something the main machine does for another machine"));
    }
    Ok(())
}

/// The grant the main machine acts with for a card on another machine: the
/// card's own, in the project's folder here.
fn grant_for<R: Runtime>(app: &AppHandle<R>, card: &Card, peer: &str) -> Result<Grant, String> {
    let (agent_name, path) = with_conn(app, |c| {
        let agent = super::get(c, &card.agent_id)?;
        let path: String = c.query_row("SELECT path FROM projects WHERE id = ?1", params![card.project_id], |r| r.get(0)).map_err(|_| "the project has no folder on the main machine".to_string())?;
        Ok((agent.name, path))
    })?;
    Ok(Grant {
        agent_id: card.agent_id.clone(),
        agent_name,
        terminal_id: terminal_key(&card.id),
        cwd: PathBuf::from(path),
        project_id: Some(card.project_id.clone()),
        card_id: Some(card.id.clone()),
        desk: None,
        chief: false,
        for_machine: Some(peer.to_string()),
        main: None,
    })
}

/// That machine is alive for this card.
pub fn seen(conn: &Connection, card_id: &str) -> Result<(), String> {
    conn.execute("UPDATE agent_cards SET remote_seen_at = ?2 WHERE id = ?1", params![card_id, now()]).map(|_| ()).map_err(|e| e.to_string())
}

/// One request from the machine a card runs on. Checked, then done with the
/// same functions as for a card on this machine.
pub fn handle<R: Runtime>(app: &AppHandle<R>, peer: &str, card_id: &str, tool: &str, args: &Value) -> Result<Value, String> {
    let card = with_conn(app, |c| cards::get(c, card_id))?;
    authorize(&card, peer, tool)?;
    with_conn(app, |c| seen(c, card_id))?;
    let grant = grant_for(app, &card, peer)?;
    let text = |s: String| Ok(json!({ "text": s }));
    match tool {
        // Alive. The answer says whether it should go on: a card paused or
        // removed here stops there too.
        "ping" => Ok(json!({ "state": card.state, "run": matches!(card.state.as_str(), "planning" | "working" | "review") })),
        "started" => {
            let terminal = args.get("terminalId").and_then(Value::as_str).ok_or("which terminal?")?;
            let conversation = args.get("conversationId").and_then(Value::as_str);
            with_conn(app, |c| {
                if card.fixing && card.state == "queued" {
                    cards::set_state(c, &card.id, "review", "hangar", None, "reopened on another machine")?;
                } else if matches!(card.state.as_str(), "queued" | "done" | "paused") {
                    cards::set_state(c, &card.id, "planning", "hangar", None, "opened on another machine")?;
                }
                c.execute("UPDATE agent_cards SET waiting = NULL, remote_paused = 0 WHERE id = ?1", params![card.id]).map_err(|e| e.to_string())?;
                cards::attach(c, &card.id, None, Some(terminal), conversation)
            })?;
            let _ = app.emit("agent-cards-changed", ());
            Ok(json!({ "ok": true }))
        }
        "failed" => {
            let why = args.get("error").and_then(Value::as_str).unwrap_or("it couldn't start there");
            with_conn(app, |c| {
                cards::set_state(c, &card.id, "paused", "hangar", None, why)?;
                c.execute("UPDATE agent_cards SET terminal_id = NULL, waiting = ?2 WHERE id = ?1", params![card.id, why]).map_err(|e| e.to_string())
            })?;
            crate::notifications::record(app, crate::notifications::kind::TASK, |_| true, &format!("{} couldn't start on the other machine", card.key), why, crate::notifications::Target::new("agent", card.agent_id.clone()));
            let _ = app.emit("agent-cards-changed", ());
            Ok(json!({ "ok": true }))
        }
        // Its terminal there closed: it frees its slot, like a local one.
        "closed" => {
            with_conn(app, |c| c.execute("UPDATE agent_cards SET terminal_id = NULL, updated_at = ?2 WHERE id = ?1", params![card.id, now()]).map(|_| ()).map_err(|e| e.to_string()))?;
            let _ = app.emit("agent-cards-changed", ());
            super::board::kick(app, &card.agent_id);
            Ok(json!({ "ok": true }))
        }
        // `git_push` ran there: the push is recorded here (so the merge
        // request may open) and the stacked parts follow (spec 8).
        "pushed" => {
            let branch = args.get("branch").and_then(Value::as_str).ok_or("which branch?")?;
            let origin = super::git_tools::origin_url(&grant.cwd)?;
            let key = super::git_tools::repo_key(&origin);
            let _ = super::git_tools::fetch(&grant.cwd, Some(branch), &crate::git_identity::git_env_for_project(app, &card.project_id));
            let above = with_conn(app, |c| {
                super::mcp::record_push(c, &key, branch, &card.agent_id)?;
                if card.branch != branch {
                    return Ok(0);
                }
                super::cascade::after_push_at(c, &card, &grant.cwd, &format!("refs/remotes/origin/{branch}"))?;
                Ok(cards::stacked_above(c, &card.id)?.len())
            })?;
            if above > 0 {
                super::cascade::spawn(app, &card.id, super::cascade::Event::Moved);
            }
            let _ = app.emit("agent-cards-changed", ());
            Ok(json!({ "ok": true }))
        }
        "turn_end" => {
            super::mcp::turn_ended(app, &grant, args);
            Ok(json!({ "ok": true }))
        }
        "memory_notice" => {
            let server = app.try_state::<super::mcp::HangarMcp>().ok_or("the agents server isn't running on the main machine")?;
            text(super::mcp::memory_notice(app, &server, &grant))
        }
        "ask" => Ok(json!({ "id": super::questions::ask_start(app, &grant, args) })),
        "ask_poll" => {
            let id = args.get("id").and_then(Value::as_str).ok_or("which question?")?;
            let q = with_conn(app, |c| super::questions::get(c, id))?;
            if q.card_id.as_deref() != Some(card.id.as_str()) {
                return Err("that question isn't this card's".to_string());
            }
            super::questions::ask_poll(app, id)
        }
        "asked" => {
            super::questions::asked(app, &grant, args);
            Ok(json!({ "ok": true }))
        }
        docs if docs.starts_with(DOCS_PREFIX) => {
            let call = args.get("arguments").cloned().unwrap_or(Value::Null);
            super::mcp::call_docs_tool(app, &grant, docs, &call).map(|result| json!({ "result": result }))
        }
        forwarded => super::mcp::call_tool(app, &grant, forwarded, args.get("arguments").unwrap_or(&Value::Null)).and_then(text),
    }
}

// ---------------------------------------------------------------- main: starting, stopping, watching

/// How long a card on another machine can stay silent before its chip says
/// so, and before it's paused.
pub const QUIET_CHIP: Duration = Duration::from_secs(2 * 60);
pub const QUIET_PAUSE: Duration = OFFLINE_LIMIT;

/// The terminal id a card holds between asking the other machine to start it
/// and hearing that it did: it takes its slot meanwhile.
fn starting_marker(card_id: &str) -> String {
    format!("starting:{card_id}")
}

/// Whether a card's session is open: here, its terminal; on another machine,
/// the terminal that machine reported (or the start under way).
pub fn is_open<R: Runtime>(app: &AppHandle<R>, card: &Card) -> bool {
    match &card.machine_id {
        Some(_) => card.terminal_id.is_some(),
        None => card.terminal_id.as_deref().and_then(|id| crate::terminals::terminal_by_id(app, id)).is_some(),
    }
}

/// Types a line into a card's open session, wherever it runs.
pub fn tell<R: Runtime>(app: &AppHandle<R>, card: &Card, line: &str) -> Result<(), String> {
    let Some(terminal) = card.terminal_id.as_deref() else { return Err(format!("{} has no open session", card.key)) };
    match &card.machine_id {
        Some(machine) => {
            if terminal.starts_with("starting:") {
                return Err(format!("{} is still starting on the other machine", card.key));
            }
            crate::bridge::outbound::call(app, machine, "write_terminal", json!({ "id": terminal, "data": format!("{line}\n") }), crate::bridge::outbound::DEFAULT_TIMEOUT).map(|_| ())
        }
        None => crate::terminals::send_line_to_terminal(app, terminal, line),
    }
}

/// Asks the other machine to close a card's terminal (its conversation stays
/// there). In the background: the caller may be on the main thread. A missed
/// stop is caught by the card's next ping, which hears it must stop.
pub fn stop<R: Runtime>(app: &AppHandle<R>, card: &Card) {
    let Some(machine) = card.machine_id.clone() else { return };
    let (app, card_id) = (app.clone(), card.id.clone());
    std::thread::spawn(move || {
        if let Err(e) = crate::bridge::outbound::call(&app, &machine, "remote_agent_stop", json!({ "cardId": card_id }), crate::bridge::outbound::DEFAULT_TIMEOUT) {
            log::warn!("remote card {card_id}: couldn't ask the other machine to stop it — {e}");
        }
    });
}

/// The account `agent_id` uses on `machine`, chosen in its profile.
pub fn machine_account(conn: &Connection, agent_id: &str, machine: &str) -> Option<String> {
    conn.query_row("SELECT account_id FROM agent_machine_accounts WHERE agent_id = ?1 AND machine_id = ?2", params![agent_id, machine], |r| r.get(0)).ok()
}

/// What the other machine needs to start `card`. Its memory is composed here
/// and recorded under the card's remote terminal key; no token of the
/// tracker, the forge or the docs goes in it.
pub fn payload<R: Runtime>(app: &AppHandle<R>, card: &Card, machine: &str) -> Result<StartPayload, String> {
    let machine_name = crate::bridge::peers::name_of(machine).unwrap_or_else(|| "the other machine".into());
    let (mut agent, path, below, inputs, owned_all) = with_conn(app, |c| {
        let agent = super::get(c, &card.agent_id)?;
        let path: String = c.query_row("SELECT path FROM projects WHERE id = ?1", params![card.project_id], |r| r.get(0)).map_err(|_| "the project has no folder".to_string())?;
        let below = card.stacked_on.as_deref().and_then(|id| cards::get(c, id).ok());
        let mut inputs = super::recall::inputs(c, &card.agent_id, Some(&card.project_id), Some(PathBuf::from(&path)));
        inputs.card = Some(super::recall::CardMemory { key: card.key.clone(), title: card.title.clone(), url: card.url.clone(), feature: card.feature.clone() });
        let owned: Vec<(String, String)> = {
            let mut stmt = c.prepare("SELECT repo_key, branch FROM agent_branches").map_err(|e| e.to_string())?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?;
            rows.filter_map(Result::ok).collect()
        };
        Ok((agent, path, below, inputs, owned))
    })?;
    agent.account_id = Some(with_conn(app, |c| Ok(machine_account(c, &card.agent_id, machine)))?.ok_or_else(|| format!("choose the account '{}' uses on {machine_name} in its profile", agent.name))?);
    let path = PathBuf::from(path);
    let origin = super::git_tools::origin_url(&path)?;
    let repo_key = super::git_tools::repo_key(&origin);
    let repo = crate::forges::parse_repo_from_url(&origin);
    let mut protected: Vec<String> = super::git_tools::ALWAYS_PROTECTED.iter().map(|s| s.to_string()).collect();
    protected.extend(repo.as_ref().and_then(crate::forges::protected_branches).unwrap_or_default());
    protected.extend(with_conn(app, |c| Ok(super::policy::extra_protected(c, &card.project_id)))?);
    let default_branch = repo.as_ref().and_then(|r| crate::forges::default_branch(r, &path)).or_else(|| Some(crate::commands::pull_requests::detect_default_branch(&path)));
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let recall = super::recall::compose(&inputs, &super::recall::OutlineReader, Some(&*db as &dyn super::recall::Store));
    with_conn(app, |c| {
        super::recall::record_loads(c, &terminal_key(&card.id), &recall.loads);
        Ok(())
    })?;
    let docs = super::mcp::docs_defs(app, &grant_for(app, card, machine)?);
    let stacked_note = below.as_ref().map(|b| {
        format!("You are stacked on {} (branch {}, not merged yet): your branch starts from its tip. Open your merge request against {} — open_merge_request does that by default — so the reviewers see only your part.", b.key, b.branch, b.branch)
    });
    let message = match (super::desk::take_pending(&card.id), stacked_note.filter(|_| card.conversation_id.is_none())) {
        (Some(m), Some(n)) => Some(format!("{m} — {n}")),
        (m, n) => m.or(n),
    };
    Ok(StartPayload {
        card_id: card.id.clone(),
        card_key: card.key.clone(),
        agent,
        repo_key: repo_key.clone(),
        branch: card.branch.clone(),
        create_branch: card.create_branch,
        base: below.as_ref().map(|b| b.branch.clone()).or_else(|| card.base_branch.clone()),
        stacked: below.is_some(),
        task: card.task(),
        notes: card.notes.clone(),
        memory: recall.text,
        protected,
        default_branch,
        owned: owned_all.into_iter().filter(|(k, _)| k == &repo_key).map(|(_, b)| b).collect(),
        docs,
        resume: card.conversation_id.clone(),
        message,
    })
}

/// Starts a card on the machine it was given (spec 11). It holds its slot
/// from now on; the other machine says `started` (or `failed`) when done.
pub async fn start_remote<R: Runtime>(app: AppHandle<R>, card_id: String) -> Result<(), String> {
    let card = with_conn(&app, |c| cards::get(c, &card_id))?;
    let machine = card.machine_id.clone().ok_or("the card runs on this machine")?;
    // The slot is taken before asking: `started` may come back before the
    // call itself does, and must not be overwritten by the marker.
    with_conn(&app, |c| {
        c.execute("UPDATE agent_cards SET terminal_id = ?2, remote_seen_at = ?3, waiting = NULL WHERE id = ?1", params![card.id, starting_marker(&card.id), now()]).map(|_| ()).map_err(|e| e.to_string())
    })?;
    let _ = app.emit("agent-cards-changed", ());
    let (app2, card2) = (app.clone(), card.clone());
    let asked = tauri::async_runtime::spawn_blocking(move || {
        let payload = payload(&app2, &card2, &machine)?;
        crate::bridge::outbound::call(&app2, &machine, "remote_agent_start", json!({ "payload": payload }), crate::bridge::outbound::DEFAULT_TIMEOUT)
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);
    if let Err(e) = asked {
        let marker = starting_marker(&card.id);
        let _ = with_conn(&app, |c| c.execute("UPDATE agent_cards SET terminal_id = NULL WHERE id = ?1 AND terminal_id = ?2", params![card.id, marker]).map(|_| ()).map_err(|e| e.to_string()));
        return Err(e);
    }
    Ok(())
}

/// What the watcher decides for one card on another machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Quiet {
    Fine,
    /// Quiet past `QUIET_PAUSE`: paused, to resume when its machine is back.
    Pause,
    /// Paused for being quiet, and its machine is back: resume it.
    Resume,
}

/// The watcher's rule, pure: `seen` is how long ago the machine last spoke
/// for the card, `connected` whether it greets this machine now.
pub fn quiet(card: &Card, seen: Option<Duration>, connected: bool) -> Quiet {
    if card.machine_id.is_none() {
        return Quiet::Fine;
    }
    if card.remote_paused && card.state == "paused" {
        return if connected { Quiet::Resume } else { Quiet::Fine };
    }
    let running = card.terminal_id.is_some() && matches!(card.state.as_str(), "planning" | "working" | "review");
    if running && seen.map_or(true, |s| s >= QUIET_PAUSE) {
        return Quiet::Pause;
    }
    Quiet::Fine
}

/// One pass of the watcher over the cards on other machines (called with
/// the heartbeat's tick).
pub fn watch<R: Runtime>(app: &AppHandle<R>) {
    let cards = with_conn(app, |c| {
        let all = cards::list(c, None, None)?;
        Ok(all.into_iter().filter(|card| card.machine_id.is_some()).collect::<Vec<_>>())
    })
    .unwrap_or_default();
    for card in cards {
        let seen = card.remote_seen_at.as_deref().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map(|t| chrono::Utc::now().signed_duration_since(t.with_timezone(&chrono::Utc)).to_std().unwrap_or_default());
        let machine = card.machine_id.clone().unwrap_or_default();
        match quiet(&card, seen, crate::bridge::peers::is_connected(&machine)) {
            Quiet::Fine => {}
            Quiet::Pause => {
                let name = crate::bridge::peers::name_of(&machine).unwrap_or_else(|| "its machine".into());
                let note = format!("{name} went quiet for 10 minutes");
                let _ = with_conn(app, |c| {
                    cards::set_state(c, &card.id, "paused", "hangar", None, &note)?;
                    c.execute("UPDATE agent_cards SET terminal_id = NULL, remote_paused = 1 WHERE id = ?1", params![card.id]).map(|_| ()).map_err(|e| e.to_string())
                });
                crate::notifications::record(app, crate::notifications::kind::TASK, |_| true, &format!("{} paused: {name} went quiet", card.key), "Its conversation is kept there. It resumes by itself when the machine is back.", crate::notifications::Target::new("agent", card.agent_id.clone()));
                let _ = app.emit("agent-cards-changed", ());
                super::board::kick(app, &card.agent_id);
            }
            Quiet::Resume => {
                let _ = with_conn(app, |c| c.execute("UPDATE agent_cards SET remote_paused = 0 WHERE id = ?1", params![card.id]).map(|_| ()).map_err(|e| e.to_string()));
                if let Err(e) = super::board::resume_by_hand(app, &card, "hangar", "") {
                    log::warn!("remote card {}: couldn't resume — {e}", card.key);
                }
            }
        }
    }
}

// ---------------------------------------------------------------- main: where an agent works

/// Where an agent works by default, and the account it uses on each of the
/// account's other machines (chosen once, remembered).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentMachines {
    pub default_machine_id: Option<String>,
    pub accounts: Vec<MachineAccount>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MachineAccount {
    pub machine_id: String,
    pub account_id: String,
}

pub fn machines_of(conn: &Connection, agent_id: &str) -> Result<AgentMachines, String> {
    let default_machine_id = conn.query_row("SELECT default_machine_id FROM agents WHERE id = ?1", params![agent_id], |r| r.get(0)).map_err(|e| e.to_string())?;
    let mut stmt = conn.prepare("SELECT machine_id, account_id FROM agent_machine_accounts WHERE agent_id = ?1 ORDER BY machine_id").map_err(|e| e.to_string())?;
    let accounts = stmt.query_map(params![agent_id], |r| Ok(MachineAccount { machine_id: r.get(0)?, account_id: r.get(1)? })).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    Ok(AgentMachines { default_machine_id, accounts })
}

/// Saves where it works. A default machine needs an account chosen there.
pub fn save_machines(conn: &Connection, agent_id: &str, machines: &AgentMachines) -> Result<(), String> {
    let default = machines.default_machine_id.as_deref().map(str::trim).filter(|m| !m.is_empty());
    if let Some(m) = default {
        if !machines.accounts.iter().any(|a| a.machine_id == m && !a.account_id.trim().is_empty()) {
            return Err("choose the account it uses on that machine first".into());
        }
    }
    conn.execute("UPDATE agents SET default_machine_id = ?2 WHERE id = ?1", params![agent_id, default]).map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM agent_machine_accounts WHERE agent_id = ?1", params![agent_id]).map_err(|e| e.to_string())?;
    for a in machines.accounts.iter().filter(|a| !a.account_id.trim().is_empty()) {
        conn.execute("INSERT INTO agent_machine_accounts (agent_id, machine_id, account_id) VALUES (?1, ?2, ?3)", params![agent_id, a.machine_id, a.account_id.trim()]).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Moves a card to another machine (or back here, with `None`) while it
/// isn't running. Its conversation stays where it ran: it starts afresh there.
pub fn move_card(conn: &Connection, card_id: &str, machine: Option<&str>) -> Result<Card, String> {
    let card = cards::get(conn, card_id)?;
    if card.terminal_id.is_some() {
        return Err(format!("{} is running: pause it before giving it to another machine", card.key));
    }
    let machine = machine.map(str::trim).filter(|m| !m.is_empty());
    if let Some(m) = machine {
        if machine_account(conn, &card.agent_id, m).is_none() {
            return Err("choose, in the agent's profile, the account it uses on that machine".into());
        }
    }
    if machine == card.machine_id.as_deref() {
        return Ok(card);
    }
    conn.execute("UPDATE agent_cards SET machine_id = ?2, conversation_id = NULL, remote_paused = 0, remote_seen_at = NULL, updated_at = ?3 WHERE id = ?1", params![card.id, machine, now()]).map_err(|e| e.to_string())?;
    cards::get(conn, card_id)
}

#[tauri::command]
pub fn agent_machines(app: AppHandle, agent_id: String) -> Result<AgentMachines, String> {
    with_conn(&app, |c| machines_of(c, &agent_id))
}

#[tauri::command]
pub fn save_agent_machines(app: AppHandle, agent_id: String, machines: AgentMachines) -> Result<AgentMachines, String> {
    with_conn(&app, |c| {
        save_machines(c, &agent_id, &machines)?;
        machines_of(c, &agent_id)
    })
}

#[tauri::command]
pub fn set_agent_card_machine(app: AppHandle, card_id: String, machine_id: Option<String>) -> Result<Card, String> {
    let card = with_conn(&app, |c| move_card(c, &card_id, machine_id.as_deref()))?;
    let _ = app.emit("agent-cards-changed", ());
    Ok(card)
}

/// The other machine asks the main machine (spec 11). `peer` is set by the
/// bridge from the authenticated sender, never by the caller.
#[tauri::command]
pub async fn remote_agent_call(app: AppHandle, peer: String, card_id: String, tool: String, args: Option<Value>) -> Result<Value, String> {
    let args = args.unwrap_or(Value::Null);
    tauri::async_runtime::spawn_blocking(move || handle(&app, &peer, &card_id, &tool, &args)).await.map_err(|e| e.to_string())?
}

// ================================================================ the other machine

use super::mcp::MainLink;
use std::collections::HashMap;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};

/// How often a card here tells its main machine it's alive.
pub const PING_EVERY: Duration = Duration::from_secs(60);
/// How long a card goes on here without hearing from its main machine.
pub const OFFLINE_LIMIT: Duration = Duration::from_secs(10 * 60);
/// How often a question asked from here is looked up on the main machine.
const POLL_EVERY: Duration = Duration::from_secs(3);

/// What the main machine sends to start a card here.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StartPayload {
    pub card_id: String,
    pub card_key: String,
    /// The agent's profile, with `account_id` already this machine's.
    pub agent: super::Agent,
    /// The project is found here by its repository, not its path.
    pub repo_key: String,
    pub branch: String,
    pub create_branch: bool,
    /// What a new branch starts from: the card below (stacked) or its base.
    pub base: Option<String>,
    pub stacked: bool,
    pub task: Option<crate::task_sources::Task>,
    pub notes: Option<String>,
    /// The memory, composed on the main machine.
    pub memory: String,
    pub protected: Vec<String>,
    pub default_branch: Option<String>,
    pub owned: Vec<String>,
    pub docs: Vec<Value>,
    /// Back to its conversation (on this machine) when it ran here before.
    pub resume: Option<String>,
    /// What to tell it when it opens (a desk message, a stacked note…).
    pub message: Option<String>,
}

/// The cards running here for a main machine: terminal → (main machine, card).
static RUNNING: StdMutex<Option<HashMap<String, (String, String)>>> = StdMutex::new(None);

fn running() -> std::sync::MutexGuard<'static, Option<HashMap<String, (String, String)>>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Asks the main machine `tool` for the card behind `link`.
pub fn call_main<R: Runtime>(app: &AppHandle<R>, link: &MainLink, tool: &str, args: Value) -> Result<Value, String> {
    let card_id = link.card_id.clone().ok_or("this terminal works no card of the main machine")?;
    crate::bridge::outbound::call(app, &link.peer, "remote_agent_call", json!({ "cardId": card_id, "tool": tool, "args": args }), crate::bridge::outbound::DEFAULT_TIMEOUT)
        .map_err(|e| format!("the main machine couldn't be asked ({e}); try again in a while"))
}

/// What a hook from a card here answers.
pub enum HookAnswer {
    Json(Option<Value>),
    Text(String),
}

/// A hook of a card here, done by its main machine. Never fails loudly: a
/// main machine out of reach leaves the hook silent, as when Hangar isn't
/// there at all.
pub fn hook_on_main<R: Runtime>(app: &AppHandle<R>, link: &MainLink, path: &str, input: &Value) -> HookAnswer {
    match path {
        "/ask" => HookAnswer::Json(ask_on_main(app, link, input, super::questions::WAIT, POLL_EVERY)),
        "/asked" => {
            let _ = call_main(app, link, "asked", input.clone());
            HookAnswer::Json(None)
        }
        "/turn-end" => {
            let _ = call_main(app, link, "turn_end", input.clone());
            HookAnswer::Json(None)
        }
        "/memory-notice" => HookAnswer::Text(call_main(app, link, "memory_notice", Value::Null).ok().and_then(|v| v.get("text").and_then(Value::as_str).map(str::to_string)).unwrap_or_default()),
        _ => HookAnswer::Json(None),
    }
}

/// The question goes to the main machine, which tells the user; this looks
/// the answer up every few seconds until it comes or `wait` runs out (then
/// the terminal's own dialog asks).
pub fn ask_on_main<R: Runtime>(app: &AppHandle<R>, link: &MainLink, input: &Value, wait: Duration, every: Duration) -> Option<Value> {
    let tool_input = input.get("tool_input")?.clone();
    let id = call_main(app, link, "ask", input.clone()).ok()?.get("id").and_then(Value::as_str)?.to_string();
    let until = Instant::now() + wait;
    while Instant::now() < until {
        std::thread::sleep(every);
        match call_main(app, link, "ask_poll", json!({ "id": id })) {
            Ok(v) => match v.get("state").and_then(Value::as_str) {
                Some("answered") => return v.get("answers").filter(|a| !a.is_null()).map(|answers| super::questions::hook_output(&tool_input, answers)),
                Some("pending") => continue,
                _ => return None,
            },
            // Out of reach for a moment: keep looking until the wait ends.
            Err(_) => continue,
        }
    }
    None
}

/// The project here with that repository, if it's cloned.
fn project_for_repo(conn: &Connection, repo_key: &str) -> Option<(String, PathBuf)> {
    let mut stmt = conn.prepare("SELECT id, path FROM projects").ok()?;
    let rows: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.filter_map(Result::ok).collect();
    rows.into_iter().map(|(id, path)| (id, PathBuf::from(path))).find(|(_, path)| super::git_tools::origin_url(path).map(|o| super::git_tools::repo_key(&o) == repo_key).unwrap_or(false))
}

/// The start point of a new branch here: the base as origin has it (the
/// part below must be pushed when stacked), else the local branch.
fn start_point(repo: &std::path::Path, base: &str, stacked: bool) -> Result<String, String> {
    let remote = format!("origin/{base}");
    if crate::commands::pull_requests::git_capture(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{remote}")]).is_ok() {
        return Ok(remote);
    }
    if stacked {
        return Err(format!("{base} (the part below) isn't on origin yet: it has to be pushed before a part stacked on it can start on another machine"));
    }
    Ok(base.to_string())
}

/// Sets the card up here and opens its terminal. Its terminal's info.
async fn start_here<R: Runtime>(app: AppHandle<R>, main: String, p: StartPayload) -> Result<crate::terminals::TerminalInfo, String> {
    let machine = app.try_state::<DbConnection>().map(|db| crate::bridge::session::machine_name(&db)).unwrap_or_else(|| "this machine".into());
    let (project_id, repo) = with_conn(&app, |c| Ok(project_for_repo(c, &p.repo_key)))?.ok_or_else(|| format!("the repo isn't cloned on {machine}: clone it there and add it as a project, then start the card again"))?;
    let account_id = p.agent.account_id.clone().ok_or_else(|| format!("'{}' has no account chosen for {machine}", p.agent.name))?;
    let _ = super::git_tools::fetch(&repo, None, &crate::git_identity::git_env_for_project(&app, &project_id));
    let base = match (&p.base, p.create_branch) {
        (Some(base), true) => Some(start_point(&repo, base, p.stacked)?),
        _ => None,
    };
    let branch = if p.create_branch { crate::commands::sessions::WorktreeBranch::Exact { name: p.branch.clone(), base } } else { crate::commands::sessions::WorktreeBranch::Existing(p.branch.clone()) };
    let opened = crate::commands::sessions::create_worktree_on_branch(app.clone(), project_id.clone(), branch, account_id.clone()).await?;
    let session = opened.session;
    let target = crate::terminals::TerminalTarget { kind: crate::terminals::TargetKind::Session, id: session.id.clone() };
    let link = MainLink { peer: main, card_id: Some(p.card_id.clone()), protected: p.protected.clone(), default_branch: p.default_branch.clone(), owned: p.owned.clone(), docs: p.docs.clone() };
    let remote = super::RemoteLaunch { link, memory: p.memory.clone() };
    let tag = super::CardTag { id: p.card_id.clone(), key: p.card_key.clone() };
    let worktree = session.worktree_path.clone();
    let resume = p.resume.clone().filter(|_| opened.reused);
    crate::blocking::run_blocking(move || {
        if let Some(conversation) = resume {
            let launch = super::AgentLaunch { agent: p.agent.clone(), read_only: false, card: Some(tag.clone()), desk: None, remote: Some(remote.clone()) };
            match crate::terminals::open_agent_terminal_with(app.clone(), target.clone(), launch, crate::terminals::InitCommand::Resume, Some(conversation), p.message.clone(), 120, 32) {
                Ok(info) => return Ok(info),
                Err(e) => log::warn!("remote card {}: could not resume — {e}", p.card_key),
            }
        }
        let brief = match (&p.task, worktree.as_deref()) {
            (Some(task), Some(dir)) => Some(crate::task_sources::write_task_brief(std::path::Path::new(dir), task, p.notes.as_deref())),
            _ => None,
        };
        let prompt = match (brief, p.message.clone()) {
            (Some(b), Some(m)) => Some(format!("{b} — {m}")),
            (b, m) => b.or(m),
        };
        let launch = super::AgentLaunch { agent: p.agent, read_only: true, card: Some(tag), desk: None, remote: Some(remote) };
        crate::terminals::open_agent_terminal_with(app, target, launch, crate::terminals::InitCommand::Start, None, prompt, 120, 32)
    })
    .await?
}

/// Tells the main machine it's alive while the terminal lives; closes it
/// when the main machine says stop, or after `OFFLINE_LIMIT` without an
/// answer (its conversation stays, to be resumed).
fn keep_alive<R: Runtime>(app: AppHandle<R>, terminal_id: String, link: MainLink) {
    std::thread::spawn(move || {
        let mut last_heard = Instant::now();
        loop {
            std::thread::sleep(PING_EVERY);
            if crate::terminals::terminal_by_id(&app, &terminal_id).is_none() {
                return;
            }
            match call_main(&app, &link, "ping", Value::Null) {
                Ok(v) => {
                    last_heard = Instant::now();
                    if v.get("run") == Some(&Value::Bool(false)) {
                        log::info!("remote card: the main machine stopped it, closing {terminal_id}");
                        let _ = crate::terminals::close_terminal(app.clone(), terminal_id.clone());
                        return;
                    }
                }
                Err(e) => {
                    if last_heard.elapsed() >= OFFLINE_LIMIT {
                        log::warn!("remote card: no word from the main machine for 10 min ({e}), closing {terminal_id}");
                        let _ = crate::terminals::close_terminal(app.clone(), terminal_id.clone());
                        return;
                    }
                }
            }
        }
    });
}

/// A terminal here closed: if it was a card of another machine, that machine
/// frees its slot.
pub fn terminal_closed<R: Runtime>(app: &AppHandle<R>, terminal_id: &str) {
    let Some((main, card_id)) = running().get_or_insert_with(HashMap::new).remove(terminal_id) else { return };
    let link = MainLink { peer: main, card_id: Some(card_id), ..Default::default() };
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(e) = call_main(&app, &link, "closed", Value::Null) {
            log::warn!("remote card: couldn't tell the main machine its terminal closed — {e}");
        }
    });
}

/// The main machine starts a card here (spec 11). Answers at once; how the
/// start went goes back as `started` or `failed`, so a slow worktree never
/// hits the bridge's time limit.
#[tauri::command]
pub fn remote_agent_start(app: AppHandle, peer: String, payload: StartPayload) -> Result<Value, String> {
    let link = MainLink { peer: peer.clone(), card_id: Some(payload.card_id.clone()), ..Default::default() };
    let full_link = MainLink { peer: peer.clone(), card_id: Some(payload.card_id.clone()), protected: payload.protected.clone(), default_branch: payload.default_branch.clone(), owned: payload.owned.clone(), docs: payload.docs.clone() };
    let key = payload.card_key.clone();
    tauri::async_runtime::spawn(async move {
        match start_here(app.clone(), peer.clone(), payload).await {
            Ok(info) => {
                running().get_or_insert_with(HashMap::new).insert(info.id.clone(), (peer, link.card_id.clone().unwrap_or_default()));
                let started = json!({ "terminalId": info.id, "conversationId": info.session_uuid });
                if let Err(e) = tauri::async_runtime::spawn_blocking({
                    let (app, link) = (app.clone(), link.clone());
                    move || call_main(&app, &link, "started", started)
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r)
                {
                    log::warn!("remote card {key}: started but couldn't tell the main machine — {e}");
                }
                keep_alive(app, info.id, full_link);
            }
            Err(error) => {
                log::warn!("remote card {key}: couldn't start — {error}");
                let _ = tauri::async_runtime::spawn_blocking(move || call_main(&app, &link, "failed", json!({ "error": error }))).await;
            }
        }
    });
    Ok(json!({ "accepted": true }))
}

/// The main machine stops a card here: its terminal closes, its conversation
/// stays.
#[tauri::command]
pub fn remote_agent_stop(app: AppHandle, peer: String, card_id: String) -> Result<Value, String> {
    let terminal = running().get_or_insert_with(HashMap::new).iter().find(|(_, (main, card))| main == &peer && card == &card_id).map(|(t, _)| t.clone());
    match terminal {
        Some(t) => {
            crate::terminals::close_terminal(app, t)?;
            Ok(json!({ "stopped": true }))
        }
        None => Ok(json!({ "stopped": false })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn card_on(conn: &Connection, machine: Option<&str>) -> Card {
        let new = cards::NewCard { task: cards::tests::task("7"), branch: "feat/CU-7".into(), create: true, base_branch: None, notes: None, feature: None };
        let card = cards::enqueue(conn, "a1", "p1", &new).unwrap();
        conn.execute("UPDATE agent_cards SET machine_id = ?2 WHERE id = ?1", params![card.id, machine]).unwrap();
        cards::get(conn, &card.id).unwrap()
    }

    #[test]
    fn only_the_machine_it_runs_on_and_only_what_the_main_machine_decides() {
        let conn = cards::tests::conn();
        let card = card_on(&conn, Some("m2"));
        assert!(authorize(&card, "m2", "remember").is_ok());
        assert!(authorize(&card, "m2", "ping").is_ok());
        assert!(authorize(&card, "m2", "docs_search").is_ok());
        assert!(authorize(&card, "m3", "remember").unwrap_err().contains("doesn't run on that machine"));
        for not_here in ["git_push", "git_fetch", "give_cards", "remove_agent_card", "save_integration_policy", "anything"] {
            assert!(authorize(&card, "m2", not_here).is_err(), "{not_here}");
        }
        let local = card_on(&conn, None);
        assert!(authorize(&local, "m2", "remember").is_err(), "a card running here is no other machine's");
    }

    fn app_with(conn: Connection) -> tauri::App<tauri::test::MockRuntime> {
        let app = tauri::test::mock_app();
        app.manage(DbConnection(Mutex::new(conn)));
        app
    }

    #[test]
    fn remember_lands_in_the_main_machines_memory_and_a_ping_keeps_it_alive() {
        let conn = cards::tests::conn();
        let card = card_on(&conn, Some("m2"));
        let app = app_with(conn);
        let h = app.handle().clone();
        let out = handle(&h, "m2", &card.id, "remember", &json!({ "arguments": { "text": "the API lives in api/" } })).unwrap();
        assert!(out["text"].as_str().unwrap().starts_with("Saved"), "{out}");
        let notes = with_conn(&h, |c| super::super::memory::notes(c, "a1")).unwrap();
        assert!(notes.iter().any(|n| n.text == "the API lives in api/"));
        assert!(with_conn(&h, |c| cards::get(c, &card.id)).unwrap().remote_seen_at.is_some(), "it was seen");
        let ping = handle(&h, "m2", &card.id, "ping", &Value::Null).unwrap();
        assert_eq!(ping["run"], false, "a queued card doesn't run");
        assert!(handle(&h, "m3", &card.id, "remember", &json!({ "arguments": { "text": "x" } })).is_err());
    }

    #[test]
    fn a_question_from_the_other_machine_is_answered_here_and_polled_from_there() {
        let conn = cards::tests::conn();
        let card = card_on(&conn, Some("m2"));
        let app = app_with(conn);
        let h = app.handle().clone();
        let q = json!([{ "question": "api or core?", "header": "Place", "options": [{ "label": "api", "description": "" }], "multiSelect": false }]);
        let asked = handle(&h, "m2", &card.id, "ask", &json!({ "tool_input": { "questions": q } })).unwrap();
        let id = asked["id"].as_str().unwrap().to_string();
        assert_eq!(handle(&h, "m2", &card.id, "ask_poll", &json!({ "id": id })).unwrap()["state"], "pending");
        let mut answers = std::collections::HashMap::new();
        answers.insert("api or core?".to_string(), "api".to_string());
        super::super::questions::answer_agent_question(h.clone(), id.clone(), answers).expect("nothing waits here, and it's still answered");
        let polled = handle(&h, "m2", &card.id, "ask_poll", &json!({ "id": id })).unwrap();
        assert_eq!((polled["state"].as_str(), polled["answers"]["api or core?"].as_str()), (Some("answered"), Some("api")));
        let q = with_conn(&h, |c| super::super::questions::get(c, &id)).unwrap();
        assert_eq!(q.terminal_id, terminal_key(&card.id));
    }

    #[test]
    fn a_start_attaches_the_remote_terminal_and_a_failure_says_why() {
        let conn = cards::tests::conn();
        let card = card_on(&conn, Some("m2"));
        let app = app_with(conn);
        let h = app.handle().clone();
        handle(&h, "m2", &card.id, "started", &json!({ "terminalId": "t-remote", "conversationId": "conv-1" })).unwrap();
        let now = with_conn(&h, |c| cards::get(c, &card.id)).unwrap();
        assert_eq!((now.state.as_str(), now.terminal_id.as_deref(), now.conversation_id.as_deref()), ("planning", Some("t-remote"), Some("conv-1")));
        handle(&h, "m2", &card.id, "failed", &json!({ "error": "the repo isn't cloned on that machine" })).unwrap();
        let now = with_conn(&h, |c| cards::get(c, &card.id)).unwrap();
        assert_eq!((now.state.as_str(), now.terminal_id.as_deref()), ("paused", None));
        assert!(now.waiting.unwrap().contains("isn't cloned"));
    }
    // ------------------------------------------------------------ the other machine

    use tauri::Listener;

    /// A main machine on the other end of `bridge-peer-call`: answers with
    /// `reply(tool, args)`, and keeps every call it got.
    fn main_machine(h: &AppHandle<tauri::test::MockRuntime>, reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + Sync + 'static) -> std::sync::Arc<Mutex<Vec<(String, Value)>>> {
        let got = std::sync::Arc::new(Mutex::new(Vec::new()));
        let sink = got.clone();
        let reply = std::sync::Arc::new(reply);
        h.listen(crate::bridge::outbound::EVENT, move |e| {
            let call: crate::bridge::outbound::PeerCall = serde_json::from_str(e.payload()).unwrap();
            assert_eq!((call.peer.as_str(), call.name.as_str()), ("main", "remote_agent_call"));
            let tool = call.args["tool"].as_str().unwrap().to_string();
            sink.lock().unwrap().push((tool.clone(), call.args["args"].clone()));
            let answer = reply(&tool, &call.args["args"]);
            std::thread::spawn(move || {
                crate::bridge::outbound::done(&call.id, answer);
            });
        });
        got
    }

    fn link(protected: &[&str]) -> MainLink {
        MainLink { peer: "main".into(), card_id: Some("c1".into()), protected: protected.iter().map(|s| s.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn a_question_asked_here_is_looked_up_on_the_main_machine_until_answered() {
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        let polls = std::sync::Arc::new(Mutex::new(0));
        let p2 = polls.clone();
        let got = main_machine(&h, move |tool, _| match tool {
            "ask" => Ok(json!({ "id": "q1" })),
            "ask_poll" => {
                let mut n = p2.lock().unwrap();
                *n += 1;
                Ok(if *n < 3 { json!({ "state": "pending" }) } else { json!({ "state": "answered", "answers": { "api or core?": "core" } }) })
            }
            _ => Ok(Value::Null),
        });
        let input = json!({ "tool_input": { "questions": [{ "question": "api or core?" }] } });
        let out = ask_on_main(&h, &link(&[]), &input, Duration::from_secs(5), Duration::from_millis(10)).expect("answered");
        assert_eq!(out["hookSpecificOutput"]["updatedInput"]["answers"]["api or core?"], "core");
        assert_eq!(got.lock().unwrap()[0].0, "ask");
        // Expired there: the terminal's own dialog asks.
        let app = tauri::test::mock_app();
        let h = app.handle().clone();
        main_machine(&h, |tool, _| Ok(if tool == "ask" { json!({ "id": "q2" }) } else { json!({ "state": "expired" }) }));
        assert!(ask_on_main(&h, &link(&[]), &input, Duration::from_secs(5), Duration::from_millis(10)).is_none());
    }

    #[test]
    fn here_only_git_runs_everything_else_is_asked_of_the_main_machine() {
        let app = app_with(cards::tests::conn());
        let h = app.handle().clone();
        let got = main_machine(&h, |tool, _| Ok(json!({ "text": format!("done {tool}") })));
        let grant = Grant { agent_id: "a1".into(), agent_name: "Dev".into(), terminal_id: "t-here".into(), cwd: std::env::temp_dir(), card_id: Some("c1".into()), main: Some(link(&[])), ..Default::default() };
        let out = super::super::mcp::call_tool(&h, &grant, "remember", &json!({ "text": "x" })).unwrap();
        assert_eq!(out, "done remember");
        let calls = got.lock().unwrap();
        assert_eq!((calls[0].0.as_str(), calls[0].1["arguments"]["text"].as_str()), ("remember", Some("x")));
        drop(calls);
        // Nothing of it was written here.
        assert!(with_conn(&h, |c| super::super::memory::notes(c, "a1")).unwrap().is_empty());
    }

    fn sh(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git").args(args).current_dir(dir).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn a_push_here_respects_the_branches_the_main_machine_protects() {
        let base = std::env::temp_dir().join(format!("hangar-remote-{}", uuid::Uuid::new_v4()));
        let (origin, work) = (base.join("origin.git"), base.join("work"));
        std::fs::create_dir_all(&work).unwrap();
        sh(&base, &["init", "-q", "--bare", origin.to_str().unwrap()]);
        sh(&work, &["init", "-q", "-b", "main"]);
        sh(&work, &["remote", "add", "origin", origin.to_str().unwrap()]);
        std::fs::write(work.join("a.txt"), "a").unwrap();
        sh(&work, &["add", "a.txt"]);
        sh(&work, &["commit", "-q", "-m", "a"]);
        sh(&work, &["checkout", "-q", "-b", "feat/CU-9/base"]);

        let conn = cards::tests::conn();
        conn.execute_batch(crate::db::AGENT_BRANCHES_DDL).unwrap();
        let app = app_with(conn);
        let h = app.handle().clone();
        let got = main_machine(&h, |_, _| Ok(json!({ "ok": true })));
        let grant = Grant { agent_id: "a1".into(), agent_name: "Dev".into(), terminal_id: "t-here".into(), cwd: work.clone(), card_id: Some("c1".into()), main: Some(link(&["feat/*/base"])), ..Default::default() };
        let refused = super::super::mcp::call_tool(&h, &grant, "git_push", &json!({})).unwrap_err();
        assert!(refused.contains("protected") || refused.contains("feat/*/base"), "{refused}");
        assert!(got.lock().unwrap().is_empty(), "nothing was pushed, nothing to tell");

        // Its own branch goes, and the main machine hears of it.
        sh(&work, &["checkout", "-q", "-b", "feat/CU-10"]);
        let pushed = super::super::mcp::call_tool(&h, &grant, "git_push", &json!({})).unwrap();
        assert!(pushed.contains("Pushed new branch 'feat/CU-10'"), "{pushed}");
        let calls = got.lock().unwrap();
        assert_eq!((calls[0].0.as_str(), calls[0].1["branch"].as_str()), ("pushed", Some("feat/CU-10")));
        drop(calls);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_project_is_found_by_its_repository_and_a_stacked_base_must_be_pushed() {
        let base = std::env::temp_dir().join(format!("hangar-remote-{}", uuid::Uuid::new_v4()));
        let work = base.join("tms");
        std::fs::create_dir_all(&work).unwrap();
        sh(&work, &["init", "-q", "-b", "main"]);
        sh(&work, &["remote", "add", "origin", "git@gitlab.com:acme/tms.git"]);
        let conn = cards::tests::conn();
        conn.execute("INSERT INTO projects VALUES ('p9', 'TMS here', ?1)", params![work.to_string_lossy()]).unwrap();
        let key = super::super::git_tools::repo_key("git@gitlab.com:acme/tms.git");
        assert_eq!(project_for_repo(&conn, &key).map(|(id, _)| id), Some("p9".to_string()));
        assert!(project_for_repo(&conn, &super::super::git_tools::repo_key("git@gitlab.com:acme/other.git")).is_none(), "not cloned here");
        assert!(start_point(&work, "feat/CU-1", true).unwrap_err().contains("isn't on origin yet"));
        assert_eq!(start_point(&work, "dev", false).unwrap(), "dev", "a base not on origin: the local branch");
        let _ = std::fs::remove_dir_all(&base);
    }
    // ------------------------------------------------------------ main: starting, watching

    #[test]
    fn quiet_for_ten_minutes_pauses_and_back_again_resumes() {
        let conn = cards::tests::conn();
        let mut card = card_on(&conn, Some("m2"));
        card.state = "working".into();
        card.terminal_id = Some("t-there".into());
        let min = |m: u64| Some(Duration::from_secs(m * 60));
        assert_eq!(quiet(&card, min(1), false), Quiet::Fine);
        assert_eq!(quiet(&card, min(3), false), Quiet::Fine, "past 2 min only the chip says so");
        assert_eq!(quiet(&card, min(10), false), Quiet::Pause);
        assert_eq!(quiet(&card, None, false), Quiet::Pause, "never heard of");
        card.state = "paused".into();
        card.terminal_id = None;
        card.remote_paused = true;
        assert_eq!(quiet(&card, min(30), false), Quiet::Fine, "still away: it waits");
        assert_eq!(quiet(&card, min(30), true), Quiet::Resume);
        card.remote_paused = false;
        assert_eq!(quiet(&card, min(30), true), Quiet::Fine, "paused by hand stays paused");
        let mut local = card_on(&conn, None);
        local.state = "working".into();
        local.terminal_id = Some("t".into());
        assert_eq!(quiet(&local, None, false), Quiet::Fine, "a card here is never quiet");
    }

    #[test]
    fn a_session_there_is_told_through_its_machine_and_not_while_starting() {
        let conn = cards::tests::conn();
        let mut card = card_on(&conn, Some("main"));
        let app = app_with(conn);
        let h = app.handle().clone();
        let got = std::sync::Arc::new(Mutex::new(Vec::new()));
        let sink = got.clone();
        h.listen(crate::bridge::outbound::EVENT, move |e| {
            let call: crate::bridge::outbound::PeerCall = serde_json::from_str(e.payload()).unwrap();
            sink.lock().unwrap().push((call.name.clone(), call.args.clone()));
            std::thread::spawn(move || {
                crate::bridge::outbound::done(&call.id, Ok(Value::Null));
            });
        });
        assert!(!is_open(&h, &card));
        card.terminal_id = Some(starting_marker(&card.id));
        assert!(is_open(&h, &card), "starting takes its slot");
        assert!(tell(&h, &card, "hi").unwrap_err().contains("still starting"));
        card.terminal_id = Some("t-there".into());
        tell(&h, &card, "fetch and merge").unwrap();
        let calls = got.lock().unwrap();
        assert_eq!(calls[0].0, "write_terminal");
        assert_eq!((calls[0].1["id"].as_str(), calls[0].1["data"].as_str()), (Some("t-there"), Some("fetch and merge\n")));
    }

    #[test]
    fn a_card_starts_there_with_its_memory_and_no_token_and_a_refusal_frees_its_slot() {
        let base = std::env::temp_dir().join(format!("hangar-remote-{}", uuid::Uuid::new_v4()));
        let (origin, work) = (base.join("origin.git"), base.join("tms"));
        std::fs::create_dir_all(&work).unwrap();
        sh(&base, &["init", "-q", "--bare", origin.to_str().unwrap()]);
        sh(&work, &["init", "-q", "-b", "main"]);
        sh(&work, &["remote", "add", "origin", origin.to_str().unwrap()]);
        let conn = cards::tests::conn();
        conn.execute_batch(crate::db::REMOTE_AGENTS_DDL).ok();
        conn.execute_batch(crate::db::AGENT_BRANCHES_DDL).unwrap();
        conn.execute("UPDATE projects SET path = ?1 WHERE id = 'p1'", params![work.to_string_lossy()]).unwrap();
        super::super::memory::remember(&conn, "a1", Some("p1"), "Route tests need the seed").unwrap();
        let card = card_on(&conn, Some("m2"));
        let app = app_with(conn);
        let h = app.handle().clone();

        // No account chosen for that machine: it says so, nothing is asked.
        let err = payload(&h, &card, "m2").unwrap_err();
        assert!(err.contains("choose the account"), "{err}");
        with_conn(&h, |c| c.execute("INSERT INTO agent_machine_accounts VALUES ('a1', 'm2', 'acc-there')", []).map(|_| ()).map_err(|e| e.to_string())).unwrap();
        let p = payload(&h, &card, "m2").unwrap();
        assert_eq!(p.agent.account_id.as_deref(), Some("acc-there"));
        assert!(p.memory.contains("Route tests need the seed"), "the memory is composed here");
        assert!(p.protected.iter().any(|b| b == "main"));
        assert_eq!((p.branch.as_str(), p.create_branch, p.stacked), ("feat/CU-7", true, false));
        let sent = serde_json::to_string(&p).unwrap();
        assert!(!sent.contains("pk_") && !sent.to_lowercase().contains("token"), "no tracker or forge token travels: {sent}");

        // The other machine refuses: the slot is free again.
        let refuse = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let r2 = refuse.clone();
        let started = std::sync::Arc::new(Mutex::new(None));
        let s2 = started.clone();
        h.listen(crate::bridge::outbound::EVENT, move |e| {
            let call: crate::bridge::outbound::PeerCall = serde_json::from_str(e.payload()).unwrap();
            assert_eq!((call.peer.as_str(), call.name.as_str()), ("m2", "remote_agent_start"));
            *s2.lock().unwrap() = Some(call.args.clone());
            let answer = if r2.load(std::sync::atomic::Ordering::SeqCst) { Err("not allowed".to_string()) } else { Ok(json!({ "accepted": true })) };
            std::thread::spawn(move || {
                crate::bridge::outbound::done(&call.id, answer);
            });
        });
        assert!(tauri::async_runtime::block_on(start_remote(h.clone(), card.id.clone())).is_err());
        assert!(with_conn(&h, |c| cards::get(c, &card.id)).unwrap().terminal_id.is_none());
        refuse.store(false, std::sync::atomic::Ordering::SeqCst);
        tauri::async_runtime::block_on(start_remote(h.clone(), card.id.clone())).unwrap();
        let now = with_conn(&h, |c| cards::get(c, &card.id)).unwrap();
        assert_eq!(now.terminal_id, Some(starting_marker(&card.id)), "it holds its slot while starting");
        assert_eq!(started.lock().unwrap().as_ref().unwrap()["payload"]["cardId"], card.id);
        let _ = std::fs::remove_dir_all(&base);
    }
    #[test]
    fn a_card_goes_to_a_machine_only_with_an_account_there_and_only_while_stopped() {
        let conn = cards::tests::conn();
        conn.execute_batch(crate::db::REMOTE_AGENTS_DDL).ok();
        let none = AgentMachines { default_machine_id: Some("m2".into()), accounts: vec![] };
        assert!(save_machines(&conn, "a1", &none).unwrap_err().contains("account"));
        let card = card_on(&conn, None);
        assert!(move_card(&conn, &card.id, Some("m2")).unwrap_err().contains("account"));
        let set = AgentMachines { default_machine_id: Some("m2".into()), accounts: vec![MachineAccount { machine_id: "m2".into(), account_id: "acc-there".into() }] };
        save_machines(&conn, "a1", &set).unwrap();
        assert_eq!(machines_of(&conn, "a1").unwrap(), set);
        // New cards go where it works by default.
        let new = cards::NewCard { task: cards::tests::task("8"), branch: "feat/CU-8".into(), create: true, base_branch: None, notes: None, feature: None };
        assert_eq!(cards::enqueue(&conn, "a1", "p1", &new).unwrap().machine_id.as_deref(), Some("m2"));
        let moved = move_card(&conn, &card.id, Some("m2")).unwrap();
        assert_eq!(moved.machine_id.as_deref(), Some("m2"));
        assert!(move_card(&conn, &card.id, None).unwrap().machine_id.is_none(), "back here");
        conn.execute("UPDATE agent_cards SET terminal_id = 't' WHERE id = ?1", params![card.id]).unwrap();
        assert!(move_card(&conn, &card.id, Some("m2")).unwrap_err().contains("pause it"));
    }
}
