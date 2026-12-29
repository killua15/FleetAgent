//! Spec 14: the one inbox, and the commands of the Autonomía panel.
//!
//! Everything that waits for the user, from every agent, in one place:
//! permissions asked through a channel, questions (`AskUserQuestion`),
//! proposals of the toolbox and the chief's splits. Each is answered once,
//! here, in a chat or by voice — the first answer wins and the others close
//! (`chat::replies::settled`).

use super::autonomy::{self, Autonomy, Logged, Party};
use super::routing::{self, Event, Route, RouteInput, Triage};
use crate::db::DbConnection;
use rusqlite::Connection;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inbox {
    pub permissions: Vec<super::channel::PendingPermission>,
    pub questions: usize,
    pub proposals: usize,
    pub assignments: usize,
    pub paused: bool,
}

fn count(conn: &Connection, sql: &str) -> usize {
    conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0).max(0) as usize
}

pub fn inbox(conn: &Connection) -> Inbox {
    Inbox {
        permissions: super::channel::pending_permissions(),
        questions: count(conn, "SELECT COUNT(*) FROM agent_questions WHERE state = 'pending'"),
        proposals: count(conn, "SELECT COUNT(*) FROM agent_actions WHERE state = 'proposed'"),
        assignments: count(conn, "SELECT COUNT(*) FROM chief_proposals WHERE state = 'proposed'"),
        paused: autonomy::load(conn).paused,
    }
}

fn lock<'a>(db: &'a State<DbConnection>) -> Result<std::sync::MutexGuard<'a, Connection>, String> {
    db.0.lock().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn agent_inbox(db: State<DbConnection>) -> Result<Inbox, String> {
    Ok(inbox(&*lock(&db)?))
}

#[tauri::command]
pub fn autonomy_settings(db: State<DbConnection>) -> Result<Autonomy, String> {
    Ok(autonomy::load(&*lock(&db)?))
}

#[tauri::command]
pub fn save_autonomy_settings<R: Runtime>(app: AppHandle<R>, db: State<DbConnection>, settings: Autonomy) -> Result<Autonomy, String> {
    let saved = autonomy::save(&*lock(&db)?, &settings)?;
    let _ = app.emit("autonomy-changed", &saved);
    Ok(saved)
}

/// «Parar todo», and back.
#[tauri::command]
pub fn set_autonomy_paused<R: Runtime>(app: AppHandle<R>, db: State<DbConnection>, paused: bool) -> Result<Autonomy, String> {
    let conn = lock(&db)?;
    autonomy::set_paused(&conn, paused)?;
    let now = autonomy::load(&conn);
    drop(conn);
    let _ = app.emit("autonomy-changed", &now);
    crate::notifications::record(
        &app,
        crate::notifications::kind::AGENT,
        |_| true,
        if paused { "Agentes parados" } else { "Agentes en marcha" },
        if paused { "Ningún agente actúa solo: lo que iban a hacer queda como propuesta." } else { "Vuelven a actuar según sus fichas." },
        crate::notifications::Target::new("agents", "autonomy"),
    );
    Ok(now)
}

#[tauri::command]
pub fn agent_conversation(db: State<DbConnection>, agent_id: String) -> Result<Vec<Logged>, String> {
    autonomy::conversation(&*lock(&db)?, &agent_id, 200)
}

#[tauri::command]
pub fn agent_timeline(db: State<DbConnection>) -> Result<Vec<Logged>, String> {
    autonomy::timeline(&*lock(&db)?, 200)
}

/// The user writes to an agent from its conversation in Hangar: it wakes,
/// or Hangar opens its desk.
#[tauri::command]
pub async fn send_to_agent<R: Runtime>(app: AppHandle<R>, agent_id: String, text: String) -> Result<String, String> {
    crate::blocking::run_blocking(move || {
        let agent = {
            let db = app.state::<DbConnection>();
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            super::get(&conn, &agent_id)?
        };
        // What it answers now answers you: it may go to the chat, quietly
        // while you're at the Mac.
        crate::chat::dispatch::spoke(&agent.id, false);
        super::channel::message_agent(&app, &Party::user(), &agent, None, &text)
    })
    .await?
}

#[tauri::command]
pub fn list_agent_routes(db: State<DbConnection>) -> Result<Vec<Route>, String> {
    routing::routes(&*lock(&db)?)
}

#[tauri::command]
pub fn save_agent_route(db: State<DbConnection>, input: RouteInput) -> Result<Route, String> {
    routing::save_route(&*lock(&db)?, input, "user")
}

#[tauri::command]
pub fn delete_agent_route(db: State<DbConnection>, id: String) -> Result<(), String> {
    routing::delete_route(&*lock(&db)?, &id)
}

/// «📌 Siempre así» on one of the chief's proposals.
#[tauri::command]
pub fn learn_agent_route(db: State<DbConnection>, proposal_id: String) -> Result<Route, String> {
    routing::learn(&*lock(&db)?, &proposal_id)
}

#[tauri::command]
pub fn agent_events(db: State<DbConnection>) -> Result<Vec<Event>, String> {
    routing::events(&*lock(&db)?, 100)
}

#[derive(Debug, Clone, Serialize)]
pub struct EventKind {
    pub id: &'static str,
    pub label: &'static str,
}

#[tauri::command]
pub fn agent_event_kinds() -> Vec<EventKind> {
    routing::EVENT_KINDS.iter().map(|(id, label)| EventKind { id, label }).collect()
}

/// A round now, whatever the time.
#[tauri::command]
pub async fn run_chief_round<R: Runtime>(app: AppHandle<R>) -> Result<Triage, String> {
    crate::blocking::run_blocking(move || routing::round(&app, &chrono::Local::now().format("%H:%M").to_string())).await?
}
