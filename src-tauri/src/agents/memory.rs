//! An agent's memory (spec 3), in six layers from the most general to the most
//! concrete: you, the team, the project, the feature, the task, the agent.
//!
//! The project's memory already exists — it is the team's documentation — so
//! Hangar reads it and never keeps a parallel copy that drifts. What Hangar
//! stores here is only what has no other home:
//!
//! - the agent's own working notes (layer 6), which it writes freely and you
//!   can delete;
//! - the decisions it *proposes* for the documentation — never written there
//!   by it, only shown to you in the notifications;
//! - which document fills each documentation role in a project (`roles`).

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

/// The longest note an agent may save.
pub const NOTE_MAX: usize = 1_000;
/// How many notes an agent keeps per scope (general, or one project).
pub const NOTES_PER_SCOPE: i64 = 50;
/// The most a proposed decision may say.
pub const DECISION_MAX: usize = 4_000;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: String,
    pub agent_id: String,
    /// `None`: a general note, for every project.
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub text: String,
    pub updated_at: String,
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Saves a note. Refused when it's empty, too long or the scope is full — the
/// agent is told to forget an old one instead of silently losing it.
pub fn remember(conn: &Connection, agent_id: &str, project_id: Option<&str>, text: &str) -> Result<Note, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("a note needs some text".to_string());
    }
    if text.chars().count() > NOTE_MAX {
        return Err(format!("a note holds up to {NOTE_MAX} characters: keep the gist and link the source"));
    }
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM agent_notes WHERE agent_id = ?1 AND project_id IS ?2", params![agent_id, project_id], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if count >= NOTES_PER_SCOPE {
        return Err(format!("you already keep {NOTES_PER_SCOPE} notes here: forget one that no longer helps (forget_note) first"));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let at = now();
    conn.execute(
        "INSERT INTO agent_notes (id, agent_id, project_id, text, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        params![id, agent_id, project_id, text, at],
    )
    .map_err(|e| e.to_string())?;
    Ok(notes(conn, agent_id)?.into_iter().find(|n| n.id == id).expect("just inserted"))
}

/// Every note of an agent, project ones first, newest first.
pub fn notes(conn: &Connection, agent_id: &str) -> Result<Vec<Note>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT n.id, n.agent_id, n.project_id, p.name, n.text, n.updated_at FROM agent_notes n
             LEFT JOIN projects p ON p.id = n.project_id WHERE n.agent_id = ?1
             ORDER BY n.project_id IS NULL, n.updated_at DESC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![agent_id], |r| {
            Ok(Note { id: r.get(0)?, agent_id: r.get(1)?, project_id: r.get(2)?, project_name: r.get(3)?, text: r.get(4)?, updated_at: r.get(5)? })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/// The notes an agent gets in `project`: that project's, then the general ones.
pub fn notes_for(conn: &Connection, agent_id: &str, project_id: Option<&str>) -> Result<Vec<Note>, String> {
    Ok(notes(conn, agent_id)?.into_iter().filter(|n| n.project_id.is_none() || n.project_id.as_deref() == project_id).collect())
}

/// Deletes one note. `agent_id` keeps an agent to its own.
pub fn forget(conn: &Connection, agent_id: Option<&str>, note_id: &str) -> Result<(), String> {
    let changed = match agent_id {
        Some(agent) => conn.execute("DELETE FROM agent_notes WHERE id = ?1 AND agent_id = ?2", params![note_id, agent]),
        None => conn.execute("DELETE FROM agent_notes WHERE id = ?1", params![note_id]),
    }
    .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err(format!("no note {note_id}"));
    }
    Ok(())
}

/// A decision an agent proposes for the documentation.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub id: String,
    pub agent_name: String,
    pub project_id: Option<String>,
    pub text: String,
    pub location: String,
    pub state: String,
}

/// Stores a proposal. Nothing is written anywhere else.
pub fn propose(conn: &Connection, agent_id: &str, agent_name: &str, project_id: Option<&str>, text: &str, location: &str) -> Result<Decision, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("say what was decided".to_string());
    }
    if text.chars().count() > DECISION_MAX {
        return Err(format!("keep the proposal under {DECISION_MAX} characters"));
    }
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO proposed_decisions (id, agent_id, agent_name, project_id, text, location, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id, agent_id, agent_name, project_id, text, location.trim(), now()],
    )
    .map_err(|e| e.to_string())?;
    Ok(Decision { id, agent_name: agent_name.to_string(), project_id: project_id.map(str::to_string), text: text.to_string(), location: location.trim().to_string(), state: "new".to_string() })
}

/// Marks a proposal copied or discarded.
pub fn resolve_decision(conn: &Connection, id: &str, state: &str) -> Result<(), String> {
    if !matches!(state, "copied" | "discarded") {
        return Err(format!("'{state}' is not a state for a proposal"));
    }
    conn.execute("UPDATE proposed_decisions SET state = ?2 WHERE id = ?1", params![id, state]).map_err(|e| e.to_string())?;
    Ok(())
}

