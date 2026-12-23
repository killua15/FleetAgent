//! The Tauri commands behind the Agents screen and the "agent + directory"
//! picker, and the one function every way of opening an agent goes through.

use super::workplace::{self, Place, PlaceKind, WorkMode};
use super::{Agent, AgentInput, AgentLaunch};
use crate::db::DbConnection;
use crate::terminals::{TargetKind, TerminalInfo, TerminalTarget};
use std::path::Path;
use tauri::{AppHandle, Manager, Runtime, State};

#[tauri::command]
pub fn list_agents(db: State<DbConnection>) -> Result<Vec<Agent>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    super::list(&conn)
}

#[tauri::command]
pub fn save_agent<R: Runtime>(app: AppHandle<R>, db: State<DbConnection>, input: AgentInput) -> Result<Agent, String> {
    let saved = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        super::save(&conn, input)?
    };
    // A new heartbeat interval counts from now (spec 7).
    super::heartbeat::nudge();
    // Its chat topic, made or renamed now.
    crate::chat::replies::topics_now(&app);
    Ok(saved)
}

#[tauri::command]
pub fn delete_agent<R: Runtime>(app: AppHandle<R>, db: State<DbConnection>, id: String) -> Result<(), String> {
    {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        super::delete(&conn, &id)?;
    }
    // Its chat topic, closed.
    crate::chat::replies::topics_now(&app);
    Ok(())
}

/// What a directory is and which modes it allows — what the picker shows
/// before opening. Async because it runs `git`.
#[tauri::command]
pub async fn describe_agent_place<R: Runtime>(app: AppHandle<R>, path: String) -> Result<Place, String> {
    crate::blocking::run_blocking(move || {
        let db = app.state::<DbConnection>();
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        workplace::describe(&conn, &path)
    })
    .await?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn open_agent_terminal<R: Runtime>(
    app: AppHandle<R>,
    agent_id: String,
    path: String,
    mode: WorkMode,
    worktree_name: Option<String>,
    cols: u16,
    rows: u16,
) -> Result<TerminalInfo, String> {
    open_agent(app, agent_id, path, mode, worktree_name, cols, rows).await
}

/// Whether `hangar` is reachable from the user's shells.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleCommand {
    pub installed: bool,
    /// Where the link lives (`~/.local/bin/hangar`).
    pub link_path: String,
    /// What it points at, when it exists.
    pub target: Option<String>,
    /// The link's folder is on the login shell's `PATH`.
    pub on_path: bool,
}

fn link_path() -> Result<std::path::PathBuf, String> {
    let home = crate::app_data::home_dir().ok_or("no home directory")?;
    Ok(Path::new(&home).join(".local").join("bin").join("hangar"))
}

/// The login shell's `PATH` — a GUI app's own is launchd's, not the user's.
fn shell_path_dirs() -> Vec<String> {
    let shell = crate::terminals::user_shell();
    std::process::Command::new(shell)
        .args(["-l", "-c", "printf %s \"$PATH\""])
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).split(':').map(String::from).collect())
        .unwrap_or_default()
}

fn console_status() -> Result<ConsoleCommand, String> {
    let link = link_path()?;
    let target = std::fs::read_link(&link).ok().map(|t| t.to_string_lossy().to_string());
    let dir = link.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
    Ok(ConsoleCommand { installed: target.is_some(), link_path: link.to_string_lossy().to_string(), target, on_path: shell_path_dirs().contains(&dir) })
}

#[tauri::command]
pub async fn console_command_status() -> Result<ConsoleCommand, String> {
    crate::blocking::run_blocking(console_status).await?
}

/// Links `~/.local/bin/hangar` to this very binary, replacing an older link of
/// ours but never a file someone else put there.
#[tauri::command]
pub async fn install_console_command(install: bool) -> Result<ConsoleCommand, String> {
    crate::blocking::run_blocking(move || {
        let link = link_path()?;
        if let Ok(meta) = std::fs::symlink_metadata(&link) {
            if !meta.file_type().is_symlink() {
                return Err(format!("{} already exists and isn't Hangar's link — move it away first", link.display()));
            }
            std::fs::remove_file(&link).map_err(|e| format!("could not replace {}: {e}", link.display()))?;
        }
        if install {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
            if let Some(dir) = link.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(&exe, &link).map_err(|e| format!("could not link {}: {e}", link.display()))?;
        }
        console_status()
    })
    .await?
}

/// A default branch name for an agent's worktree: its slug and the time, so
/// two opens never collide and the branch still says whose it is.
fn worktree_name(agent: &Agent) -> String {
    format!("{}-{}", agent.slug, chrono::Local::now().format("%m%d-%H%M%S"))
}

/// Opens `agent` on `path`, working the way `mode` says. The single entry
/// point for the picker, the palette and the console.
pub(crate) async fn open_agent<R: Runtime>(
    app: AppHandle<R>,
    agent_id: String,
    path: String,
    mode: WorkMode,
    worktree: Option<String>,
    cols: u16,
    rows: u16,
) -> Result<TerminalInfo, String> {
    let (target, launch) = agent_target(app.clone(), agent_id, path, mode, worktree).await?;
    crate::blocking::run_blocking(move || crate::terminals::open_agent_terminal_blocking(app, target, launch, cols, rows)).await?
}

