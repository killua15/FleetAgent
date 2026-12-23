//! Board cards an agent works (spec 4): a task from the project's tracker,
//! turned into the agent's own worktree, branch and Claude Code session.
//!
//! - **The card remembers its session**: opening it again resumes the same
//!   conversation in the same worktree.
//! - **A queue per agent**: at most `max_parallel` cards *planning or working
//!   with a terminal open*; paused and in-review cards don't spend quota while
//!   they wait, so they free their slot.
//! - **Four status roles per project** (to do, in progress, paused, in review)
//!   mapped to the tracker's real statuses, and `task_status` moves only the
//!   card's own task, only along five transitions, never a parent task, and
//!   only after reading where the task really is.
//!
//! Hangar itself moves the task to "in review" when the agent opens the merge
//! request of the card's branch (the user's choice), walking the same allowed
//! transitions.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// The four roles a project maps to its tracker's statuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Todo,
    InProgress,
    Paused,
    InReview,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Todo => "todo",
            Role::InProgress => "in_progress",
            Role::Paused => "paused",
            Role::InReview => "in_review",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "todo" => Some(Role::Todo),
            "in_progress" => Some(Role::InProgress),
            "paused" => Some(Role::Paused),
            "in_review" => Some(Role::InReview),
            _ => None,
        }
    }

    /// The card state that goes with a task in this role.
    pub fn card_state(self) -> &'static str {
        match self {
            Role::Todo => "planning",
            Role::InProgress => "working",
            Role::Paused => "paused",
            Role::InReview => "review",
        }
    }
}

/// The only moves an agent (or Hangar for it) may make.
pub fn allowed(from: Role, to: Role) -> bool {
    matches!(
        (from, to),
        (Role::Todo, Role::InProgress) | (Role::InProgress, Role::Paused) | (Role::InReview, Role::Paused) | (Role::Paused, Role::InProgress) | (Role::InProgress, Role::InReview)
    )
}

/// A path of allowed moves from `from` to `to` (empty when already there),
/// or `None`. Hangar walks it when it moves a task on its own.
pub fn path(from: Role, to: Role) -> Option<Vec<Role>> {
    if from == to {
        return Some(Vec::new());
    }
    if allowed(from, to) {
        return Some(vec![to]);
    }
    [Role::InProgress, Role::Paused].into_iter().find(|mid| allowed(from, *mid) && allowed(*mid, to)).map(|mid| vec![mid, to])
}

/// A project's mapping, for one source.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleMap {
    pub todo: Option<String>,
    pub in_progress: Option<String>,
    pub paused: Option<String>,
    pub in_review: Option<String>,
}

impl RoleMap {
    pub fn status(&self, role: Role) -> Option<&str> {
        match role {
            Role::Todo => self.todo.as_deref(),
            Role::InProgress => self.in_progress.as_deref(),
            Role::Paused => self.paused.as_deref(),
            Role::InReview => self.in_review.as_deref(),
        }
    }

    /// Which role a real status plays, case ignored.
    pub fn role_of(&self, status: &str) -> Option<Role> {
        [Role::Todo, Role::InProgress, Role::Paused, Role::InReview]
            .into_iter()
            .find(|r| self.status(*r).is_some_and(|s| s.trim().eq_ignore_ascii_case(status.trim())))
    }

    pub fn is_empty(&self) -> bool {
        self.todo.is_none() && self.in_progress.is_none() && self.paused.is_none() && self.in_review.is_none()
    }
}

