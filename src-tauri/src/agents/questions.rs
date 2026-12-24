//! Questions agents ask with Claude Code's own `AskUserQuestion` (spec 5).
//!
//! A `PreToolUse` hook on that tool posts the question to Hangar (`/ask`) and
//! waits. Hangar records it, tells the user (a "question" notification with
//! the options and a free-text box), moves the card's task to paused, and
//! holds the connection until the user answers or `WAIT` runs out. The answer
//! goes back as the hook's `updatedInput.answers`, which Claude Code takes as
//! the user's (verified on CLI 2.1.355): the agent carries on in the same turn
//! and nobody types into its terminal. With no answer the hook returns
//! nothing and Claude Code shows its usual dialog in the terminal.
//!
//! A `PostToolUse` hook on the same tool (`/asked`) says the question is over,
//! however it was answered, and the task goes back to in progress.

use super::cards::{self, Role};
use super::mcp::Grant;
use crate::db::DbConnection;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// How long the hook waits for an answer from Hangar (the user's choice).
pub const WAIT: Duration = Duration::from_secs(30 * 60);
/// A little more for curl and the hook, so Hangar's own timeout is the one
/// that fires and the question is marked as gone to the terminal.
pub const HOOK_TIMEOUT_SECS: u64 = 30 * 60 + 30;

/// The connections waiting for an answer, by question id.
static WAITERS: Mutex<Option<HashMap<String, mpsc::Sender<Value>>>> = Mutex::new(None);

fn waiters() -> std::sync::MutexGuard<'static, Option<HashMap<String, mpsc::Sender<Value>>>> {
    WAITERS.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub id: String,
    pub terminal_id: String,
    pub card_id: Option<String>,
    pub card_key: Option<String>,
    pub agent_id: String,
    pub agent_name: String,
    /// As `AskUserQuestion` sends them: `[{question, header, options:[{label, description}], multiSelect}]`.
    pub questions: Value,
    pub answers: Option<Value>,
    pub state: String,
    pub answered_by: Option<String>,
    pub asked_at: String,
    pub answered_at: Option<String>,
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

const SELECT: &str = "SELECT q.id, q.terminal_id, q.card_id, c.key, q.agent_id, COALESCE(a.name, ''), q.questions_json, q.answers_json, q.state, q.answered_by, q.asked_at, q.answered_at
     FROM agent_questions q LEFT JOIN agent_cards c ON c.id = q.card_id LEFT JOIN agents a ON a.id = q.agent_id";

fn row_to_question(r: &rusqlite::Row) -> rusqlite::Result<Question> {
    let questions: String = r.get(6)?;
    let answers: Option<String> = r.get(7)?;
    Ok(Question {
        id: r.get(0)?,
        terminal_id: r.get(1)?,
        card_id: r.get(2)?,
        card_key: r.get(3)?,
        agent_id: r.get(4)?,
        agent_name: r.get(5)?,
        questions: serde_json::from_str(&questions).unwrap_or(Value::Null),
        answers: answers.and_then(|a| serde_json::from_str(&a).ok()),
        state: r.get(8)?,
        answered_by: r.get(9)?,
        asked_at: r.get(10)?,
        answered_at: r.get(11)?,
    })
}

pub fn get(conn: &Connection, id: &str) -> Result<Question, String> {
    conn.query_row(&format!("{SELECT} WHERE q.id = ?1"), params![id], row_to_question)
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no question {id}"))
}

