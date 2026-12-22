//! The board side of agent cards (spec 4): starting and resuming them, the
//! queue, and what the Hangar MCP server does for a card's terminal —
//! `task_status`, the move to "in review" when its merge request opens, and
//! noticing a move made outside Hangar.

use super::cards::{self, Card, NewCard, Role, RoleMap};
use crate::db::DbConnection;
use crate::terminals::{InitCommand, TargetKind, TerminalInfo, TerminalTarget};
use rusqlite::Connection;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// The size a queued card's terminal opens at, before the pane fits it.
const COLS: u16 = 120;
const ROWS: u16 = 32;

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

fn changed<R: Runtime>(app: &AppHandle<R>) {
    let _ = app.emit("agent-cards-changed", ());
}

/// Opens a card: its worktree on its branch, then the agent's terminal —
/// resuming its conversation when it has one, otherwise starting in plan mode
/// with the brief.
pub async fn start<R: Runtime>(app: AppHandle<R>, card_id: String, cols: u16, rows: u16) -> Result<TerminalInfo, String> {
    let (card, agent) = with_conn(&app, |c| {
        let card = cards::get(c, &card_id)?;
        let agent = super::get(c, &card.agent_id)?;
        Ok((card, agent))
    })?;
    let account_id = agent.account_id.clone().ok_or_else(|| format!("'{}' has no account: choose one in its profile", agent.name))?;
    let branch = if card.create_branch {
        crate::commands::sessions::WorktreeBranch::Exact { name: card.branch.clone(), base: card.base_branch.clone() }
    } else {
        crate::commands::sessions::WorktreeBranch::Existing(card.branch.clone())
    };
    let opened = match crate::commands::sessions::create_worktree_on_branch(app.clone(), card.project_id.clone(), branch.clone(), account_id.clone()).await {
        Ok(w) => w,
        // The branch was cut on an earlier start: check it out instead.
        Err(_) if card.create_branch => {
            crate::commands::sessions::create_worktree_on_branch(app.clone(), card.project_id.clone(), crate::commands::sessions::WorktreeBranch::Existing(card.branch.clone()), account_id).await?
        }
        Err(e) => return Err(e),
    };
    let session = opened.session;
    if let Some(info) = crate::terminals::terminal_for_session(&app, &session.id) {
        return Ok(info);
    }
    let target = TerminalTarget { kind: TargetKind::Session, id: session.id.clone() };
    let tag = super::CardTag { id: card.id.clone(), key: card.key.clone() };
    let worktree = session.worktree_path.clone();
    let resume = card.conversation_id.clone().filter(|_| opened.reused);
    let app2 = app.clone();
    let card2 = card.clone();
    let info = crate::blocking::run_blocking(move || {
        if let Some(conversation) = resume {
            // Back to its conversation, out of plan mode: the plan was its
            // first exchange already.
            let launch = super::AgentLaunch { agent: agent.clone(), read_only: false, card: Some(tag.clone()) };
            match crate::terminals::open_agent_terminal_with(app2.clone(), target.clone(), launch, InitCommand::Resume, Some(conversation), None, cols, rows) {
                Ok(info) => return Ok(info),
                Err(e) => log::warn!("cards: could not resume {}: {e}", card2.key),
            }
        }
        let prompt = match (card2.task(), worktree.as_deref()) {
            (Some(task), Some(dir)) => Some(crate::task_sources::write_task_brief(Path::new(dir), &task, card2.notes.as_deref())),
            _ => None,
        };
        let launch = super::AgentLaunch { agent, read_only: true, card: Some(tag) };
        crate::terminals::open_agent_terminal_with(app2, target, launch, InitCommand::Start, None, prompt, cols, rows)
    })
    .await??;
    with_conn(&app, |c| {
        if matches!(card.state.as_str(), "queued" | "done") {
            cards::set_state(c, &card.id, "planning", "hangar", None, "opened")?;
        }
        cards::attach(c, &card.id, Some(&session.id), Some(&info.id), info.session_uuid.as_deref())
    })?;
    changed(&app);
    Ok(info)
}