/// The notification body for a proposal: the text ready to paste, then where.
pub fn decision_body(text: &str, location: &str) -> String {
    if location.trim().is_empty() {
        text.trim().to_string()
    } else {
        format!("{}\n\n→ {}", text.trim(), location.trim())
    }
}

/// The documentation roles a project can fill (`memory_roles.role`).
pub const ROLES: &[&str] = &["team_rules", "vocabulary", "feature_context", "tasks", "open_decisions"];

/// How one role is filled: a document, a collection, a pattern of folders, a
/// path in the repo, or a free reference the agent reads with its docs tools.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RoleEntry {
    #[serde(default)]
    pub id: Option<String>,
    pub role: String,
    /// The knowledge source, or `None` for the repo.
    pub source_id: Option<String>,
    /// `doc` | `collection` | `pattern` | `path` | `ref`.
    pub kind: String,
    pub value: String,
    #[serde(default)]
    pub label: String,
}

pub fn validate_entry(entry: &RoleEntry) -> Result<(), String> {
    if !ROLES.contains(&entry.role.as_str()) {
        return Err(format!("'{}' is not a documentation role", entry.role));
    }
    if !matches!(entry.kind.as_str(), "doc" | "collection" | "pattern" | "path" | "ref") {
        return Err(format!("'{}' is not a kind of entry", entry.kind));
    }
    if entry.value.trim().is_empty() {
        return Err("the entry needs a value".to_string());
    }
    if entry.kind == "path" && (entry.value.starts_with('/') || entry.value.split('/').any(|p| p == "..")) {
        return Err("a repo path is relative to the repository and stays inside it".to_string());
    }
    if entry.kind == "path" && entry.source_id.is_some() {
        return Err("a path belongs to the repo, not to a docs source".to_string());
    }
    Ok(())
}

/// A project's roles.
pub fn roles(conn: &Connection, project_id: &str) -> Result<Vec<RoleEntry>, String> {
    let mut stmt = conn
        .prepare("SELECT id, role, source_id, kind, value, label FROM memory_roles WHERE project_id = ?1 ORDER BY role, created_at")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![project_id], |r| {
            Ok(RoleEntry { id: r.get(0)?, role: r.get(1)?, source_id: r.get(2)?, kind: r.get(3)?, value: r.get(4)?, label: r.get(5)? })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/// Replaces a project's roles with `entries`, as confirmed by the user.
pub fn save_roles(conn: &Connection, project_id: &str, entries: &[RoleEntry]) -> Result<Vec<RoleEntry>, String> {
    for entry in entries {
        validate_entry(entry)?;
    }
    conn.execute("DELETE FROM memory_roles WHERE project_id = ?1", params![project_id]).map_err(|e| e.to_string())?;
    let at = now();
    for entry in entries {
        conn.execute(
            "INSERT INTO memory_roles (id, project_id, role, source_id, kind, value, label, confirmed, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8)",
            params![uuid::Uuid::new_v4().to_string(), project_id, entry.role, entry.source_id, entry.kind, entry.value.trim(), entry.label.trim(), at],
        )
        .map_err(|e| e.to_string())?;
    }
    roles(conn, project_id)
}

// ---------------------------------------------------------------- commands

use crate::db::DbConnection;
use tauri::{AppHandle, Manager, Runtime, State};

#[tauri::command]
pub fn list_agent_notes(db: State<DbConnection>, agent_id: String) -> Result<Vec<Note>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    notes(&conn, &agent_id)
}

#[tauri::command]
pub fn delete_agent_note(db: State<DbConnection>, note_id: String) -> Result<(), String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    forget(&conn, None, &note_id)
}

#[tauri::command]
pub fn resolve_proposed_decision(db: State<DbConnection>, id: String, state: String) -> Result<(), String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    resolve_decision(&conn, &id, &state)
}

/// A docs source, as the memory settings list it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceChoice {
    pub id: String,
    pub label: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySettings {
    pub roles: Vec<RoleEntry>,
    pub sources: Vec<SourceChoice>,
    pub budget: usize,
}

fn project_path(conn: &Connection, project_id: &str) -> Option<std::path::PathBuf> {
    conn.query_row("SELECT path FROM projects WHERE id = ?1", params![project_id], |r| r.get::<_, String>(0)).ok().map(std::path::PathBuf::from)
}

#[tauri::command]
pub fn get_memory_settings(db: State<DbConnection>, project_id: String) -> Result<MemorySettings, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    let sources = super::recall::sources_for_project(&conn, &project_id)
        .into_iter()
        .map(|s| SourceChoice { id: s.id, label: s.label, kind: s.kind })
        .collect();
    Ok(MemorySettings { roles: roles(&conn, &project_id)?, sources, budget: super::recall::BUDGET })
}

#[tauri::command]
pub fn save_memory_roles(db: State<DbConnection>, project_id: String, entries: Vec<RoleEntry>) -> Result<Vec<RoleEntry>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    save_roles(&conn, &project_id, &entries)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleProposal {
    pub entries: Vec<RoleEntry>,
    pub notes: Vec<String>,
}

