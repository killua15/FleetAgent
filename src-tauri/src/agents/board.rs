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
    super::chief::tell_stages(app);
}

/// Opens a card now at the board's size (the user's ✅ on «start it now»).
pub async fn start_now<R: Runtime>(app: AppHandle<R>, card_id: String) -> Result<(), String> {
    start(app.clone(), card_id, COLS, ROWS).await.map(|_| changed(&app))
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
    // Stacked (spec 6): cut from the card below, the local branch every
    // worktree of the repo shares.
    let stacked_on: Option<Card> = card.stacked_on.as_deref().and_then(|id| with_conn(&app, |c| cards::get(c, id)).ok());
    let base = stacked_on.as_ref().map(|below| below.branch.clone()).or_else(|| card.base_branch.clone());
    let branch = if card.create_branch {
        crate::commands::sessions::WorktreeBranch::Exact { name: card.branch.clone(), base }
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
    // Spec 8: the tip of the part below this branch starts from, which a
    // later rebase over the base drops.
    if let (Some(below), None, Some(dir)) = (stacked_on.as_ref(), card.conversation_id.as_deref(), session.worktree_path.as_deref()) {
        if let Ok(tip) = crate::commands::pull_requests::git_capture(Path::new(dir), &["rev-parse", &format!("refs/heads/{}", below.branch)]) {
            let _ = with_conn(&app, |c| cards::set_stack_base(c, &card.id, Some(&tip)));
        }
    }
    if let Some(info) = crate::terminals::terminal_for_session(&app, &session.id) {
        return Ok(info);
    }
    let target = TerminalTarget { kind: TargetKind::Session, id: session.id.clone() };
    let tag = super::CardTag { id: card.id.clone(), key: card.key.clone() };
    let worktree = session.worktree_path.clone();
    let resume = card.conversation_id.clone().filter(|_| opened.reused);
    // What the desk told a card that wasn't open (`super::desk`).
    let message = super::desk::take_pending(&card.id);
    let stacked_note = stacked_on.as_ref().map(|below| {
        format!(
            "You are stacked on {} (branch {}, not merged yet): your branch starts from its tip. Open your merge request against {} — open_merge_request does that by default — so the reviewers see only your part.",
            below.key, below.branch, below.branch
        )
    });
    let app2 = app.clone();
    let card2 = card.clone();
    let info = crate::blocking::run_blocking(move || {
        if let Some(conversation) = resume {
            // Back to its conversation, out of plan mode: the plan was its
            // first exchange already.
            let launch = super::AgentLaunch { agent: agent.clone(), read_only: false, card: Some(tag.clone()), desk: None, remote: None };
            match crate::terminals::open_agent_terminal_with(app2.clone(), target.clone(), launch, InitCommand::Resume, Some(conversation), message.clone(), cols, rows) {
                Ok(info) => return Ok(info),
                Err(e) => log::warn!("cards: could not resume {}: {e}", card2.key),
            }
        }
        let prompt = match (card2.task(), worktree.as_deref()) {
            (Some(task), Some(dir)) => Some(crate::task_sources::write_task_brief(Path::new(dir), &task, card2.notes.as_deref())),
            _ => None,
        };
        let prompt = match (prompt, message) {
            (Some(p), Some(m)) => Some(format!("{p} — {m}")),
            (p, m) => p.or(m),
        };
        let prompt = match (prompt, stacked_note) {
            (Some(p), Some(n)) => Some(format!("{p} — {n}")),
            (p, n) => p.or(n),
        };
        let launch = super::AgentLaunch { agent, read_only: true, card: Some(tag), desk: None, remote: None };
        crate::terminals::open_agent_terminal_with(app2, target, launch, InitCommand::Start, None, prompt, cols, rows)
    })
    .await??;
    with_conn(&app, |c| {
        if card.fixing && card.state == "queued" {
            // Back for review comments (spec 7) or a conflict over the part
            // below (spec 8): still in review, holding a slot.
            let why = if card.sync_state.as_deref() == Some("conflict") { "reopened for a conflict over the part below" } else { "reopened for review comments" };
            cards::set_state(c, &card.id, "review", "hangar", None, why)?;
        } else if matches!(card.state.as_str(), "queued" | "done") {
            let note = stacked_on.as_ref().map(|b| format!("opened, stacked on {}", b.key)).unwrap_or_else(|| "opened".into());
            cards::set_state(c, &card.id, "planning", "hangar", None, &note)?;
        }
        c.execute("UPDATE agent_cards SET waiting = NULL WHERE id = ?1", rusqlite::params![card.id]).map_err(|e| e.to_string())?;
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
                let Some(next) = super::deps::startable(c, &agent_id, max)?.into_iter().next() else { return Ok(None) };
                // Only a card that hasn't started yet takes a place in a stack;
                // one coming back keeps its branch.
                let card = cards::get(c, &next.card_id)?;
                if card.conversation_id.is_none() {
                    cards::set_stack(c, &card.id, next.stack.as_ref().map(|(on, _, _)| on.as_str()))?;
                }
                Ok(Some(next.card_id))
            });
            let Ok(Some(card_id)) = next else { break };
            // On another machine of the account (spec 11), or here.
            let remote = with_conn(&app, |c| Ok(cards::get(c, &card_id)?.machine_id.is_some())).unwrap_or(false);
            let started = if remote { super::remote::start_remote(app.clone(), card_id.clone()).await } else { start(app.clone(), card_id.clone(), COLS, ROWS).await.map(|_| ()) };
            if let Err(e) = started {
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

/// Pauses a card: its task goes from in progress to paused (one of the
/// allowed moves) when it was working, its terminal closes and its
/// conversation is kept. Says what happened to the task.
pub fn pause_card<R: Runtime>(app: &AppHandle<R>, card: &Card, by: &str, note: &str) -> Result<Vec<String>, String> {
    let map = with_conn(app, |c| Ok(cards::role_map(c, &card.project_id, &card.source_id)))?;
    let mut said = Vec::new();
    let mut status = None;
    if card.state == "working" && card.source_kind == "clickup" && !map.is_empty() {
        match tracker_for(app, card).and_then(|t| cards::move_task(card, &map, &t, Role::Paused, false)) {
            Ok(m) => {
                status = m.statuses.last().cloned();
                said.push(format!("its task is now '{}'", status.clone().unwrap_or_default()));
            }
            Err(e) => said.push(format!("its task stays where it is ({e})")),
        }
    }
    with_conn(app, |c| cards::set_state(c, &card.id, "paused", by, status.as_deref(), note))?;
    // On another machine (spec 11): that machine closes it, the slot frees here.
    if card.machine_id.is_some() {
        super::remote::stop(app, card);
        with_conn(app, |c| c.execute("UPDATE agent_cards SET terminal_id = NULL WHERE id = ?1", rusqlite::params![card.id]).map(|_| ()).map_err(|e| e.to_string()))?;
    } else if let Some(terminal) = card.terminal_id.as_deref() {
        if crate::terminals::terminal_by_id(app, terminal).is_some() {
            crate::terminals::close_terminal(app.clone(), terminal.to_string())?;
        }
    }
    let _ = app.emit("agent-cards-changed", ());
    kick(app, &card.agent_id);
    Ok(said)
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

/// The card's tracker, for the other agent modules.
pub(crate) fn tracker_for<R: Runtime>(app: &AppHandle<R>, card: &Card) -> Result<cards::ClickUp, String> {
    tracker(app, card)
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
    with_conn(app, |c| {
        cards::set_state(c, &card.id, m.to.card_state(), by, m.statuses.last().map(String::as_str), &m.statuses.join(" → "))?;
        // What waits on this task sees the new status at once (spec 6).
        if let Some(status) = m.statuses.last() {
            c.execute(
                "UPDATE task_status_seen SET status = ?4, read_at = ?5 WHERE project_id = ?1 AND source_id = ?2 AND external_id = ?3",
                rusqlite::params![card.project_id, card.source_id, card.external_id, status, chrono::Utc::now().to_rfc3339()],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    })?;
    changed(app);
    super::deps::wake();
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
    // Tells about dependencies to approve right away (spec 6).
    super::deps::wake();
    Ok(made)
}

/// Opens one card now (resuming it), whatever the queue says: you asked.
#[tauri::command]
pub async fn open_agent_card<R: Runtime>(app: AppHandle<R>, card_id: String, cols: u16, rows: u16) -> Result<TerminalInfo, String> {
    let card = with_conn(&app, |c| cards::get(c, &card_id))?;
    if let Some(machine) = &card.machine_id {
        let name = crate::bridge::peers::name_of(machine).unwrap_or_else(|| "another machine".into());
        return Err(format!("{} works on {name}: its terminal is in Machines", card.key));
    }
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
        feature_options_for(&db, &project_id)
    })
    .await?
}

/// The features a project's cards can belong to (also the desk's `give_cards`).
pub(crate) fn feature_options_for(db: &DbConnection, project_id: &str) -> Result<Vec<cards::FeatureLink>, String> {
    let (entries, repo, sources) = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        let repo = conn
            .query_row("SELECT path FROM projects WHERE id = ?1", rusqlite::params![project_id], |r| r.get::<_, String>(0))
            .ok()
            .map(std::path::PathBuf::from);
        (super::memory::roles(&conn, project_id)?, repo, super::recall::sources(&conn))
    };
    Ok(super::recall::feature_options(&entries, repo.as_deref(), &sources, &super::recall::OutlineReader))
}

// ------------------------------------------------------------- by hand

/// Pauses a card by hand (the desk, the card's button, the phone): it doesn't
/// come back by itself when a dependency allows it. Says what happened.
pub fn pause_by_hand<R: Runtime>(app: &AppHandle<R>, card: &Card, by: &str, note: &str) -> Result<String, String> {
    if matches!(card.state.as_str(), "done" | "paused") && card.terminal_id.is_none() {
        return Ok(format!("{} is already {}.", card.key, card.state));
    }
    let said = pause_card(app, card, by, note)?;
    with_conn(app, |c| c.execute("UPDATE agent_cards SET dep_paused = 0 WHERE id = ?1", rusqlite::params![card.id]).map_err(|e| e.to_string()))?;
    Ok(format!("{} is paused; its conversation is kept{}.", card.key, said.iter().map(|s| format!(", {s}")).collect::<String>()))
}

/// Puts a card first in its agent's queue: it reopens in its own
/// conversation now if a slot is free, else when one frees up. `told` is
/// added to the answer when a message waits for it.
pub fn resume_by_hand<R: Runtime>(app: &AppHandle<R>, card: &Card, by: &str, told: &str) -> Result<String, String> {
    if super::remote::is_open(app, card) {
        return Ok(format!("{} is already open.", card.key));
    }
    let starts_now = with_conn(app, |c| {
        cards::queue_first(c, &card.id, by)?;
        let max = super::get(c, &card.agent_id)?.max_parallel;
        Ok(cards::startable(c, &card.agent_id, max)?.contains(&card.id))
    })?;
    changed(app);
    kick(app, &card.agent_id);
    if let Some(why) = with_conn(app, |c| cards::get(c, &card.id))?.waiting {
        return Ok(format!("{} is first in the queue, but it waits: {why}. It reopens{told} by itself when that allows it.", card.key));
    }
    Ok(if starts_now {
        format!("{} is reopening in its own conversation{told}.", card.key)
    } else {
        format!("No free slot: {} is first in the queue and reopens{told} when one frees up.", card.key)
    })
}

#[tauri::command]
pub fn pause_agent_card<R: Runtime>(app: AppHandle<R>, card_id: String) -> Result<String, String> {
    let card = with_conn(&app, |c| cards::get(c, &card_id))?;
    pause_by_hand(&app, &card, "user", "paused by hand")
}

#[tauri::command]
pub fn resume_agent_card<R: Runtime>(app: AppHandle<R>, card_id: String) -> Result<String, String> {
    let card = with_conn(&app, |c| cards::get(c, &card_id))?;
    resume_by_hand(&app, &card, "user", "")
}

// ------------------------------------------------------------- phone

/// The longest agent text a card carries to the phone.
const REMOTE_TEXT: usize = 1500;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteAgent {
    pub id: String,
    pub name: String,
    pub color: String,
}

/// A card as the phone sees it (spec 10): no task body, no paths, the agent's
/// words redacted and cut.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteCard {
    pub id: String,
    pub agent_id: String,
    pub project_id: String,
    pub key: String,
    pub title: String,
    pub url: String,
    pub branch: String,
    pub state: String,
    pub last_status: Option<String>,
    pub queue_position: Option<usize>,
    pub open: bool,
    pub asking: bool,
    pub waiting: Option<String>,
    pub dep_paused: bool,
    pub stacked_on_key: Option<String>,
    pub mr_number: Option<i64>,
    pub pending_threads: i64,
    pub fixing: bool,
    pub sync_state: Option<String>,
    pub sync_note: Option<String>,
    pub last_message: Option<String>,
    pub last_message_at: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBoard {
    pub agents: Vec<RemoteAgent>,
    pub cards: Vec<RemoteCard>,
    /// Pending questions, newest first.
    pub questions: Vec<super::questions::Question>,
}

/// Redacted and cut to `REMOTE_TEXT` characters, on a character boundary.
fn for_phone(text: &str) -> String {
    let clean = crate::bridge::redact::redact(text);
    match clean.char_indices().nth(REMOTE_TEXT) {
        Some((at, _)) => format!("{}…", &clean[..at]),
        None => clean,
    }
}

pub fn remote_board(conn: &Connection, project_id: Option<&str>) -> Result<RemoteBoard, String> {
    let cards: Vec<RemoteCard> = cards::list(conn, None, project_id)?
        .into_iter()
        .map(|c| RemoteCard {
            open: c.terminal_id.is_some(),
            last_message: c.last_message.as_deref().map(for_phone),
            notes: c.notes.as_deref().map(for_phone),
            id: c.id,
            agent_id: c.agent_id,
            project_id: c.project_id,
            key: c.key,
            title: c.title,
            url: c.url,
            branch: c.branch,
            state: c.state,
            last_status: c.last_status,
            queue_position: c.queue_position,
            asking: c.asking,
            waiting: c.waiting,
            dep_paused: c.dep_paused,
            stacked_on_key: c.stacked_on_key,
            mr_number: c.mr_number,
            pending_threads: c.pending_threads,
            fixing: c.fixing,
            sync_state: c.sync_state,
            sync_note: c.sync_note,
            last_message_at: c.last_message_at,
        })
        .collect();
    let with_cards: HashSet<&str> = cards.iter().map(|c| c.agent_id.as_str()).collect();
    let agents = super::list(conn)?
        .into_iter()
        .filter(|a| project_id.is_none() || with_cards.contains(a.id.as_str()))
        .map(|a| RemoteAgent { id: a.id, name: a.name, color: a.color })
        .collect();
    let questions = super::questions::list(conn, true)?
        .into_iter()
        .filter(|q| project_id.is_none() || q.card_id.as_deref().is_some_and(|id| cards.iter().any(|c| c.id == id)))
        .collect();
    Ok(RemoteBoard { agents, cards, questions })
}

/// The board for the phone, in one call (spec 10). Reads only.
#[tauri::command]
pub fn agent_board_remote(db: tauri::State<DbConnection>, project_id: Option<String>) -> Result<RemoteBoard, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    remote_board(&conn, project_id.as_deref())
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

    /// The tests here share `TEST_API`: one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn a_question_pauses_the_task_and_the_answer_goes_back_to_the_hook() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        use super::super::questions;
        use serde_json::json;
        let conn = super::cards::tests::conn();
        cards::save_role_map(&conn, "p1", "src", &RoleMap { todo: Some("backlog".into()), in_progress: Some("em andamento".into()), paused: Some("pausa".into()), in_review: Some("verificar".into()) }).unwrap();
        let card = cards::enqueue(&conn, "a1", "p1", &NewCard { task: super::cards::tests::task("9"), branch: "feat/CU-9".into(), create: true, base_branch: None, notes: None, feature: None }).unwrap();
        cards::set_state(&conn, &card.id, "working", "agent", Some("em andamento"), "").unwrap();
        cards::attach(&conn, &card.id, None, Some("t1"), None).unwrap();
        let app = tauri::test::mock_app();
        app.manage(DbConnection(Mutex::new(conn)));
        let handle = app.handle().clone();
        let (api, status, _log) = stand_in("em andamento");
        *TEST_API.lock().unwrap() = Some(api);
        let grant = super::super::mcp::Grant {
            agent_id: "a1".into(),
            agent_name: "Dev".into(),
            terminal_id: "t1".into(),
            cwd: std::env::temp_dir(),
            project_id: Some("p1".into()),
            card_id: Some(card.id.clone()),
            desk: None,
            ..Default::default()
        };
        let q = json!([{ "question": "api or core?", "header": "Place", "options": [{ "label": "api", "description": "" }, { "label": "core", "description": "" }], "multiSelect": false }]);
        let input = json!({ "hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_input": { "questions": q } });

        let pending = |h: &AppHandle<tauri::test::MockRuntime>| with_conn(h, |c| questions::list(c, true)).unwrap();
        let wait_for_pending = |h: &AppHandle<tauri::test::MockRuntime>| {
            for _ in 0..100 {
                if let Some(q) = pending(h).into_iter().next() {
                    return q;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            panic!("the question never arrived");
        };

        // The phone hears of it at once (spec 10), with the whole question.
        let heard = std::sync::Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let sink = heard.clone();
        tauri::Listener::listen(&handle, "agent-question", move |e| sink.lock().unwrap().push(serde_json::from_str(e.payload()).unwrap()));

        // Answered from Hangar: the hook gets the answer, the task pauses
        // while it waits and comes back after.
        let (h, g, i) = (handle.clone(), grant.clone(), input.clone());
        let hook = std::thread::spawn(move || questions::ask_for(&h, &g, &i, std::time::Duration::from_secs(10)));
        let asked = wait_for_pending(&handle);
        assert_eq!(*status.lock().unwrap(), "pausa");
        {
            let heard = heard.lock().unwrap();
            assert_eq!(heard.len(), 1, "one event per question");
            assert_eq!((heard[0]["id"].as_str(), heard[0]["cardKey"].as_str()), (Some(asked.id.as_str()), Some("CU-9")));
            assert_eq!(heard[0]["questions"][0]["question"], "api or core?");
        }
        let now = with_conn(&handle, |c| cards::get(c, &card.id)).unwrap();
        assert!(now.asking);
        assert_eq!(now.state, "working", "it keeps its slot while it waits");
        assert_eq!(with_conn(&handle, |c| cards::slots_used(c, "a1")).unwrap(), 1);
        let mut answers = std::collections::HashMap::new();
        answers.insert("api or core?".to_string(), "core".to_string());
        questions::answer_agent_question(handle.clone(), asked.id.clone(), answers.clone()).unwrap();
        let out = hook.join().unwrap().expect("the hook got an answer");
        assert_eq!(out["hookSpecificOutput"]["updatedInput"]["answers"]["api or core?"], "core");
        assert!(questions::answer_agent_question(handle.clone(), asked.id.clone(), answers).is_err(), "answered once");
        questions::asked(&handle, &grant, &json!({ "tool_response": {} }));
        assert_eq!(*status.lock().unwrap(), "em andamento");
        assert!(!with_conn(&handle, |c| cards::get(c, &card.id)).unwrap().asking);

        // Not answered in time: the hook lets the terminal ask; the answer
        // given there closes it.
        let (h, g, i) = (handle.clone(), grant.clone(), input.clone());
        let hook = std::thread::spawn(move || questions::ask_for(&h, &g, &i, std::time::Duration::from_millis(300)));
        let late = wait_for_pending(&handle);
        assert!(hook.join().unwrap().is_none(), "no answer: Claude Code asks in the terminal");
        assert_eq!(with_conn(&handle, |c| questions::get(c, &late.id)).unwrap().state, "expired");
        assert!(questions::answer_agent_question(handle.clone(), late.id.clone(), std::collections::HashMap::from([("api or core?".to_string(), "api".to_string())])).is_err());
        assert_eq!(*status.lock().unwrap(), "pausa");
        questions::asked(&handle, &grant, &json!({ "tool_response": { "answers": { "api or core?": "api" } } }));
        let closed = with_conn(&handle, |c| questions::get(c, &late.id)).unwrap();
        assert_eq!((closed.state.as_str(), closed.answered_by.as_deref()), ("answered", Some("terminal")));
        assert_eq!(*status.lock().unwrap(), "em andamento");

        // A closed terminal ends its open question.
        let (h, g, i) = (handle.clone(), grant.clone(), input);
        let hook = std::thread::spawn(move || questions::ask_for(&h, &g, &i, std::time::Duration::from_secs(10)));
        let open = wait_for_pending(&handle);
        questions::terminal_closed(&handle, "t1");
        assert!(hook.join().unwrap().is_none());
        assert_eq!(with_conn(&handle, |c| questions::get(c, &open.id)).unwrap().state, "cancelled");
        *TEST_API.lock().unwrap() = None;
    }

    #[test]
    fn a_cards_task_moves_only_as_allowed_and_the_queue_follows() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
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

    #[test]
    fn a_dependency_going_back_pauses_the_card_and_letting_go_brings_it_back() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        use super::super::deps;
        let conn = super::cards::tests::conn();
        cards::save_role_map(&conn, "p1", "src", &RoleMap { todo: Some("backlog".into()), in_progress: Some("em andamento".into()), paused: Some("pausa".into()), in_review: Some("verificar".into()) }).unwrap();
        // 9 (a card, working) waits on 8 (a colleague's task, done when it started).
        let card = cards::enqueue(&conn, "a1", "p1", &NewCard { task: super::cards::tests::task("9"), branch: "feat/CU-9".into(), create: true, base_branch: None, notes: None, feature: None }).unwrap();
        cards::set_state(&conn, &card.id, "working", "agent", Some("em andamento"), "").unwrap();
        let mut eight = super::cards::tests::task("8");
        eight.status = Some("backlog".into());
        eight.status_kind = Some("open".into());
        deps::record_seen(&conn, "p1", &eight).unwrap();
        deps::decide_edges(&conn, "p1", &[deps::EdgeDecision { source_id: "src".into(), task_id: "9".into(), depends_on: "8".into(), state: "approved".into(), mode: None }]).unwrap();
        let app = tauri::test::mock_app();
        app.manage(DbConnection(Mutex::new(conn)));
        let handle = app.handle().clone();
        let (api, status, log) = stand_in("em andamento");
        *TEST_API.lock().unwrap() = Some(api);

        // 8 went back to backlog: 9 stops, and its task goes to pausa.
        deps::evaluate(&handle, "p1").unwrap();
        let now = with_conn(&handle, |c| cards::get(c, &card.id)).unwrap();
        assert_eq!(now.state, "paused");
        assert!(now.dep_paused);
        assert_eq!(now.waiting.as_deref(), Some("waits for CU-8 (backlog)"));
        assert_eq!(*status.lock().unwrap(), "pausa");
        assert!(log.lock().unwrap().iter().all(|l| l.starts_with("GET") || l.contains("/task/9")), "only its own task is written: {:?}", log.lock().unwrap());

        // Still backlog: nothing changes.
        deps::evaluate(&handle, "p1").unwrap();
        assert_eq!(with_conn(&handle, |c| cards::get(c, &card.id)).unwrap().state, "paused");

        // 8 is done: 9 goes back to the front of the queue by itself.
        eight.status = Some("concluído".into());
        eight.status_kind = Some("done".into());
        with_conn(&handle, |c| deps::record_seen(c, "p1", &eight)).unwrap();
        deps::evaluate(&handle, "p1").unwrap();
        let now = with_conn(&handle, |c| cards::get(c, &card.id)).unwrap();
        assert!(!now.dep_paused);
        let requeued: bool = with_conn(&handle, |c| {
            c.query_row("SELECT EXISTS (SELECT 1 FROM card_events WHERE card_id = ?1 AND to_state = 'queued' AND by_whom = 'hangar')", rusqlite::params![card.id], |r| r.get(0)).map_err(|e| e.to_string())
        })
        .unwrap();
        assert!(requeued);
        *TEST_API.lock().unwrap() = None;
    }
    fn agent(conn: &Connection, max_parallel: i64) -> super::super::Agent {
        conn.execute_batch("INSERT OR IGNORE INTO accounts VALUES ('acc1');").unwrap();
        super::super::save(
            conn,
            super::super::AgentInput {
                id: None,
                slug: "phone-dev".into(),
                name: "Phone Dev".into(),
                color: "#2dd4bf".into(),
                account_id: Some("acc1".into()),
                model: None,
                effort: None,
                role_prompt: String::new(),
                skills: vec![],
                dirs: vec![],
                max_parallel,
                domains: vec![],
                remote_control: false,
                heartbeat_minutes: 10,
                kind: super::super::default_kind(),
                sees: None,
                projects: None,
                docs: None,
                tools: Default::default(),
                accepts: Default::default(),
            },
        )
        .unwrap()
    }

    #[test]
    fn the_phone_board_carries_no_task_body_and_redacts_the_agents_words() {
        use serde_json::json;
        let conn = super::cards::tests::conn();
        let dev = agent(&conn, 2);
        let new = |id: &str| NewCard { task: super::cards::tests::task(id), branch: format!("feat/CU-{id}"), create: true, base_branch: None, notes: Some("token: abc123secret".into()), feature: None };
        let card = cards::enqueue(&conn, &dev.id, "p1", &new("9")).unwrap();
        let long = format!("Done. The key is sk-ant-{} and {}", "a".repeat(40), "x".repeat(3000));
        conn.execute("UPDATE agent_cards SET last_message = ?2 WHERE id = ?1", rusqlite::params![card.id, long]).unwrap();
        super::super::questions::record(&conn, "q1", "t1", Some(&card.id), &dev.id, &json!([{ "question": "api or core?" }])).unwrap();

        let board = remote_board(&conn, Some("p1")).unwrap();
        assert_eq!(board.agents.len(), 1);
        assert_eq!(board.agents[0].name, "Phone Dev");
        let c = &board.cards[0];
        let text = c.last_message.clone().unwrap();
        assert!(!text.contains("sk-ant-") && text.contains("[redacted]"), "secrets don't cross the bridge");
        assert!(text.chars().count() <= REMOTE_TEXT + 1 && text.ends_with('…'), "cut to fit the channel");
        assert_eq!(c.notes.as_deref(), Some("token: [redacted]"));
        assert!(c.asking, "the card shows it's asking");
        assert_eq!(board.questions.len(), 1);
        let raw = serde_json::to_value(&board).unwrap();
        assert!(raw["cards"][0].get("taskJson").is_none() && raw["cards"][0].get("terminalId").is_none(), "no task body, no terminal id");
        // Another project sees none of it.
        let other = remote_board(&conn, Some("p2")).unwrap();
        assert!(other.cards.is_empty() && other.agents.is_empty() && other.questions.is_empty());
    }

    #[test]
    fn pausing_and_resuming_by_id_is_what_the_desk_does() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let conn = super::cards::tests::conn();
        let dev = agent(&conn, 1);
        let new = |id: &str| NewCard { task: super::cards::tests::task(id), branch: format!("feat/CU-{id}"), create: true, base_branch: None, notes: None, feature: None };
        // One card holds the only slot (working, terminal open).
        let busy = cards::enqueue(&conn, &dev.id, "p1", &new("1")).unwrap();
        cards::set_state(&conn, &busy.id, "working", "agent", None, "").unwrap();
        conn.execute("INSERT INTO open_terminals VALUES ('t1')", []).unwrap();
        cards::attach(&conn, &busy.id, None, Some("t1"), None).unwrap();
        let card = cards::enqueue(&conn, &dev.id, "p1", &new("2")).unwrap();
        conn.execute("UPDATE agent_cards SET dep_paused = 1 WHERE id = ?1", rusqlite::params![card.id]).unwrap();
        let app = tauri::test::mock_app();
        app.manage(DbConnection(Mutex::new(conn)));
        let handle = app.handle().clone();

        let said = pause_agent_card(handle.clone(), card.id.clone()).unwrap();
        assert!(said.contains("CU-2 is paused"), "{said}");
        let paused = with_conn(&handle, |c| cards::get(c, &card.id)).unwrap();
        assert_eq!((paused.state.as_str(), paused.dep_paused), ("paused", false), "by hand: it doesn't come back by itself");
        assert!(pause_agent_card(handle.clone(), card.id.clone()).unwrap().contains("already paused"));

        let said = resume_agent_card(handle.clone(), card.id.clone()).unwrap();
        assert!(said.contains("No free slot") && said.contains("first in the queue"), "{said}");
        let back = with_conn(&handle, |c| cards::get(c, &card.id)).unwrap();
        assert_eq!(back.state, "queued");
        let listed = with_conn(&handle, |c| cards::list(c, Some(&dev.id), None)).unwrap();
        assert_eq!(listed.iter().find(|c| c.id == card.id).unwrap().queue_position, Some(1), "first in the queue");
    }
}