static KICKING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Starts the agent's queued cards that fit in its free slots, one at a
/// time. A kick while one runs for the same agent is folded into it.
pub fn kick<R: Runtime>(app: &AppHandle<R>, agent_id: &str) {
    {
        let mut guard = KICKING.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.get_or_insert_with(HashSet::new).insert(agent_id.to_string()) {
            return;
        }
    }
    let app = app.clone();
    let agent_id = agent_id.to_string();
    tauri::async_runtime::spawn(async move {
        loop {
            let next = with_conn(&app, |c| {
                let max = super::get(c, &agent_id)?.max_parallel;
                Ok(cards::startable(c, &agent_id, max)?.into_iter().next())
            });
            let Ok(Some(card_id)) = next else { break };
            if let Err(e) = start(app.clone(), card_id.clone(), COLS, ROWS).await {
                log::warn!("cards: queued card {card_id} could not start — {e}");
                // Out of the queue so it doesn't block the ones behind it.
                let _ = with_conn(&app, |c| cards::set_state(c, &card_id, "paused", "hangar", None, &format!("could not start: {e}")));
                crate::notifications::record(&app, crate::notifications::kind::TASK, |_| false, "A card could not start", &e, None);
                changed(&app);
            }
        }
        if let Ok(mut guard) = KICKING.lock() {
            guard.get_or_insert_with(HashSet::new).remove(&agent_id);
        }
    });
}

/// A terminal closed: its card frees the slot and the queue moves.
pub fn terminal_closed<R: Runtime>(app: &AppHandle<R>, terminal_id: &str) {
    if let Ok(Some(card)) = with_conn(app, |c| Ok(cards::detach_terminal(c, terminal_id))) {
        changed(app);
        kick(app, &card.agent_id);
    }
}

#[cfg(test)]
static TEST_API: Mutex<Option<String>> = Mutex::new(None);

fn tracker<R: Runtime>(app: &AppHandle<R>, card: &Card) -> Result<cards::ClickUp, String> {
    #[cfg(test)]
    if let Some(api) = TEST_API.lock().ok().and_then(|a| a.clone()) {
        let _ = (app, card);
        return Ok(cards::ClickUp { api, token: "pk_test".into() });
    }
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let token = crate::task_sources::credential_for(&db, &card.source_id)?;
    Ok(cards::ClickUp { api: crate::task_sources::clickup::API_ROOT.to_string(), token })
}

fn card_of<R: Runtime>(app: &AppHandle<R>, card_id: Option<&str>) -> Result<(Card, RoleMap), String> {
    let id = card_id.ok_or("this terminal doesn't work a board card: there is no task of yours to move")?;
    with_conn(app, |c| {
        let card = cards::get(c, id)?;
        let map = cards::role_map(c, &card.project_id, &card.source_id);
        Ok((card, map))
    })
}

/// Records a move and lets the queue go on.
fn moved<R: Runtime>(app: &AppHandle<R>, card: &Card, m: &cards::Moved, by: &str) -> Result<(), String> {
    with_conn(app, |c| cards::set_state(c, &card.id, m.to.card_state(), by, m.statuses.last().map(String::as_str), &m.statuses.join(" → ")))?;
    changed(app);
    if !matches!(m.to, Role::InProgress) {
        kick(app, &card.agent_id);
    }
    Ok(())
}

/// `task_status`: one allowed move of the card's own task.
pub fn task_status<R: Runtime>(app: &AppHandle<R>, card_id: Option<&str>, role: &str) -> Result<String, String> {
    let to = match role {
        "in_progress" => Role::InProgress,
        "paused" => Role::Paused,
        "in_review" => Role::InReview,
        other => return Err(format!("'{other}' isn't a status you can move to: use in_progress, paused or in_review")),
    };
    let (card, map) = card_of(app, card_id)?;
    let tracker = tracker(app, &card)?;
    let m = cards::move_task(&card, &map, &tracker, to, false)?;
    moved(app, &card, &m, "agent")?;
    Ok(match m.statuses.last() {
        Some(status) => format!("{} is now '{status}'.", card.key),
        None => format!("{} was already there.", card.key),
    })
}