/// Hangar's suggestion for the project's roles, from the names in its repo
/// and docs sources. Nothing is saved.
#[tauri::command]
pub async fn propose_memory_roles<R: Runtime>(app: AppHandle<R>, project_id: String) -> Result<RoleProposal, String> {
    crate::blocking::run_blocking(move || {
        let (repo, sources) = {
            let db = app.state::<DbConnection>();
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            (project_path(&conn, &project_id), super::recall::sources_for_project(&conn, &project_id))
        };
        let (entries, notes) = super::recall::propose(repo.as_deref(), &sources, &super::recall::OutlineReader);
        Ok(RoleProposal { entries, notes })
    })
    .await?
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryPreview {
    pub text: String,
    pub chars: usize,
    pub budget: usize,
    pub over_budget: Vec<String>,
    pub loaded: Vec<String>,
}

/// What an agent opened in this project would get, for `entries` (the
/// roles being edited, saved or not). No agent's notes.
#[tauri::command]
pub async fn preview_memory<R: Runtime>(app: AppHandle<R>, project_id: String, entries: Vec<RoleEntry>) -> Result<MemoryPreview, String> {
    crate::blocking::run_blocking(move || {
        for entry in &entries {
            validate_entry(entry)?;
        }
        let db = app.state::<DbConnection>();
        let inputs = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            super::recall::Inputs {
                project_id: Some(project_id.clone()),
                repo: project_path(&conn, &project_id),
                roles: entries,
                sources: super::recall::sources(&conn),
                notes: Vec::new(),
                card: None,
            }
        };
        let recall = super::recall::compose(&inputs, &super::recall::OutlineReader, Some(&*db as &dyn super::recall::Store));
        Ok(MemoryPreview {
            text: recall.text,
            chars: recall.chars,
            budget: super::recall::BUDGET,
            over_budget: recall.over_budget,
            loaded: recall.loads.into_iter().map(|l| l.title).collect(),
        })
    })
    .await?
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE accounts (id TEXT PRIMARY KEY);
             CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT, path TEXT);
             INSERT INTO projects VALUES ('p1', 'TMS', '/repo');",
        )
        .unwrap();
        conn.execute_batch(crate::db::AGENTS_DDL).unwrap();
        conn.execute_batch(crate::db::AGENT_MEMORY_DDL).unwrap();
        conn.execute("INSERT INTO agents (id, slug, name, color, created_at, updated_at) VALUES ('a1', 'dev', 'Dev', '#fff', 'x', 'x')", []).unwrap();
        conn
    }

    #[test]
    fn notes_are_scoped_capped_and_the_agents_own() {
        let conn = conn();
        remember(&conn, "a1", None, "Prefer small commits").unwrap();
        let n = remember(&conn, "a1", Some("p1"), "Route tests need the seed").unwrap();
        assert!(remember(&conn, "a1", None, "  ").is_err());
        assert!(remember(&conn, "a1", None, &"x".repeat(NOTE_MAX + 1)).is_err());
        let all = notes(&conn, "a1").unwrap();
        assert_eq!(all[0].project_name.as_deref(), Some("TMS"), "project notes first");
        assert_eq!(notes_for(&conn, "a1", Some("p1")).unwrap().len(), 2);
        assert_eq!(notes_for(&conn, "a1", Some("other")).unwrap().len(), 1, "another project sees only the general note");
        assert!(forget(&conn, Some("someone-else"), &n.id).is_err());
        forget(&conn, Some("a1"), &n.id).unwrap();
        for i in 0..(NOTES_PER_SCOPE - 1) {
            remember(&conn, "a1", None, &format!("note {i}")).unwrap();
        }
        assert!(remember(&conn, "a1", None, "one too many").unwrap_err().contains("forget"));
    }

    #[test]
    fn decisions_are_only_proposed() {
        let conn = conn();
        let d = propose(&conn, "a1", "Dev", Some("p1"), "Routes are cached 5 min", "FT-0003 › REVIEW › Resposta").unwrap();
        assert_eq!(d.state, "new");
        resolve_decision(&conn, &d.id, "copied").unwrap();
        assert!(resolve_decision(&conn, &d.id, "merged").is_err());
        assert_eq!(decision_body("A", "B"), "A\n\n→ B");
        assert_eq!(decision_body("A", " "), "A");
    }

    #[test]
    fn roles_are_checked_and_replaced() {
        let conn = conn();
        let entry = |role: &str, kind: &str, value: &str| RoleEntry { id: None, role: role.into(), source_id: None, kind: kind.into(), value: value.into(), label: String::new() };
        assert!(save_roles(&conn, "p1", &[entry("prd", "doc", "x")]).is_err());
        assert!(save_roles(&conn, "p1", &[entry("team_rules", "path", "../secrets")]).is_err());
        assert!(save_roles(&conn, "p1", &[entry("team_rules", "path", "/etc/passwd")]).is_err());
        let saved = save_roles(&conn, "p1", &[entry("team_rules", "path", "CONTRIBUTING.md"), entry("vocabulary", "path", "GLOSSARY.md")]).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(save_roles(&conn, "p1", &[entry("vocabulary", "path", "docs/CONTEXT.md")]).unwrap().len(), 1, "a save replaces");
    }
}
