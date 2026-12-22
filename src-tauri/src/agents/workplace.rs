//! Where an agent works, decided from what the chosen directory turns out to
//! be. Any directory is allowed — a Hangar project, a repo Hangar never saw, a
//! subfolder of a monorepo, a plain folder — and what the agent may do there
//! follows from which one it is.

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What a directory is, as far as opening an agent in it is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaceKind {
    /// The root of a Hangar project (or of one of its session worktrees).
    Project,
    /// The root of a git repo Hangar has no project for.
    Repo,
    /// Somewhere inside a repo, below its root.
    Subdir,
    /// No git at all: nothing to branch, nothing to undo with.
    Plain,
}

/// How the agent works in it. Read-only (plan mode) is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WorkMode {
    #[default]
    Read,
    Edit,
    Worktree,
}

/// The answer the pickers and the console show before opening.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub path: String,
    pub kind: PlaceKind,
    /// The Hangar project the directory belongs to, when there is one: its
    /// instructions, skills and wiki come with it.
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    /// The project's own checkout, when `project_id` is set.
    pub project_path: Option<String>,
    /// The git top level, for anything inside a repo.
    pub repo_root: Option<String>,
    /// Where the directory sits below the project's checkout ("" at its root),
    /// so a new worktree can open at the same spot.
    pub relative: Option<String>,
    /// The modes that make sense here, in the order the picker offers them.
    pub modes: Vec<WorkMode>,
    /// Editing has no worktree or git to fall back on, so the UI asks first.
    pub edit_needs_confirmation: bool,
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn git_top_level(dir: &Path) -> Option<PathBuf> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(["rev-parse", "--show-toplevel"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let top = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!top.is_empty()).then(|| canonical(Path::new(&top)))
}

/// The deepest known checkout containing `dir`: a project's path or a
/// session's worktree, with the project it belongs to.
fn owning_project(conn: &Connection, dir: &Path) -> Result<Option<(String, String, PathBuf)>, String> {
    let mut candidates: Vec<(String, String, PathBuf)> = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT id, name, path FROM projects").map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
            .map_err(|e| e.to_string())?;
        for row in rows.flatten() {
            candidates.push((row.0, row.1, canonical(Path::new(&row.2))));
        }
    }
    {
        let mut stmt = conn
            .prepare("SELECT s.project_id, p.name, s.worktree_path FROM sessions s JOIN projects p ON p.id = s.project_id WHERE s.worktree_path IS NOT NULL")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
            .map_err(|e| e.to_string())?;
        for row in rows.flatten() {
            candidates.push((row.0, row.1, canonical(Path::new(&row.2))));
        }
    }
    Ok(candidates
        .into_iter()
        .filter(|(_, _, root)| dir.starts_with(root))
        .max_by_key(|(_, _, root)| root.components().count()))
}

/// The project `dir` belongs to (its checkout or one of its worktrees).
pub fn project_of(conn: &Connection, dir: &Path) -> Result<Option<String>, String> {
    Ok(owning_project(conn, &canonical(dir))?.map(|(id, _, _)| id))
}

/// Classifies `path` for opening an agent in it.
pub fn describe(conn: &Connection, path: &str) -> Result<Place, String> {
    let dir = canonical(Path::new(path));
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    let repo_root = git_top_level(&dir);
    let project = owning_project(conn, &dir)?;
    let display = |p: &Path| p.to_string_lossy().to_string();

    let (kind, relative) = match (&project, &repo_root) {
        (Some((_, _, root)), _) if *root == dir => (PlaceKind::Project, Some(String::new())),
        (Some((_, _, root)), _) => (PlaceKind::Subdir, dir.strip_prefix(root).ok().map(display)),
        (None, Some(top)) if *top == dir => (PlaceKind::Repo, None),
        (None, Some(_)) => (PlaceKind::Subdir, None),
        (None, None) => (PlaceKind::Plain, None),
    };
    // A worktree needs a project to hang its session on, and a repo to cut.
    let can_worktree = project.is_some() && repo_root.is_some();
    let mut modes = vec![WorkMode::Read, WorkMode::Edit];
    if can_worktree {
        modes.push(WorkMode::Worktree);
    }
    // The project's own checkout, not a worktree that happened to match: a new
    // worktree is always cut from the project.
    let project_path = match &project {
        Some((id, _, _)) => conn.query_row("SELECT path FROM projects WHERE id = ?1", params![id], |r| r.get::<_, String>(0)).ok(),
        None => None,
    };
    Ok(Place {
        path: display(&dir),
        kind,
        project_name: project.as_ref().map(|p| p.1.clone()),
        project_id: project.map(|p| p.0),
        project_path,
        repo_root: repo_root.as_deref().map(display),
        relative,
        modes,
        edit_needs_confirmation: kind == PlaceKind::Plain,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hangar-workplace-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        canonical(&dir)
    }

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE projects (id TEXT PRIMARY KEY, name TEXT, path TEXT);
             CREATE TABLE sessions (id TEXT PRIMARY KEY, project_id TEXT, worktree_path TEXT);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn classifies_every_kind_of_directory() {
        let root = temp_dir("kinds");
        let project = root.join("proj");
        let repo = root.join("repo");
        let plain = root.join("plain");
        for d in [&project, &repo, &plain, &project.join("apps/web")] {
            std::fs::create_dir_all(d).unwrap();
        }
        git(&project, &["init", "-q"]);
        git(&repo, &["init", "-q"]);
        let conn = db();
        conn.execute("INSERT INTO projects VALUES ('p1', 'proj', ?1)", params![project.to_string_lossy()]).unwrap();

        let p = describe(&conn, &project.to_string_lossy()).unwrap();
        assert_eq!((p.kind, p.project_id.as_deref()), (PlaceKind::Project, Some("p1")));
        assert_eq!(p.modes, vec![WorkMode::Read, WorkMode::Edit, WorkMode::Worktree]);

        let sub = describe(&conn, &project.join("apps/web").to_string_lossy()).unwrap();
        assert_eq!((sub.kind, sub.relative.as_deref()), (PlaceKind::Subdir, Some("apps/web")));
        assert_eq!(sub.project_id.as_deref(), Some("p1"));

        let r = describe(&conn, &repo.to_string_lossy()).unwrap();
        assert_eq!((r.kind, r.project_id.clone()), (PlaceKind::Repo, None));
        assert_eq!(r.modes, vec![WorkMode::Read, WorkMode::Edit]);

        let f = describe(&conn, &plain.to_string_lossy()).unwrap();
        assert_eq!(f.kind, PlaceKind::Plain);
        assert!(f.edit_needs_confirmation);

        assert!(describe(&conn, &root.join("missing").to_string_lossy()).is_err());
    }

    #[test]
    fn a_session_worktree_belongs_to_its_project() {
        let root = temp_dir("worktree");
        let wt = root.join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        let conn = db();
        conn.execute("INSERT INTO projects VALUES ('p1', 'proj', '/somewhere/else')", []).unwrap();
        conn.execute("INSERT INTO sessions VALUES ('s1', 'p1', ?1)", params![wt.to_string_lossy()]).unwrap();
        let place = describe(&conn, &wt.to_string_lossy()).unwrap();
        assert_eq!((place.kind, place.project_id.as_deref()), (PlaceKind::Project, Some("p1")));
        assert_eq!(place.project_path.as_deref(), Some("/somewhere/else"));
        // No git there, so no worktree on offer even though a project owns it.
        assert!(!place.modes.contains(&WorkMode::Worktree));
    }
}