/// After `open_merge_request` on the card's branch: Hangar moves the task to
/// in review itself (the user's choice), through allowed steps.
pub fn merge_request_opened<R: Runtime>(app: &AppHandle<R>, card_id: Option<&str>, branch: &str) -> Option<String> {
    let (card, map) = card_of(app, card_id).ok()?;
    if card.branch != branch {
        return None;
    }
    if card.source_kind != "clickup" || map.is_empty() {
        let _ = with_conn(app, |c| cards::set_state(c, &card.id, "review", "hangar", None, "merge request opened"));
        changed(app);
        kick(app, &card.agent_id);
        return None;
    }
    let result = tracker(app, &card).and_then(|t| cards::move_task(&card, &map, &t, Role::InReview, true));
    Some(match result {
        Ok(m) => {
            let _ = moved(app, &card, &m, "hangar");
            format!("Hangar moved {} to '{}'.", card.key, m.statuses.last().cloned().unwrap_or_default())
        }
        Err(e) => format!("Hangar couldn't move {} to in review: {e}", card.key),
    })
}

/// For the prompt hook: whether the card's task moved outside Hangar since
/// the card last saw it, as a message for the agent.
pub fn outside_notice<R: Runtime>(app: &AppHandle<R>, card_id: Option<&str>) -> Option<String> {
    let (card, map) = card_of(app, card_id).ok()?;
    if card.source_kind != "clickup" || map.is_empty() {
        return None;
    }
    let state = tracker(app, &card).ok()?.state_of(&card.external_id).ok()?;
    let (what, new_state) = cards::outside_move(&card, &map, &state.status)?;
    let _ = with_conn(app, |c| cards::set_state(c, &card.id, new_state, "outside", Some(&state.status), "moved outside Hangar"));
    changed(app);
    if !matches!(new_state, "planning" | "working") {
        kick(app, &card.agent_id);
    }
    Some(what)
}

impl cards::ClickUp {
    fn state_of(&self, id: &str) -> Result<crate::task_sources::clickup::TaskState, String> {
        use cards::Tracker;
        self.state(id)
    }
}

// ---------------------------------------------------------------- commands

#[tauri::command]
pub fn list_agent_cards(db: tauri::State<DbConnection>, project_id: Option<String>, agent_id: Option<String>) -> Result<Vec<Card>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    cards::list(&conn, agent_id.as_deref(), project_id.as_deref())
}

/// Turns board tasks into the agent's cards and starts what fits.
#[tauri::command]
pub async fn start_agent_cards<R: Runtime>(app: AppHandle<R>, agent_id: String, project_id: String, cards_in: Vec<NewCard>) -> Result<Vec<Card>, String> {
    if cards_in.is_empty() {
        return Err("pick at least one task".to_string());
    }
    let app2 = app.clone();
    let made = crate::blocking::run_blocking(move || {
        let db = app2.state::<DbConnection>();
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        super::get(&conn, &agent_id)?.account_id.ok_or("this agent has no account: choose one in its profile")?;
        cards_in.iter().map(|new| cards::enqueue(&conn, &agent_id, &project_id, new)).collect::<Result<Vec<_>, _>>().map(|made| (made, agent_id))
    })
    .await??;
    let (made, agent_id) = made;
    changed(&app);
    kick(&app, &agent_id);
    Ok(made)
}

/// Opens one card now (resuming it), whatever the queue says: you asked.
#[tauri::command]
pub async fn open_agent_card<R: Runtime>(app: AppHandle<R>, card_id: String, cols: u16, rows: u16) -> Result<TerminalInfo, String> {
    start(app, card_id, cols, rows).await
}

/// Forgets a card. Nothing changes in the tracker, the branch or the worktree.
#[tauri::command]
pub fn remove_agent_card<R: Runtime>(app: AppHandle<R>, card_id: String) -> Result<(), String> {
    let agent = with_conn(&app, |c| {
        let card = cards::get(c, &card_id)?;
        cards::remove(c, &card_id)?;
        Ok(card.agent_id)
    })?;
    changed(&app);
    kick(&app, &agent);
    Ok(())
}

