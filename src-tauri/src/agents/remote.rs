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
//! This half is the main machine's: `remote_agent_call`, what the other
//! machine may ask and how it is checked.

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
pub const PLUMBING: [&str; 9] = ["ping", "started", "failed", "pushed", "turn_end", "memory_notice", "ask", "ask_poll", "asked"];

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

/// The other machine asks the main machine (spec 11). `peer` is set by the
/// bridge from the authenticated sender, never by the caller.
#[tauri::command]
pub async fn remote_agent_call(app: AppHandle, peer: String, card_id: String, tool: String, args: Option<Value>) -> Result<Value, String> {
    let args = args.unwrap_or(Value::Null);
    tauri::async_runtime::spawn_blocking(move || handle(&app, &peer, &card_id, &tool, &args)).await.map_err(|e| e.to_string())?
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
}
