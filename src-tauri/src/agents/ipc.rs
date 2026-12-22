//! The local channel the console uses to reach a running Hangar.
//!
//! A Unix socket in Hangar's data directory, one JSON line each way. Local
//! only and owned by the user (the directory is theirs, the socket is created
//! `0600`): anyone who can reach it can already read the database next to it.
//!
//! Why not the single-instance plugin: on macOS Hangar doesn't use it
//! (LaunchServices already keeps one copy of an `.app`), so the console's
//! arguments have nowhere to go. And a console that only *asks* Hangar to open
//! a terminal still needs an answer back — which terminal, or why not.

use super::workplace::WorkMode;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Runtime};

pub const SOCKET_FILE: &str = "agents.sock";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Request {
    /// Open the agent as a terminal inside Hangar and bring it forward.
    Open { slug: String, path: String, mode: WorkMode },
    /// Build the agent's command for the console to run itself (`--here`).
    Prepare { slug: String, path: String, mode: WorkMode },
    /// Prove the agent's walls without spending quota (`super::check`).
    Check { slug: String },
    /// Open the agent's desk for the project `path` belongs to (`super::desk`).
    Desk { slug: String, path: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    pub ok: bool,
    pub error: Option<String>,
    /// `Open`: the panel's title.
    pub title: Option<String>,
    /// `Prepare`: where to run and what.
    pub cwd: Option<String>,
    pub script: Option<String>,
    pub env: Vec<(String, String)>,
    /// `Check`: the verdicts.
    #[serde(default)]
    pub report: Option<super::check::CheckReport>,
}

impl Response {
    fn failed(error: String) -> Self {
        Response { ok: false, error: Some(error), ..Default::default() }
    }
}

pub fn socket_path(root: &Path) -> PathBuf {
    root.join(SOCKET_FILE)
}

/// Starts listening, once, for the lifetime of the app. Best-effort: without
/// it the console can't reach Hangar, and everything else works as before.
#[cfg(unix)]
pub fn serve<R: Runtime>(app: AppHandle<R>) {
    use std::os::unix::net::{UnixListener, UnixStream};
    let Ok(root) = crate::app_data::root(&app) else { return };
    let path = socket_path(&root);
    // Another Hangar (an installed one next to a dev build) already answers:
    // leave it be rather than stealing its console.
    if UnixStream::connect(&path).is_ok() {
        log::info!("agents console: another Hangar already listens on {}", path.display());
        return;
    }
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(e) => {
            log::warn!("agents console: could not listen on {}: {e}", path.display());
            return;
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let app = app.clone();
            std::thread::spawn(move || handle(app, stream));
        }
    });
}

#[cfg(not(unix))]
pub fn serve<R: Runtime>(_app: AppHandle<R>) {}

#[cfg(unix)]
fn handle<R: Runtime>(app: AppHandle<R>, stream: std::os::unix::net::UnixStream) {
    let mut line = String::new();
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let response = match serde_json::from_str::<Request>(&line) {
        Ok(request) => tauri::async_runtime::block_on(answer(app, request)).unwrap_or_else(Response::failed),
        Err(e) => Response::failed(format!("could not read the request: {e}")),
    };
    let mut writer = stream;
    if let Ok(text) = serde_json::to_string(&response) {
        let _ = writer.write_all(format!("{text}\n").as_bytes());
    }
}