#[tauri::command]
pub fn set_card_feature<R: Runtime>(app: AppHandle<R>, card_id: String, feature: Option<cards::FeatureLink>) -> Result<(), String> {
    with_conn(&app, |c| {
        let json = feature.map(|f| serde_json::to_string(&f).unwrap_or_default());
        c.execute("UPDATE agent_cards SET feature_json = ?2 WHERE id = ?1", rusqlite::params![card_id, json]).map_err(|e| e.to_string())?;
        Ok(())
    })?;
    changed(&app);
    Ok(())
}

/// One tracker's statuses and how this project maps them.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRoles {
    pub source_id: String,
    pub label: String,
    pub kind: String,
    /// Real statuses seen in its lists and tasks (read only).
    pub statuses: Vec<String>,
    pub map: RoleMap,
    pub note: Option<String>,
}

/// The project's trackers with their statuses, read without changing
/// anything, and the current mapping.
#[tauri::command]
pub async fn get_task_roles<R: Runtime>(app: AppHandle<R>, project_id: String) -> Result<Vec<SourceRoles>, String> {
    crate::blocking::run_blocking(move || {
        let db = app.state::<DbConnection>();
        let sources: Vec<(String, String, String, Option<String>)> = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            let mut stmt = conn
                .prepare("SELECT s.id, s.label, s.kind, l.scope_id FROM task_sources s LEFT JOIN task_source_links l ON l.source_id = s.id AND l.project_id = ?1 ORDER BY s.created_at")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(rusqlite::params![project_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .map_err(|e| e.to_string())?
                .filter_map(Result::ok)
                .collect();
            rows
        };
        let mut out = Vec::new();
        for (source_id, label, kind, scope) in sources {
            let map = {
                let conn = db.0.lock().map_err(|e| e.to_string())?;
                cards::role_map(&conn, &project_id, &source_id)
            };
            if kind != "clickup" {
                out.push(SourceRoles { source_id, label, kind, statuses: Vec::new(), map, note: Some("no statuses to move: cards work, task_status doesn't".into()) });
                continue;
            }
            let mut statuses: Vec<String> = Vec::new();
            let mut note = None;
            let token = crate::task_sources::credential_for(&db, &source_id);
            if let (Ok(token), Some(list)) = (token.as_ref(), scope.as_deref().filter(|s| !s.trim().is_empty())) {
                match crate::task_sources::clickup::list_statuses(crate::task_sources::clickup::API_ROOT, token, list) {
                    Ok(found) => statuses.extend(found),
                    Err(e) => note = Some(e),
                }
            }
            match crate::task_sources::fetch_source(&db, &source_id) {
                Ok(tasks) => statuses.extend(tasks.into_iter().filter_map(|t| t.status)),
                Err(e) => note = Some(e),
            }
            let mut seen = HashSet::new();
            statuses.retain(|s| seen.insert(s.to_lowercase()));
            out.push(SourceRoles { source_id, label, kind, statuses, map, note });
        }
        Ok(out)
    })
    .await?
}

#[tauri::command]
pub fn save_task_roles(db: tauri::State<DbConnection>, project_id: String, source_id: String, map: RoleMap) -> Result<(), String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    cards::save_role_map(&conn, &project_id, &source_id, &map)
}