/// The same command an opened terminal would run, for the console to run in
/// place (`hangar agent … --here`).
pub(crate) async fn prepare_agent<R: Runtime>(app: AppHandle<R>, agent_id: String, path: String, mode: WorkMode) -> Result<crate::terminals::PreparedLaunch, String> {
    let (target, launch) = agent_target(app.clone(), agent_id, path, mode, None).await?;
    let account_id = launch.account_id()?;
    crate::blocking::run_blocking(move || {
        crate::terminals::prepare_launch(&app, &target, Some(account_id), Some(crate::terminals::InitCommand::Start), None, None, false, Some(&launch))
    })
    .await?
}

/// Where the agent's terminal opens, cutting a worktree first when asked.
async fn agent_target<R: Runtime>(
    app: AppHandle<R>,
    agent_id: String,
    path: String,
    mode: WorkMode,
    worktree: Option<String>,
) -> Result<(TerminalTarget, AgentLaunch), String> {
    let (agent, place) = {
        let app = app.clone();
        crate::blocking::run_blocking(move || -> Result<(Agent, Place), String> {
            let db = app.state::<DbConnection>();
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            Ok((super::get(&conn, &agent_id)?, workplace::describe(&conn, &path)?))
        })
        .await??
    };
    if !place.modes.contains(&mode) {
        return Err(match mode {
            WorkMode::Worktree => format!("{} isn't in a Hangar project with git, so there is no worktree to cut. Add it as a project first.", place.path),
            _ => format!("{mode:?} is not available in {}", place.path),
        });
    }
    if agent.is_chief() {
        return Err(format!("'{}' is your chief: it opens in its own session (Agents › Jefe, or `hangar agent {}`)", agent.name, agent.slug));
    }
    let launch = AgentLaunch { agent, read_only: mode == WorkMode::Read, card: None, desk: None, remote: None };
    let account_id = launch.account_id()?;

    let target = match mode {
        WorkMode::Worktree => {
            let project_id = place.project_id.clone().ok_or("a worktree needs a project")?;
            let name = worktree.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| worktree_name(&launch.agent));
            let session = crate::commands::sessions::create_worktree_for_project(app.clone(), project_id, name, account_id, None, None).await?;
            // Opened at the same spot of the new checkout: an agent asked for
            // `apps/web` of a monorepo works in `apps/web` of its worktree.
            match (place.relative.as_deref().filter(|r| !r.is_empty()), session.worktree_path.as_deref()) {
                (Some(rel), Some(root)) => TerminalTarget { kind: TargetKind::Directory, id: Path::new(root).join(rel).to_string_lossy().to_string() },
                _ => TerminalTarget { kind: TargetKind::Session, id: session.id },
            }
        }
        _ => match (&place.project_id, &place.project_path) {
            // The project's own checkout keeps its project target, so the
            // panel groups with the others on that project.
            (Some(id), Some(project_path)) if place.kind == PlaceKind::Project && same_dir(project_path, &place.path) => {
                TerminalTarget { kind: TargetKind::Project, id: id.clone() }
            }
            _ => TerminalTarget { kind: TargetKind::Directory, id: place.path.clone() },
        },
    };
    Ok((target, launch))
}

fn same_dir(a: &str, b: &str) -> bool {
    let canon = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| Path::new(p).to_path_buf());
    canon(a) == canon(b)
}

/// Writes the instructions an agent's terminal reads: the user's preferences
/// for that project, then the agent's role. One file per agent and project,
/// in Hangar's data directory — never in the repo.
pub(crate) fn write_instructions(
    root: &Path,
    agent_id: &str,
    project_id: Option<&str>,
    base: Option<&crate::commands::preferences::ResolvedInstructions>,
    role: &str,
) -> Result<crate::commands::preferences::ResolvedInstructions, String> {
    let mut text = match base {
        Some(base) => std::fs::read_to_string(&base.file).unwrap_or_default(),
        None => String::new(),
    };
    if !text.trim().is_empty() {
        text.push_str("\n\n---\n\n");
    }
    text.push_str(role);
    let dir = root.join("agent-instructions");
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let file = dir.join(format!("agent-{agent_id}-{}.md", project_id.unwrap_or("global")));
    std::fs::write(&file, text).map_err(|e| format!("could not write {}: {e}", file.display()))?;
    Ok(crate::commands::preferences::ResolvedInstructions { file, inline: base.map(|b| b.inline.clone()).unwrap_or_default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_goes_after_the_preferences_in_a_file_of_its_own() {
        let root = std::env::temp_dir().join(format!("hangar-agent-instr-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let prefs = root.join("prefs.md");
        std::fs::write(&prefs, "# prefs").unwrap();
        let base = crate::commands::preferences::ResolvedInstructions { file: prefs.clone(), inline: "inline".to_string() };
        let out = write_instructions(&root, "a1", Some("p1"), Some(&base), "# Your role").unwrap();
        assert_eq!(std::fs::read_to_string(&out.file).unwrap(), "# prefs\n\n---\n\n# Your role");
        assert_ne!(out.file, prefs, "the project's own file is shared and must stay untouched");
        assert_eq!(std::fs::read_to_string(&prefs).unwrap(), "# prefs");
        let alone = write_instructions(&root, "a1", None, None, "# Your role").unwrap();
        assert_eq!(std::fs::read_to_string(&alone.file).unwrap(), "# Your role");
        assert!(alone.file.ends_with("agent-a1-global.md"));
    }
}