async fn answer<R: Runtime>(app: AppHandle<R>, request: Request) -> Result<Response, String> {
    match request {
        Request::Open { slug, path, mode } => {
            let agent_id = agent_id(&app, &slug)?;
            // The chief (spec 12) opens its own session, wherever it was typed.
            let info = if is_chief(&app, &agent_id)? {
                if mode != WorkMode::Read {
                    return Err("the chief edits nothing: it takes no --edit or --worktree".to_string());
                }
                let app2 = app.clone();
                crate::blocking::run_blocking(move || super::chief::open(&app2, 100, 30)).await??
            } else {
                super::commands::open_agent(app.clone(), agent_id, path, mode, None, 80, 24).await?
            };
            // The grid adds it, and the window comes forward on that panel.
            let _ = app.emit("terminal-opened", &info);
            let _ = app.emit("tray-navigate", serde_json::json!({ "screen": "terminals", "params": { "focusTerminalId": info.id } }));
            crate::tray::show_main(&app);
            Ok(Response { ok: true, title: Some(info.title), ..Default::default() })
        }
        Request::Prepare { slug, path, mode } => {
            let agent_id = agent_id(&app, &slug)?;
            if is_chief(&app, &agent_id)? {
                return Err("the chief runs inside Hangar, with its tools: drop --here".to_string());
            }
            let prepared = super::commands::prepare_agent(app, agent_id, path, mode).await?;
            Ok(Response {
                ok: true,
                cwd: Some(prepared.cwd),
                script: prepared.init_line.map(|l| l.trim_end().to_string()),
                env: prepared.account_vars,
                ..Default::default()
            })
        }
        Request::Desk { slug, path } => {
            let agent_id = agent_id(&app, &slug)?;
            let project_id = {
                use tauri::Manager;
                let db = app.state::<crate::db::DbConnection>();
                let conn = db.0.lock().map_err(|e| e.to_string())?;
                super::workplace::project_of(&conn, Path::new(&path))?.ok_or_else(|| format!("{path} isn't inside a project of Hangar: a desk is per project"))?
            };
            let app2 = app.clone();
            let info = crate::blocking::run_blocking(move || super::desk::open(&app2, &agent_id, &project_id, 100, 30)).await??;
            let _ = app.emit("terminal-opened", &info);
            let _ = app.emit("tray-navigate", serde_json::json!({ "screen": "terminals", "params": { "focusTerminalId": info.id } }));
            crate::tray::show_main(&app);
            Ok(Response { ok: true, title: Some(info.title), ..Default::default() })
        }
        Request::Check { slug } => {
            let agent_id = agent_id(&app, &slug)?;
            let report = super::check::check_agent(app, agent_id).await?;
            Ok(Response { ok: true, report: Some(report), ..Default::default() })
        }
    }
}

fn is_chief<R: Runtime>(app: &AppHandle<R>, agent_id: &str) -> Result<bool, String> {
    use tauri::Manager;
    let db = app.state::<crate::db::DbConnection>();
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    Ok(super::get(&conn, agent_id)?.is_chief())
}

fn agent_id<R: Runtime>(app: &AppHandle<R>, slug: &str) -> Result<String, String> {
    use tauri::Manager;
    let db = app.state::<crate::db::DbConnection>();
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    super::by_slug(&conn, slug)?.map(|a| a.id).ok_or_else(|| format!("there is no agent called '{slug}' — `hangar agents` lists them"))
}

/// The console side: send one request and wait for the answer.
#[cfg(unix)]
pub fn call(root: &Path, request: &Request, timeout: std::time::Duration) -> Result<Response, String> {
    let mut stream = std::os::unix::net::UnixStream::connect(socket_path(root)).map_err(|e| format!("Hangar is not answering: {e}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let text = serde_json::to_string(request).map_err(|e| e.to_string())?;
    stream.write_all(format!("{text}\n").as_bytes()).map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).map_err(|e| format!("Hangar did not answer: {e}"))?;
    serde_json::from_str(&line).map_err(|e| format!("could not read Hangar's answer: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_travel_as_one_tagged_line() {
        let req = Request::Open { slug: "dev-tms".into(), path: "/tmp".into(), mode: WorkMode::Read };
        let text = serde_json::to_string(&req).unwrap();
        assert_eq!(text, r#"{"op":"open","slug":"dev-tms","path":"/tmp","mode":"read"}"#);
        assert_eq!(serde_json::from_str::<Request>(&text).unwrap(), req);
    }
}