/// The newest questions, or only the pending ones.
pub fn list(conn: &Connection, pending_only: bool) -> Result<Vec<Question>, String> {
    let mut stmt = conn
        .prepare(&format!("{SELECT} WHERE (?1 = 0 OR q.state = 'pending') ORDER BY q.asked_at DESC LIMIT 200"))
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map(params![pending_only as i64], row_to_question).map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

pub fn record(conn: &Connection, id: &str, terminal_id: &str, card_id: Option<&str>, agent_id: &str, questions: &Value) -> Result<(), String> {
    conn.execute(
        "INSERT INTO agent_questions (id, terminal_id, card_id, agent_id, questions_json, asked_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, terminal_id, card_id, agent_id, questions.to_string(), now()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Marks a pending question answered. `false` when it wasn't pending any more.
pub fn mark_answered(conn: &Connection, id: &str, answers: &Value, by: &str) -> Result<bool, String> {
    let n = conn
        .execute(
            "UPDATE agent_questions SET state = 'answered', answers_json = ?2, answered_by = ?3, answered_at = ?4 WHERE id = ?1 AND state = 'pending'",
            params![id, answers.to_string(), by, now()],
        )
        .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

/// The text of a question for a notification: each question with its options.
pub fn describe(questions: &Value) -> String {
    questions
        .as_array()
        .map(|list| {
            list.iter()
                .map(|q| {
                    let text = q.get("question").and_then(Value::as_str).unwrap_or_default();
                    let options: Vec<&str> = q.get("options").and_then(Value::as_array).map(|o| o.iter().filter_map(|o| o.get("label").and_then(Value::as_str)).collect()).unwrap_or_default();
                    if options.is_empty() {
                        text.to_string()
                    } else {
                        format!("{text} ({})", options.join(" / "))
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// The answers the user may give: every question answered, nothing else.
/// Keys are the question texts, as `AskUserQuestion` wants them.
pub fn validate_answers(questions: &Value, answers: &HashMap<String, String>) -> Result<Value, String> {
    let list = questions.as_array().ok_or("the question has no questions")?;
    let mut out = serde_json::Map::new();
    for q in list {
        let text = q.get("question").and_then(Value::as_str).unwrap_or_default();
        let answer = answers.get(text).map(|a| a.trim()).filter(|a| !a.is_empty()).ok_or_else(|| format!("answer «{text}»"))?;
        if answer.chars().count() > 4_000 {
            return Err("keep the answer under 4000 characters".to_string());
        }
        out.insert(text.to_string(), Value::String(answer.to_string()));
    }
    Ok(Value::Object(out))
}

/// The hook's answer: allow the tool with the answers filled in.
pub fn hook_output(tool_input: &Value, answers: &Value) -> Value {
    let mut input = tool_input.clone();
    input["answers"] = answers.clone();
    json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "allow", "updatedInput": input } })
}

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

fn changed<R: Runtime>(app: &AppHandle<R>) {
    let _ = app.emit("agent-questions-changed", ());
    let _ = app.emit("agent-cards-changed", ());
}

/// Moves a working card's task while it waits (`to` paused) or when it's
/// answered (`to` in progress), keeping the card's state — and so its slot,
/// the user's choice. `true` when the tracker moved.
fn move_for_question<R: Runtime>(app: &AppHandle<R>, card_id: &str, to: Role) -> bool {
    let Ok((card, map)) = with_conn(app, |c| {
        let card = cards::get(c, card_id)?;
        let map = cards::role_map(c, &card.project_id, &card.source_id);
        Ok((card, map))
    }) else {
        return false;
    };
    if card.state != "working" || card.source_kind != "clickup" || map.is_empty() {
        return false;
    }
    let moved = super::board::tracker_for(app, &card).and_then(|t| cards::move_task(&card, &map, &t, to, false));
    match moved {
        Ok(m) if !m.statuses.is_empty() => {
            let note = if matches!(to, Role::Paused) { "waiting for the user's answer" } else { "the user answered" };
            let _ = with_conn(app, |c| cards::set_state(c, &card.id, &card.state, "hangar", m.statuses.last().map(String::as_str), note));
            true
        }
        Ok(_) => false,
        Err(e) => {
            log::warn!("questions: could not move {} — {e}", card.key);
            false
        }
    }
}

/// `/ask`: the hook's request. Blocks until an answer or `WAIT`; returns the
/// hook's output, or `None` to let Claude Code ask in the terminal.
pub fn ask<R: Runtime>(app: &AppHandle<R>, grant: &Grant, input: &Value) -> Option<Value> {
    ask_for(app, grant, input, WAIT)
}

pub(crate) fn ask_for<R: Runtime>(app: &AppHandle<R>, grant: &Grant, input: &Value, wait: Duration) -> Option<Value> {
    let tool_input = input.get("tool_input")?.clone();
    let id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::channel();
    waiters().get_or_insert_with(HashMap::new).insert(id.clone(), tx);
    if !open_question(app, grant, &id, &tool_input, false) {
        waiters().get_or_insert_with(HashMap::new).remove(&id);
        return None;
    }

    let answer = rx.recv_timeout(wait);
    waiters().get_or_insert_with(HashMap::new).remove(&id);
    match answer {
        Ok(answers) => Some(hook_output(&tool_input, &answers)),
        Err(_) => {
            // Gone to the terminal (or the terminal closed): the dialog there
            // takes over; the notification offers to open it.
            let _ = with_conn(app, |c| c.execute("UPDATE agent_questions SET state = 'expired' WHERE id = ?1 AND state = 'pending'", params![id]).map_err(|e| e.to_string()));
            changed(app);
            None
        }
    }
}

/// Spec 11: a question from a card on another machine. Recorded and told
/// like any other, but nothing here waits on it: that machine asks for the
/// answer with `ask_poll` until it comes or `WAIT` runs out. Its id, or
/// `None` when there's nothing to ask.
pub fn ask_start<R: Runtime>(app: &AppHandle<R>, grant: &Grant, input: &Value) -> Option<String> {
    let tool_input = input.get("tool_input")?.clone();
    let id = uuid::Uuid::new_v4().to_string();
    open_question(app, grant, &id, &tool_input, true).then_some(id)
}

/// Where a question from another machine stands: `pending`, `answered` (with
/// the answers), `expired` or `cancelled`. One still pending past `WAIT`
/// expires here, and the terminal there asks instead.
pub fn ask_poll<R: Runtime>(app: &AppHandle<R>, id: &str) -> Result<Value, String> {
    let q = with_conn(app, |c| get(c, id))?;
    if q.state == "pending" {
        let asked = chrono::DateTime::parse_from_rfc3339(&q.asked_at).map(|t| t.with_timezone(&chrono::Utc)).unwrap_or_else(|_| chrono::Utc::now());
        if chrono::Utc::now().signed_duration_since(asked).to_std().unwrap_or_default() >= WAIT {
            with_conn(app, |c| c.execute("UPDATE agent_questions SET state = 'expired' WHERE id = ?1 AND state = 'pending'", params![id]).map_err(|e| e.to_string()))?;
            changed(app);
            return Ok(json!({ "state": "expired" }));
        }
    }
    Ok(json!({ "state": q.state, "answers": q.answers }))
}

fn is_remote(conn: &Connection, id: &str) -> bool {
    conn.query_row("SELECT remote FROM agent_questions WHERE id = ?1", params![id], |r| r.get::<_, i64>(0)).map(|r| r == 1).unwrap_or(false)
}

/// Records a question, pauses the card's task for it and tells the user.
fn open_question<R: Runtime>(app: &AppHandle<R>, grant: &Grant, id: &str, tool_input: &Value, remote: bool) -> bool {
    let Some(questions) = tool_input.get("questions").filter(|q| q.as_array().is_some_and(|a| !a.is_empty())).cloned() else { return false };
    let id = id.to_string();
    if let Err(e) = with_conn(app, |c| {
        record(c, &id, &grant.terminal_id, grant.card_id.as_deref(), &grant.agent_id, &questions)?;
        if remote {
            c.execute("UPDATE agent_questions SET remote = 1 WHERE id = ?1", params![id]).map_err(|e| e.to_string())?;
        }
        Ok(())
    }) {
        log::warn!("questions: not recorded — {e}");
        return false;
    }
    if let Some(card_id) = grant.card_id.as_deref() {
        if move_for_question(app, card_id, Role::Paused) {
            let _ = with_conn(app, |c| c.execute("UPDATE agent_questions SET moved_task = 1 WHERE id = ?1", params![id]).map_err(|e| e.to_string()));
        }
    }
    let key = grant.card_id.as_deref().and_then(|cid| with_conn(app, |c| cards::get(c, cid)).ok()).map(|c| c.key);
    let who = super::channel::who(app, grant);
    let title = match &key {
        Some(key) => format!("❓ {who} pregunta · {key}"),
        None => format!("❓ {who} pregunta"),
    };
    crate::notifications::record(app, crate::notifications::kind::QUESTION, |s| s.notify_session_waiting, &title, &describe(&questions), crate::notifications::Target::new("question", id.clone()));
    // The whole question, for the phone (spec 10): answered there at once,
    // without waiting for the terminal dialog.
    if let Ok(question) = with_conn(app, |c| get(c, &id)) {
        let _ = app.emit("agent-question", &question);
    }
    changed(app);
    true
}

/// `/asked` (`PostToolUse`): the question is over, however it was answered.
/// One still open was answered in the terminal; a task moved for it goes back.
pub fn asked<R: Runtime>(app: &AppHandle<R>, grant: &Grant, input: &Value) {
    let rows: Vec<(String, String, i64)> = with_conn(app, |c| {
        let mut stmt = c
            .prepare("SELECT id, state, moved_task FROM agent_questions WHERE terminal_id = ?1 AND (state IN ('pending', 'expired') OR moved_task = 1)")
            .map_err(|e| e.to_string())?;
        let rows = stmt.query_map(params![grant.terminal_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| e.to_string())?;
        Ok(rows.filter_map(Result::ok).collect())
    })
    .unwrap_or_default();
    // Claude Code hands the answers back in `tool_response.answers`.
    let response = input.get("tool_response").map(|r| r.get("answers").cloned().unwrap_or_else(|| r.clone())).unwrap_or(Value::Null);
    for (id, state, moved) in rows {
        if state != "answered" {
            let _ = with_conn(app, |c| {
                c.execute(
                    "UPDATE agent_questions SET state = 'answered', answered_by = 'terminal', answers_json = ?2, answered_at = ?3 WHERE id = ?1 AND state IN ('pending', 'expired')",
                    params![id, response.to_string(), now()],
                )
                .map_err(|e| e.to_string())
            });
            waiters().get_or_insert_with(HashMap::new).remove(&id);
        }
        if moved == 1 {
            if let Some(card_id) = grant.card_id.as_deref() {
                move_for_question(app, card_id, Role::InProgress);
            }
            let _ = with_conn(app, |c| c.execute("UPDATE agent_questions SET moved_task = 2 WHERE id = ?1", params![id]).map_err(|e| e.to_string()));
        }
    }
    changed(app);
}

/// A terminal closed: its open questions are over, and their hooks with it.
pub fn terminal_closed<R: Runtime>(app: &AppHandle<R>, terminal_id: &str) {
    let ids: Vec<String> = with_conn(app, |c| {
        let mut stmt = c.prepare("SELECT id FROM agent_questions WHERE terminal_id = ?1 AND state = 'pending'").map_err(|e| e.to_string())?;
        let rows = stmt.query_map(params![terminal_id], |r| r.get(0)).map_err(|e| e.to_string())?;
        Ok(rows.filter_map(Result::ok).collect())
    })
    .unwrap_or_default();
    if ids.is_empty() {
        return;
    }
    let _ = with_conn(app, |c| c.execute("UPDATE agent_questions SET state = 'cancelled' WHERE terminal_id = ?1 AND state = 'pending'", params![terminal_id]).map_err(|e| e.to_string()));
    let mut guard = waiters();
    let map = guard.get_or_insert_with(HashMap::new);
    for id in ids {
        map.remove(&id);
    }
    drop(guard);
    changed(app);
}

// ---------------------------------------------------------------- commands

#[tauri::command]
pub fn list_agent_questions(db: tauri::State<DbConnection>, pending_only: bool) -> Result<Vec<Question>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    list(&conn, pending_only)
}

#[tauri::command]
pub fn get_agent_question(db: tauri::State<DbConnection>, id: String) -> Result<Question, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    get(&conn, &id)
}

/// The user's answer, from the notification: back to the waiting hook.
#[tauri::command]
pub fn answer_agent_question<R: Runtime>(app: AppHandle<R>, id: String, answers: HashMap<String, String>) -> Result<(), String> {
    let question = with_conn(&app, |c| get(c, &id))?;
    if question.state != "pending" {
        return Err("this question isn't waiting any more: answer it in the agent's terminal".to_string());
    }
    let answers = validate_answers(&question.questions, &answers)?;
    // From another machine (spec 11): nothing waits here; that machine asks
    // for it with `ask_poll`.
    if with_conn(&app, |c| Ok(is_remote(c, &id)))? {
        if !with_conn(&app, |c| mark_answered(c, &id, &answers, "hangar"))? {
            return Err("this question was already answered".to_string());
        }
        changed(&app);
        return Ok(());
    }
    let sender = waiters().get_or_insert_with(HashMap::new).get(&id).cloned();
    let Some(sender) = sender else {
        let _ = with_conn(&app, |c| c.execute("UPDATE agent_questions SET state = 'expired' WHERE id = ?1 AND state = 'pending'", params![id]).map_err(|e| e.to_string()));
        changed(&app);
        return Err("the agent stopped waiting for this answer: answer it in its terminal".to_string());
    };
    if !with_conn(&app, |c| mark_answered(c, &id, &answers, "hangar"))? {
        return Err("this question was already answered".to_string());
    }
    sender.send(answers).map_err(|_| "the agent stopped waiting for this answer: answer it in its terminal".to_string())?;
    changed(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn questions() -> Value {
        json!([{ "question": "Where does the new service go?", "header": "Place", "options": [{ "label": "api", "description": "in api/" }, { "label": "core", "description": "in core/" }], "multiSelect": false }])
    }

    #[test]
    fn answers_must_cover_every_question() {
        let q = questions();
        assert!(validate_answers(&q, &HashMap::new()).is_err());
        let mut a = HashMap::new();
        a.insert("Where does the new service go?".to_string(), " core ".to_string());
        a.insert("Something else".to_string(), "ignored".to_string());
        assert_eq!(validate_answers(&q, &a).unwrap(), json!({ "Where does the new service go?": "core" }));
    }

    #[test]
    fn the_hook_output_is_what_claude_code_takes() {
        let input = json!({ "questions": questions() });
        let out = hook_output(&input, &json!({ "Where does the new service go?": "core" }));
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "allow");
        assert_eq!(out["hookSpecificOutput"]["updatedInput"]["answers"]["Where does the new service go?"], "core");
        assert_eq!(out["hookSpecificOutput"]["updatedInput"]["questions"], questions());
        assert_eq!(describe(&questions()), "Where does the new service go? (api / core)");
    }

    #[test]
    fn a_question_is_answered_once() {
        let conn = super::super::cards::tests::conn();
        record(&conn, "q1", "t1", None, "a1", &questions()).unwrap();
        assert_eq!(list(&conn, true).unwrap().len(), 1);
        assert!(mark_answered(&conn, "q1", &json!({ "x": "y" }), "hangar").unwrap());
        assert!(!mark_answered(&conn, "q1", &json!({ "x": "z" }), "hangar").unwrap(), "only once");
        let q = get(&conn, "q1").unwrap();
        assert_eq!((q.state.as_str(), q.answered_by.as_deref()), ("answered", Some("hangar")));
        assert!(list(&conn, true).unwrap().is_empty());
    }
}