pub fn role_map(conn: &Connection, project_id: &str, source_id: &str) -> RoleMap {
    let mut map = RoleMap::default();
    let Ok(mut stmt) = conn.prepare("SELECT role, status FROM task_roles WHERE project_id = ?1 AND source_id = ?2") else { return map };
    let Ok(rows) = stmt.query_map(params![project_id, source_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) else { return map };
    for (role, status) in rows.filter_map(Result::ok) {
        match Role::parse(&role) {
            Some(Role::Todo) => map.todo = Some(status),
            Some(Role::InProgress) => map.in_progress = Some(status),
            Some(Role::Paused) => map.paused = Some(status),
            Some(Role::InReview) => map.in_review = Some(status),
            None => {}
        }
    }
    map
}

pub fn save_role_map(conn: &Connection, project_id: &str, source_id: &str, map: &RoleMap) -> Result<(), String> {
    conn.execute("DELETE FROM task_roles WHERE project_id = ?1 AND source_id = ?2", params![project_id, source_id]).map_err(|e| e.to_string())?;
    for role in [Role::Todo, Role::InProgress, Role::Paused, Role::InReview] {
        if let Some(status) = map.status(role).map(str::trim).filter(|s| !s.is_empty()) {
            conn.execute("INSERT INTO task_roles (project_id, source_id, role, status) VALUES (?1, ?2, ?3, ?4)", params![project_id, source_id, role.as_str(), status])
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- cards

/// The feature a card's task belongs to: the tree path (or repo path) of
/// the feature, and the pattern of the "feature context" role it came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeatureLink {
    /// The docs source the feature lives in (`None`: the repo).
    #[serde(default)]
    pub source_id: Option<String>,
    pub pattern: String,
    pub path: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub id: String,
    pub agent_id: String,
    pub project_id: String,
    pub source_id: String,
    pub source_kind: String,
    pub external_id: String,
    pub key: String,
    pub title: String,
    pub url: String,
    #[serde(skip)]
    pub task_json: String,
    pub notes: Option<String>,
    pub branch: String,
    pub create_branch: bool,
    pub base_branch: Option<String>,
    pub feature: Option<FeatureLink>,
    pub session_id: Option<String>,
    pub terminal_id: Option<String>,
    pub conversation_id: Option<String>,
    pub state: String,
    pub last_status: Option<String>,
    pub queued_at: String,
    /// 1-based place in the agent's queue, for a queued card.
    pub queue_position: Option<usize>,
    /// What the agent said when its last turn ended (spec 5, the `Stop` hook).
    pub last_message: Option<String>,
    pub last_message_at: Option<String>,
    /// It asked the user something and waits for the answer (spec 5).
    pub asking: bool,
    /// The card it started stacked on (spec 6), and that card's key.
    pub stacked_on: Option<String>,
    pub stacked_on_key: Option<String>,
    /// Why it doesn't start, while it waits on a dependency (spec 6).
    pub waiting: Option<String>,
    /// Hangar paused it because a dependency went back; it comes back by
    /// itself when the dependency allows it again.
    pub dep_paused: bool,
    /// Its open merge request (spec 7), threads still waiting for an
    /// answer, and whether it was woken to work on them.
    pub mr_number: Option<i64>,
    pub pending_threads: i64,
    pub fixing: bool,
    /// Spec 8: the tip of the part below its branch sits on, and how its
    /// last update over the part below (or the base) went: `updating`,
    /// `conflict` or `current`, with a line saying over what.
    pub stack_base_sha: Option<String>,
    pub sync_state: Option<String>,
    pub sync_note: Option<String>,
    /// Spec 11: the machine of the account it runs on (`None`: this one), when
    /// that machine last said it's alive, and whether Hangar paused it because
    /// the machine went quiet (it resumes by itself when it's back).
    pub machine_id: Option<String>,
    pub remote_seen_at: Option<String>,
    pub remote_paused: bool,
}

impl Card {
    pub fn task(&self) -> Option<crate::task_sources::Task> {
        serde_json::from_str(&self.task_json).ok()
    }
}

const COLUMNS: &str = "id, agent_id, project_id, source_id, source_kind, external_id, key, title, url, task_json, notes, branch, create_branch, base_branch, feature_json, session_id, terminal_id, conversation_id, state, last_status, queued_at, last_message, last_message_at, EXISTS (SELECT 1 FROM agent_questions q WHERE q.card_id = agent_cards.id AND q.state = 'pending'), stacked_on, (SELECT s.key FROM agent_cards s WHERE s.id = agent_cards.stacked_on), waiting, dep_paused, (SELECT m.number FROM card_mrs m WHERE m.card_id = agent_cards.id), (SELECT COUNT(*) FROM mr_threads t WHERE t.card_id = agent_cards.id AND t.state = 'pending'), COALESCE((SELECT m.fixing FROM card_mrs m WHERE m.card_id = agent_cards.id), 0), stack_base_sha, sync_state, sync_note, machine_id, remote_seen_at, remote_paused";

fn row_to_card(r: &rusqlite::Row) -> rusqlite::Result<Card> {
    let feature: Option<String> = r.get(14)?;
    Ok(Card {
        id: r.get(0)?,
        agent_id: r.get(1)?,
        project_id: r.get(2)?,
        source_id: r.get(3)?,
        source_kind: r.get(4)?,
        external_id: r.get(5)?,
        key: r.get(6)?,
        title: r.get(7)?,
        url: r.get(8)?,
        task_json: r.get(9)?,
        notes: r.get(10)?,
        branch: r.get(11)?,
        create_branch: r.get(12)?,
        base_branch: r.get(13)?,
        feature: feature.and_then(|f| serde_json::from_str(&f).ok()),
        session_id: r.get(15)?,
        terminal_id: r.get(16)?,
        conversation_id: r.get(17)?,
        state: r.get(18)?,
        last_status: r.get(19)?,
        queued_at: r.get(20)?,
        queue_position: None,
        last_message: r.get(21)?,
        last_message_at: r.get(22)?,
        asking: r.get(23)?,
        stacked_on: r.get(24)?,
        stacked_on_key: r.get(25)?,
        waiting: r.get(26)?,
        dep_paused: r.get(27)?,
        mr_number: r.get(28)?,
        pending_threads: r.get(29)?,
        fixing: r.get::<_, i64>(30)? != 0,
        stack_base_sha: r.get(31)?,
        sync_state: r.get(32)?,
        sync_note: r.get(33)?,
        machine_id: r.get(34)?,
        remote_seen_at: r.get(35)?,
        remote_paused: r.get::<_, i64>(36)? != 0,
    })
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub fn get(conn: &Connection, id: &str) -> Result<Card, String> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM agent_cards WHERE id = ?1"), params![id], row_to_card)
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no card {id}"))
}

/// Cards, filtered by agent and/or project, with queue positions filled in.
pub fn list(conn: &Connection, agent_id: Option<&str>, project_id: Option<&str>) -> Result<Vec<Card>, String> {
    let mut stmt = conn
        .prepare(&format!("SELECT {COLUMNS} FROM agent_cards WHERE (?1 IS NULL OR agent_id = ?1) AND (?2 IS NULL OR project_id = ?2) ORDER BY queued_at"))
        .map_err(|e| e.to_string())?;
    let mut cards: Vec<Card> = stmt.query_map(params![agent_id, project_id], row_to_card).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    // Positions are per agent, over every project.
    let mut queues: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let mut q = conn.prepare("SELECT agent_id, id FROM agent_cards WHERE state = 'queued' ORDER BY queued_at").map_err(|e| e.to_string())?;
    for (agent, id) in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(|e| e.to_string())?.filter_map(Result::ok) {
        queues.entry(agent).or_default().push(id);
    }
    for card in &mut cards {
        card.queue_position = queues.get(&card.agent_id).and_then(|ids| ids.iter().position(|i| i == &card.id)).map(|p| p + 1);
    }
    Ok(cards)
}

/// What a card is made from.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewCard {
    pub task: crate::task_sources::Task,
    pub branch: String,
    #[serde(default)]
    pub create: bool,
    pub base_branch: Option<String>,
    pub notes: Option<String>,
    pub feature: Option<FeatureLink>,
}

/// Adds a card to the agent's queue, or returns the one it already has for
/// that task (with its notes and feature refreshed).
pub fn enqueue(conn: &Connection, agent_id: &str, project_id: &str, new: &NewCard) -> Result<Card, String> {
    // The chief (spec 12) has no cards of its own, whoever asks.
    let kind: Option<String> = conn.query_row("SELECT kind FROM agents WHERE id = ?1", params![agent_id], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
    if kind.as_deref() == Some(super::KIND_CHIEF) {
        return Err("the chief has no cards of its own: give the task to one of your agents".to_string());
    }
    let existing: Option<String> = conn
        .query_row("SELECT id FROM agent_cards WHERE agent_id = ?1 AND source_id = ?2 AND external_id = ?3", params![agent_id, new.task.source_id, new.task.external_id], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    let feature = new.feature.as_ref().map(|f| serde_json::to_string(f).unwrap_or_default());
    let notes = new.notes.as_deref().map(str::trim).filter(|n| !n.is_empty());
    let at = now();
    if let Some(id) = existing {
        conn.execute(
            "UPDATE agent_cards SET notes = COALESCE(?2, notes), feature_json = COALESCE(?3, feature_json),
               state = CASE WHEN state = 'done' THEN 'queued' ELSE state END,
               queued_at = CASE WHEN state = 'done' THEN ?4 ELSE queued_at END, updated_at = ?4 WHERE id = ?1",
            params![id, notes, feature, at],
        )
        .map_err(|e| e.to_string())?;
        return get(conn, &id);
    }
    let branch = new.branch.trim();
    if branch.is_empty() {
        return Err(format!("{}: the card needs a branch", new.task.key));
    }
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO agent_cards (id, agent_id, project_id, source_id, source_kind, external_id, key, title, url, task_json, notes, branch, create_branch, base_branch, feature_json, state, last_status, queued_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 'queued', ?16, ?17, ?17, ?17)",
        params![
            id,
            agent_id,
            project_id,
            new.task.source_id,
            new.task.source_kind,
            new.task.external_id,
            new.task.key,
            new.task.title,
            new.task.url,
            serde_json::to_string(&new.task).map_err(|e| e.to_string())?,
            notes,
            branch,
            new.create,
            new.base_branch,
            feature,
            new.task.status,
            at
        ],
    )
    .map_err(|e| e.to_string())?;
    // Where the agent works by default (spec 11): this machine, or another.
    conn.execute("UPDATE agent_cards SET machine_id = (SELECT default_machine_id FROM agents WHERE id = ?2) WHERE id = ?1", params![id, agent_id]).map_err(|e| e.to_string())?;
    get(conn, &id)
}

/// How many slots the agent's cards hold: planning or working, terminal open.
pub fn slots_used(conn: &Connection, agent_id: &str) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM agent_cards WHERE agent_id = ?1 AND terminal_id IS NOT NULL
         AND (state IN ('planning', 'working') OR (state = 'review' AND EXISTS (SELECT 1 FROM card_mrs m WHERE m.card_id = agent_cards.id AND m.fixing = 1)))",
        params![agent_id],
        |r| r.get(0),
    )
    .map_err(|e| e.to_string())
}

/// The queued cards that may start now, in order.
/// Cards waiting on a dependency are skipped (spec 6, `super::deps`).
pub fn startable(conn: &Connection, agent_id: &str, max_parallel: i64) -> Result<Vec<String>, String> {
    Ok(super::deps::startable(conn, agent_id, max_parallel)?.into_iter().map(|s| s.card_id).collect())
}

/// How a card's last update over the part below went (spec 8).
pub fn set_sync(conn: &Connection, id: &str, state: Option<&str>, note: Option<&str>) -> Result<(), String> {
    conn.execute("UPDATE agent_cards SET sync_state = ?2, sync_note = ?3, updated_at = ?4 WHERE id = ?1", params![id, state, note, now()]).map_err(|e| e.to_string())?;
    Ok(())
}

/// The tip of the part below a stacked card's branch now sits on (spec 8).
pub fn set_stack_base(conn: &Connection, id: &str, sha: Option<&str>) -> Result<(), String> {
    conn.execute("UPDATE agent_cards SET stack_base_sha = ?2 WHERE id = ?1", params![id, sha]).map_err(|e| e.to_string())?;
    Ok(())
}

/// The part below was merged (spec 8): the card no longer stacks on it and
/// goes back to `base` — or onto the card whose branch `base` is, if that one
/// isn't merged yet.
pub fn unstack(conn: &Connection, id: &str, base: &str, onto: Option<&str>) -> Result<(), String> {
    conn.execute("UPDATE agent_cards SET stacked_on = ?2, base_branch = ?3, updated_at = ?4 WHERE id = ?1", params![id, onto, base, now()]).map_err(|e| e.to_string())?;
    Ok(())
}

/// The cards stacked directly on `id`, not done yet, oldest first.
pub fn stacked_above(conn: &Connection, id: &str) -> Result<Vec<Card>, String> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM agent_cards WHERE stacked_on = ?1 AND state != 'done' ORDER BY created_at")).map_err(|e| e.to_string())?;
    let rows = stmt.query_map(params![id], row_to_card).map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/// Whether a fresh card starts stacked on another card (spec 6): its branch
/// is cut from that card's, and its merge request goes there.
pub fn set_stack(conn: &Connection, id: &str, on: Option<&str>) -> Result<(), String> {
    conn.execute("UPDATE agent_cards SET stacked_on = ?2, updated_at = ?3 WHERE id = ?1", params![id, on, now()]).map_err(|e| e.to_string())?;
    Ok(())
}

/// The branch a card's work goes back to: the card it's stacked on, or the
/// base it was given. Without either, the repository's default.
pub fn target_branch(conn: &Connection, card: &Card) -> Option<String> {
    if let Some(below) = card.stacked_on.as_deref().and_then(|id| get(conn, id).ok()) {
        return Some(below.branch);
    }
    card.base_branch.as_deref().map(|b| b.trim().trim_start_matches("origin/").to_string()).filter(|b| !b.is_empty())
}

pub fn set_state(conn: &Connection, id: &str, state: &str, by: &str, status: Option<&str>, note: &str) -> Result<(), String> {
    let before = get(conn, id)?;
    conn.execute(
        "UPDATE agent_cards SET state = ?2, last_status = COALESCE(?3, last_status), updated_at = ?4 WHERE id = ?1",
        params![id, state, status, now()],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO card_events (card_id, by_whom, from_state, to_state, status, note, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id, by, before.state, state, status, note, now()],
    )
    .map_err(|e| e.to_string())?;
    // A chain's next stage (the chief, spec 12): proposed once the card
    // first reaches review or done.
    if matches!(state, "review" | "done") && !matches!(before.state.as_str(), "review" | "done") {
        super::chief::stage_reached(conn, &get(conn, id)?)?;
    }
    // Spec 14: whoever listens to «etapa en revisión» hears it.
    if state == "review" && before.state != "review" {
        let agent = super::get(conn, &before.agent_id).map(|a| a.name).unwrap_or_default();
        let mr = conn.query_row("SELECT number, url FROM card_mrs WHERE card_id = ?1", params![id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).ok();
        let mr = mr.map(|(n, url)| format!(" — !{n} {url}")).unwrap_or_default();
        super::routing::record(conn, "stage_review", Some(&before.project_id), &format!("review:{id}"), &format!("{} «{}» de {agent} llegó a revisión{mr}.", before.key, before.title))?;
    }
    Ok(())
}

pub fn attach(conn: &Connection, id: &str, session_id: Option<&str>, terminal_id: Option<&str>, conversation_id: Option<&str>) -> Result<(), String> {
    conn.execute(
        "UPDATE agent_cards SET session_id = COALESCE(?2, session_id), terminal_id = ?3, conversation_id = COALESCE(?4, conversation_id), updated_at = ?5 WHERE id = ?1",
        params![id, session_id, terminal_id, conversation_id, now()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// The card a terminal works, if any.
pub fn for_terminal(conn: &Connection, terminal_id: &str) -> Option<Card> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM agent_cards WHERE terminal_id = ?1"), params![terminal_id], row_to_card).optional().ok().flatten()
}

/// A terminal closed: its card lets go of it (and of its slot).
pub fn detach_terminal(conn: &Connection, terminal_id: &str) -> Option<Card> {
    let card = for_terminal(conn, terminal_id)?;
    let _ = conn.execute("UPDATE agent_cards SET terminal_id = NULL, updated_at = ?2 WHERE id = ?1", params![card.id, now()]);
    Some(card)
}

/// What the agent said at the end of its turn, kept short.
pub fn set_last_message(conn: &Connection, id: &str, text: &str) -> Result<(), String> {
    const MAX: usize = 4_000;
    let text = text.trim();
    let text = if text.chars().count() > MAX { format!("{}…", text.chars().take(MAX).collect::<String>()) } else { text.to_string() };
    conn.execute("UPDATE agent_cards SET last_message = ?2, last_message_at = ?3 WHERE id = ?1", params![id, text, now()]).map_err(|e| e.to_string())?;
    Ok(())
}

/// Back in the agent's queue, ahead of everything queued (the desk's
/// `resume_card`): it starts as soon as a slot is free.
pub fn queue_first(conn: &Connection, id: &str, by: &str) -> Result<(), String> {
    let first: Option<String> = conn
        .query_row("SELECT MIN(queued_at) FROM agent_cards WHERE agent_id = (SELECT agent_id FROM agent_cards WHERE id = ?1) AND state = 'queued'", params![id], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    // Just before the first one: RFC 3339 strings order like the times.
    let at = first
        .and_then(|f| chrono::DateTime::parse_from_rfc3339(&f).ok())
        .map(|t| (t - chrono::Duration::milliseconds(1)).with_timezone(&chrono::Utc).to_rfc3339())
        .unwrap_or_else(now);
    set_state(conn, id, "queued", by, None, "back in the queue")?;
    conn.execute("UPDATE agent_cards SET queued_at = ?2 WHERE id = ?1", params![id, at]).map_err(|e| e.to_string())?;
    Ok(())
}

/// The agent's card for a task key in a project, case aside.
pub fn by_key(conn: &Connection, agent_id: &str, project_id: &str, key: &str) -> Result<Card, String> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM agent_cards WHERE agent_id = ?1 AND project_id = ?2 AND (key = ?3 COLLATE NOCASE OR external_id = ?3)"),
        params![agent_id, project_id, key.trim()],
        row_to_card,
    )
    .optional()
    .map_err(|e| e.to_string())?
    .ok_or_else(|| format!("you have no card '{key}' in this project: see `cards`"))
}

pub fn remove(conn: &Connection, id: &str) -> Result<(), String> {
    conn.execute("DELETE FROM agent_cards WHERE id = ?1", params![id]).map_err(|e| e.to_string())?;
    Ok(())
}

// ---------------------------------------------------------------- moving

/// The tracker, as moving a task needs it: read where it is, set a status.
pub trait Tracker {
    fn state(&self, task_id: &str) -> Result<crate::task_sources::clickup::TaskState, String>;
    fn set(&self, task_id: &str, status: &str) -> Result<(), String>;
}

/// ClickUp with a token.
pub struct ClickUp {
    pub api: String,
    pub token: String,
}

impl Tracker for ClickUp {
    fn state(&self, task_id: &str) -> Result<crate::task_sources::clickup::TaskState, String> {
        crate::task_sources::clickup::task_state(&self.api, &self.token, task_id)
    }
    fn set(&self, task_id: &str, status: &str) -> Result<(), String> {
        crate::task_sources::clickup::set_status(&self.api, &self.token, task_id, status)
    }
}

/// What a move did.
#[derive(Debug, Clone, PartialEq)]
pub struct Moved {
    pub from: Role,
    pub to: Role,
    pub statuses: Vec<String>,
}

/// Moves the card's task to `to`. `walk`: Hangar may go through an
/// intermediate allowed role (to do → in progress → in review); the agent
/// may only make one allowed move. Refuses a parent task, a status outside
/// the four roles (someone moved it), and any move not allowed.
pub fn move_task(card: &Card, map: &RoleMap, tracker: &dyn Tracker, to: Role, walk: bool) -> Result<Moved, String> {
    if card.source_kind != "clickup" {
        return Err(format!("{} comes from {}, which has no statuses Hangar can move: tell the user instead", card.key, card.source_kind));
    }
    if map.is_empty() {
        return Err("this project hasn't mapped its task statuses for agents (Project settings › Statuses for agents): tell the user instead".to_string());
    }
    let target = map.status(to).ok_or_else(|| format!("the '{}' role has no status in this project: tell the user instead", to.as_str()))?;
    let now = tracker.state(&card.external_id)?;
    if now.subtasks > 0 {
        return Err(format!("{} has subtasks: a parent task is never moved by an agent", card.key));
    }
    let from = map.role_of(&now.status).ok_or_else(|| {
        format!("{} is in '{}', which isn't one of your four statuses: someone moved it outside Hangar. Stop working on it and tell the user.", card.key, now.status)
    })?;
    let steps = if walk {
        path(from, to).ok_or_else(|| format!("{} can't go from '{}' to '{}'", card.key, now.status, target))?
    } else if from == to {
        Vec::new()
    } else if allowed(from, to) {
        vec![to]
    } else {
        return Err(format!(
            "moving {} from '{}' to '{}' isn't allowed. Allowed: to do → in progress, in progress → paused, in review → paused, paused → in progress, in progress → in review.",
            card.key, now.status, target
        ));
    };
    let mut statuses = Vec::new();
    for step in &steps {
        let status = map.status(*step).ok_or_else(|| format!("the '{}' role has no status in this project", step.as_str()))?;
        tracker.set(&card.external_id, status)?;
        statuses.push(status.to_string());
    }
    Ok(Moved { from, to, statuses })
}

/// When the task was moved outside Hangar: what to tell the agent, and the
/// card state that now goes with it. `None` when nothing changed.
pub fn outside_move(card: &Card, map: &RoleMap, status: &str) -> Option<(String, &'static str)> {
    if card.last_status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(status)) {
        return None;
    }
    let role = map.role_of(status);
    let state = match role {
        Some(r) => r.card_state(),
        None => "done",
    };
    let stop = !matches!(role, Some(Role::InProgress));
    let what = if stop {
        format!("Hangar: your task {} was moved to '{}' outside Hangar. It isn't in progress any more: stop working on it, don't push, and tell the user where you left it.", card.key, status)
    } else {
        format!("Hangar: your task {} was moved to '{}' outside Hangar. Carry on.", card.key, status)
    };
    Some((what, state))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::task_sources::clickup::TaskState;
    use std::cell::RefCell;

    pub(crate) fn conn() -> Connection {
        let conn = crate::agents::memory::tests::conn();
        conn.execute_batch("CREATE TABLE open_terminals (id TEXT PRIMARY KEY);").unwrap();
        conn.execute_batch(crate::db::AGENT_CARDS_DDL).unwrap();
        conn.execute_batch(crate::db::AGENT_DESK_DDL).unwrap();
        conn.execute_batch(crate::db::AGENT_DEPS_DDL).unwrap();
        conn.execute_batch(crate::db::HEARTBEAT_DDL).unwrap();
        // `set_state` looks for a chain's next stage (the chief).
        conn.execute_batch(crate::db::CHIEF_DDL).unwrap();
        // And tells whoever listens to «etapa en revisión» (spec 14).
        conn.execute_batch(crate::db::AUTONOMOUS_AGENTS_DDL).unwrap();
        conn
    }

    pub(crate) fn task(id: &str) -> crate::task_sources::Task {
        crate::task_sources::Task {
            external_id: id.into(),
            key: format!("CU-{id}"),
            title: format!("Task {id}"),
            description: "Do it".into(),
            url: format!("https://app.clickup.com/t/{id}"),
            status: Some("backlog".into()),
            status_kind: None,
            branch_hint: None,
            source_id: "src".into(),
            source_kind: "clickup".into(),
            container: None,
            suggested_branch: String::new(),
            parent: None,
            depends_on: Vec::new(),
            order: None,
            tags: Vec::new(),
        }
    }

    fn new_card(id: &str) -> NewCard {
        NewCard { task: task(id), branch: format!("feat/CU-{id}"), create: true, base_branch: Some("dev".into()), notes: None, feature: None }
    }

    fn map() -> RoleMap {
        RoleMap { todo: Some("BACKLOG".into()), in_progress: Some("em andamento".into()), paused: Some("pausa".into()), in_review: Some("verificar".into()) }
    }

    struct Fake {
        status: RefCell<String>,
        subtasks: usize,
        sets: RefCell<Vec<String>>,
    }

    impl Tracker for Fake {
        fn state(&self, _: &str) -> Result<TaskState, String> {
            Ok(TaskState { status: self.status.borrow().clone(), subtasks: self.subtasks, parent: None, kind: None })
        }
        fn set(&self, _: &str, status: &str) -> Result<(), String> {
            self.sets.borrow_mut().push(status.to_string());
            *self.status.borrow_mut() = status.to_string();
            Ok(())
        }
    }

    fn fake(status: &str) -> Fake {
        Fake { status: RefCell::new(status.into()), subtasks: 0, sets: RefCell::new(Vec::new()) }
    }

    #[test]
    fn only_five_moves_are_allowed() {
        use Role::*;
        let ok = [(Todo, InProgress), (InProgress, Paused), (InReview, Paused), (Paused, InProgress), (InProgress, InReview)];
        for from in [Todo, InProgress, Paused, InReview] {
            for to in [Todo, InProgress, Paused, InReview] {
                assert_eq!(allowed(from, to), ok.contains(&(from, to)), "{from:?} → {to:?}");
            }
        }
        assert_eq!(path(Todo, InReview), Some(vec![InProgress, InReview]));
        assert_eq!(path(Paused, InReview), Some(vec![InProgress, InReview]));
        assert_eq!(path(InReview, Todo), None);
    }

    #[test]
    fn the_queue_holds_slots_for_planning_and_working_only() {
        let conn = conn();
        let a = enqueue(&conn, "a1", "p1", &new_card("1")).unwrap();
        let b = enqueue(&conn, "a1", "p1", &new_card("2")).unwrap();
        assert_eq!(startable(&conn, "a1", 1).unwrap(), vec![a.id.clone()]);
        set_state(&conn, &a.id, "planning", "hangar", None, "").unwrap();
        attach(&conn, &a.id, Some("s1"), Some("t1"), Some("conv1")).unwrap();
        assert!(startable(&conn, "a1", 1).unwrap().is_empty(), "the one slot is taken");
        assert_eq!(list(&conn, Some("a1"), None).unwrap().iter().find(|c| c.id == b.id).unwrap().queue_position, Some(1));
        set_state(&conn, &a.id, "review", "hangar", Some("verificar"), "").unwrap();
        assert_eq!(startable(&conn, "a1", 1).unwrap(), vec![b.id.clone()], "in review frees the slot");
        set_state(&conn, &a.id, "working", "agent", None, "").unwrap();
        detach_terminal(&conn, "t1").unwrap();
        assert_eq!(startable(&conn, "a1", 1).unwrap(), vec![b.id.clone()], "a closed terminal frees it too");
        let again = enqueue(&conn, "a1", "p1", &NewCard { notes: Some("plan only".into()), ..new_card("1") }).unwrap();
        assert_eq!(again.id, a.id, "the same task is the same card");
        assert_eq!(again.notes.as_deref(), Some("plan only"));
        assert_eq!(get(&conn, &a.id).unwrap().conversation_id.as_deref(), Some("conv1"), "it remembers its session");
    }

    #[test]
    fn moving_checks_where_the_task_really_is() {
        let conn = conn();
        let card = enqueue(&conn, "a1", "p1", &new_card("1")).unwrap();
        let f = fake("Backlog");
        let moved = move_task(&card, &map(), &f, Role::InProgress, false).unwrap();
        assert_eq!((moved.from, moved.statuses.clone()), (Role::Todo, vec!["em andamento".to_string()]));
        assert!(move_task(&card, &map(), &f, Role::Todo, false).is_err(), "never back to to do");
        let f = fake("Backlog");
        assert!(move_task(&card, &map(), &f, Role::InReview, false).is_err(), "the agent makes one allowed move");
        let f = fake("Backlog");
        assert_eq!(move_task(&card, &map(), &f, Role::InReview, true).unwrap().statuses, vec!["em andamento", "verificar"], "Hangar walks allowed moves");
        let f = fake("CONCLUÍDO");
        assert!(move_task(&card, &map(), &f, Role::InReview, true).unwrap_err().contains("outside Hangar"));
        assert!(f.sets.borrow().is_empty(), "nothing set when refused");
        let parent = Fake { subtasks: 2, ..fake("em andamento") };
        assert!(move_task(&card, &map(), &parent, Role::InReview, false).unwrap_err().contains("parent"));
        let github = Card { source_kind: "github".into(), ..card.clone() };
        assert!(move_task(&github, &map(), &fake("open"), Role::InProgress, false).is_err());
        assert!(move_task(&card, &RoleMap::default(), &fake("x"), Role::InProgress, false).is_err());
    }

    #[test]
    fn a_move_outside_hangar_is_noticed_once() {
        let conn = conn();
        let mut card = enqueue(&conn, "a1", "p1", &new_card("1")).unwrap();
        card.last_status = Some("em andamento".into());
        assert!(outside_move(&card, &map(), "EM ANDAMENTO").is_none());
        let (what, state) = outside_move(&card, &map(), "pausa").unwrap();
        assert!(what.contains("stop working"));
        assert_eq!(state, "paused");
        assert_eq!(outside_move(&card, &map(), "Cancelada").unwrap().1, "done");
    }

    #[test]
    fn statuses_are_mapped_per_project_and_source() {
        let conn = conn();
        save_role_map(&conn, "p1", "src", &map()).unwrap();
        let read = role_map(&conn, "p1", "src");
        assert_eq!(read, map());
        assert_eq!(read.role_of("Verificar"), Some(Role::InReview));
        assert!(role_map(&conn, "p1", "other").is_empty());
    }

    /// The real HTTP calls, against a stand-in ClickUp: what is read, and the
    /// one write — a PUT of the status, with the token, on that task only.
    #[test]
    fn the_clickup_calls_go_where_they_should() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}/api/v2", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen2 = seen.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                seen2.lock().unwrap().push(req.clone());
                let body = if req.starts_with("GET") { r#"{"id":"9","status":{"status":"em andamento"},"subtasks":[]}"# } else { r#"{"id":"9"}"# };
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let cu = ClickUp { api, token: "pk_test".into() };
        let card = Card { last_status: Some("em andamento".into()), ..enqueue(&conn(), "a1", "p1", &new_card("9")).unwrap() };
        let m = move_task(&card, &map(), &cu, Role::InReview, false).unwrap();
        assert_eq!(m.statuses, vec!["verificar"]);
        server.join().unwrap();
        let seen = seen.lock().unwrap();
        assert!(seen[0].starts_with("GET /api/v2/task/9?include_subtasks=true"), "{}", seen[0]);
        assert!(seen[1].starts_with("PUT /api/v2/task/9 "), "{}", seen[1]);
        assert!(seen[1].to_lowercase().contains("authorization: pk_test"));
        assert!(seen[1].ends_with(r#"{"status":"verificar"}"#), "{}", seen[1]);
    }

    #[test]
    fn clickup_task_state_is_read() {
        let body = serde_json::json!({ "id": "1", "status": { "status": "em andamento" }, "parent": null, "subtasks": [{ "id": "2" }] });
        let s = crate::task_sources::clickup::parse_task_state(&body).unwrap();
        assert_eq!((s.status.as_str(), s.subtasks, s.parent), ("em andamento", 1, None));
    }

    #[test]
    fn a_card_goes_back_to_the_card_below_or_to_its_base() {
        let conn = conn();
        let below = enqueue(&conn, "a1", "p1", &NewCard { base_branch: None, ..new_card("1") }).unwrap();
        let mut with_base = new_card("2");
        with_base.base_branch = Some("origin/dev".into());
        let card = enqueue(&conn, "a1", "p1", &with_base).unwrap();
        assert_eq!(target_branch(&conn, &card).as_deref(), Some("dev"));
        set_stack(&conn, &card.id, Some(&below.id)).unwrap();
        let card = get(&conn, &card.id).unwrap();
        assert_eq!(card.stacked_on_key.as_deref(), Some("CU-1"));
        assert_eq!(target_branch(&conn, &card), Some(below.branch.clone()));
        assert_eq!(target_branch(&conn, &below), None, "no base: the repository's default");
    }
}