/// The features a card can belong to: what the project's "feature context"
/// role resolves to.
#[tauri::command]
pub async fn card_feature_options<R: Runtime>(app: AppHandle<R>, project_id: String) -> Result<Vec<cards::FeatureLink>, String> {
    crate::blocking::run_blocking(move || {
        let db = app.state::<DbConnection>();
        let (entries, repo, sources) = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            let repo = conn
                .query_row("SELECT path FROM projects WHERE id = ?1", rusqlite::params![project_id], |r| r.get::<_, String>(0))
                .ok()
                .map(std::path::PathBuf::from);
            (super::memory::roles(&conn, &project_id)?, repo, super::recall::sources(&conn))
        };
        Ok(super::recall::feature_options(&entries, repo.as_deref(), &sources, &super::recall::OutlineReader))
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::Arc;

    /// A ClickUp that keeps one task's status and logs every request.
    fn stand_in(status: &str) -> (String, Arc<Mutex<String>>, Arc<Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}/api/v2", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(status.to_string()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let (state2, log2) = (state.clone(), log.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = vec![0u8; 16384];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                if req.starts_with("PUT") {
                    let body = req.split("\r\n\r\n").nth(1).unwrap_or_default();
                    let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
                    *state2.lock().unwrap() = v["status"].as_str().unwrap_or_default().to_string();
                }
                log2.lock().unwrap().push(req.lines().next().unwrap_or_default().to_string());
                let body = format!(r#"{{"id":"9","status":{{"status":"{}"}},"subtasks":[]}}"#, state2.lock().unwrap());
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (api, state, log)
    }

    #[test]
    fn a_cards_task_moves_only_as_allowed_and_the_queue_follows() {
        let conn = super::cards::tests::conn();
        cards::save_role_map(&conn, "p1", "src", &RoleMap { todo: Some("backlog".into()), in_progress: Some("em andamento".into()), paused: Some("pausa".into()), in_review: Some("verificar".into()) }).unwrap();
        conn.execute("UPDATE agents SET max_parallel = 1 WHERE id = 'a1'", []).unwrap();
        let new = |id: &str| NewCard { task: super::cards::tests::task(id), branch: format!("feat/CU-{id}"), create: true, base_branch: None, notes: None, feature: None };
        let first = cards::enqueue(&conn, "a1", "p1", &new("9")).unwrap();
        let second = cards::enqueue(&conn, "a1", "p1", &new("10")).unwrap();
        cards::set_state(&conn, &first.id, "planning", "hangar", Some("backlog"), "").unwrap();
        cards::attach(&conn, &first.id, None, Some("t1"), None).unwrap();

        let app = tauri::test::mock_app();
        app.manage(DbConnection(Mutex::new(conn)));
        let handle = app.handle().clone();
        let (api, status, log) = stand_in("backlog");
        *TEST_API.lock().unwrap() = Some(api);

        assert!(task_status(&handle, None, "in_progress").is_err(), "no card, no task to move");
        assert!(task_status(&handle, Some(&first.id), "in_review").unwrap_err().contains("isn't allowed"), "the agent can't skip a step");
        assert_eq!(task_status(&handle, Some(&first.id), "in_progress").unwrap(), "CU-9 is now 'em andamento'.");
        assert_eq!(*status.lock().unwrap(), "em andamento");

        assert!(merge_request_opened(&handle, Some(&first.id), "some/other-branch").is_none(), "only the card's branch");
        let moved = merge_request_opened(&handle, Some(&first.id), "feat/CU-9").unwrap();
        assert!(moved.contains("verificar"), "{moved}");
        assert_eq!(*status.lock().unwrap(), "verificar");
        let card = with_conn(&handle, |c| cards::get(c, &first.id)).unwrap();
        assert_eq!(card.state, "review");

        // Someone moves it by hand: the agent is told once.
        *status.lock().unwrap() = "pausa".into();
        let notice = outside_notice(&handle, Some(&first.id)).unwrap();
        assert!(notice.contains("stop working"), "{notice}");
        assert!(outside_notice(&handle, Some(&first.id)).is_none(), "told once");
        assert_eq!(with_conn(&handle, |c| cards::get(c, &first.id)).unwrap().state, "paused");

        // Every write was a status PUT on that task, nothing else.
        let writes: Vec<String> = log.lock().unwrap().iter().filter(|l| !l.starts_with("GET")).cloned().collect();
        assert_eq!(writes, vec!["PUT /api/v2/task/9 HTTP/1.1".to_string(); 2]);

        // The first card freed its slot, so the queue tried the second one
        // on its own. Here it can't cut a worktree (no project on disk): it
        // is set aside with the reason instead of blocking the queue.
        let mut tried = None;
        for _ in 0..50 {
            let note: Option<String> = with_conn(&handle, |c| {
                Ok(c.query_row("SELECT note FROM card_events WHERE card_id = ?1 AND to_state = 'paused'", rusqlite::params![second.id], |r| r.get(0)).ok())
            })
            .unwrap();
            if note.is_some() {
                tried = note;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        assert!(tried.is_some_and(|n| n.starts_with("could not start")), "the queue moved on to the next card");
        *TEST_API.lock().unwrap() = None;
    }
}
