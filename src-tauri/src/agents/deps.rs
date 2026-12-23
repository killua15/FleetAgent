//! Dependencies between tasks (spec 6).
//!
//! An arrow "102 waits on 101" comes from the tracker (ClickUp's "waiting
//! on"), from a parent's subtasks in order, from the desk
//! (`propose_dependency`) or from the user. Arrows start *proposed*; only the
//! user approves them, in Hangar — never the desk. What a card may do about an
//! approved arrow depends on the status of the task it waits on, through
//! rules the user sets per project (`dep_rules`): wait, start stacked on its
//! branch, start from the base, stop, or ask.
//!
//! Hangar only *reads* the tracker here. The only tasks that ever move are
//! the cards' own, with spec 4's transitions (`super::board::pause_card`).

use super::cards::{self, Card, Role, RoleMap};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// At most this many unmerged parts stacked one on another.
pub const STACK_LIMIT: usize = 4;
/// How often the statuses are read while cards are active.
const EVERY: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Wait,
    Stack,
    Base,
    Stop,
    Ask,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Wait => "wait",
            Action::Stack => "stack",
            Action::Base => "base",
            Action::Stop => "stop",
            Action::Ask => "ask",
        }
    }
    pub fn parse(s: &str) -> Option<Action> {
        Some(match s {
            "wait" => Action::Wait,
            "stack" => Action::Stack,
            "base" => Action::Base,
            "stop" => Action::Stop,
            "ask" => Action::Ask,
            _ => return None,
        })
    }
}

/// What happens by default to the cards waiting on a task in `status`: done
/// or closed → from the base; the "in review" role → stacked; the "paused"
/// role → stop; anything else → wait. Nothing asks unless the user says so.
pub fn default_action(status: &str, kind: Option<&str>, map: &RoleMap) -> Action {
    if matches!(kind, Some("done" | "closed")) {
        return Action::Base;
    }
    match map.role_of(status) {
        Some(Role::InReview) => Action::Stack,
        Some(Role::Paused) => Action::Stop,
        _ => Action::Wait,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Edge {
    pub source_id: String,
    /// The task that waits.
    pub task_id: String,
    /// The task it waits on.
    pub depends_on: String,
    pub origin: String,
    pub state: String,
    pub mode: String,
    pub reason: Option<String>,
}

/// The last status read of a task the graph touches.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Seen {
    pub key: String,
    pub title: String,
    pub status: Option<String>,
    pub kind: Option<String>,
}

/// One key for a task across sources: ids of two trackers can collide.
pub fn k(source_id: &str, external_id: &str) -> String {
    format!("{source_id}\u{1}{external_id}")
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

// ---------------------------------------------------------------- store

pub fn edges(conn: &Connection, project_id: &str) -> Result<Vec<Edge>, String> {
    let mut stmt = conn
        .prepare("SELECT source_id, task_id, depends_on, origin, state, mode, reason FROM task_deps WHERE project_id = ?1 ORDER BY created_at")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![project_id], |r| {
            Ok(Edge { source_id: r.get(0)?, task_id: r.get(1)?, depends_on: r.get(2)?, origin: r.get(3)?, state: r.get(4)?, mode: r.get(5)?, reason: r.get(6)? })
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

pub fn record_seen(conn: &Connection, project_id: &str, task: &crate::task_sources::Task) -> Result<(), String> {
    conn.execute(
        "INSERT INTO task_status_seen (project_id, source_id, external_id, key, title, status, status_kind, read_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (project_id, source_id, external_id) DO UPDATE SET key = ?4, title = ?5, status = ?6, status_kind = ?7, read_at = ?8",
        params![project_id, task.source_id, task.external_id, task.key, task.title, task.status, task.status_kind, now()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn seen(conn: &Connection, project_id: &str) -> Result<HashMap<String, Seen>, String> {
    let mut stmt = conn
        .prepare("SELECT source_id, external_id, key, title, status, status_kind FROM task_status_seen WHERE project_id = ?1")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![project_id], |r| {
            Ok((k(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?), Seen { key: r.get(2)?, title: r.get(3)?, status: r.get(4)?, kind: r.get(5)? }))
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

/// Inserts an arrow unless the pair is already known, either way. A rejected
/// arrow stays rejected: it isn't brought back.
fn insert_arrow(conn: &Connection, project_id: &str, source_id: &str, task: &str, on: &str, origin: &str, reason: Option<&str>) -> Result<bool, String> {
    if task == on {
        return Ok(false);
    }
    let known: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM task_deps WHERE project_id = ?1 AND source_id = ?2 AND ((task_id = ?3 AND depends_on = ?4) OR (task_id = ?4 AND depends_on = ?3)))",
            params![project_id, source_id, task, on],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if known {
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO task_deps (project_id, source_id, task_id, depends_on, origin, state, mode, reason, created_at, decided_at, notified) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'auto', ?7, ?8, ?9, ?10)",
        params![project_id, source_id, task, on, origin, if trusted(origin) { "approved" } else { "proposed" }, reason, now(), trusted(origin).then(now), trusted(origin) as i64],
    )
    .map_err(|e| e.to_string())?;
    Ok(true)
}

/// Arrows the user already drew in their tracker ("waiting on", the
/// subtasks' order) need no second yes in Hangar: they're approved as they
/// come. Only an agent's arrow waits for the user (in Hangar or the chat).
pub fn trusted(origin: &str) -> bool {
    matches!(origin, "tracker" | "subtasks")
}

/// What a read of the tracker tells: the statuses, the "waiting on" arrows,
/// and each parent's subtasks as a chain in their order. Returns how many
/// arrows are new.
pub fn observe(conn: &Connection, project_id: &str, tasks: &[crate::task_sources::Task]) -> Result<usize, String> {
    let mut new = 0;
    for task in tasks {
        record_seen(conn, project_id, task)?;
        for on in &task.depends_on {
            if insert_arrow(conn, project_id, &task.source_id, &task.external_id, on, "tracker", None)? {
                new += 1;
            }
        }
    }
    let mut siblings: HashMap<(String, String), Vec<&crate::task_sources::Task>> = HashMap::new();
    for task in tasks {
        if let Some(parent) = &task.parent {
            siblings.entry((task.source_id.clone(), parent.clone())).or_default().push(task);
        }
    }
    for ((source, _), mut list) in siblings {
        if list.len() < 2 || list.iter().any(|t| t.order.is_none()) {
            continue;
        }
        list.sort_by(|a, b| a.order.partial_cmp(&b.order).unwrap_or(std::cmp::Ordering::Equal));
        for pair in list.windows(2) {
            if insert_arrow(conn, project_id, &source, &pair[1].external_id, &pair[0].external_id, "subtasks", None)? {
                new += 1;
            }
        }
    }
    // The tracker's arrows from before they were trusted.
    conn.execute(
        "UPDATE task_deps SET state = 'approved', decided_at = ?2, notified = 1 WHERE project_id = ?1 AND state = 'proposed' AND origin IN ('tracker', 'subtasks')",
        params![project_id, now()],
    )
    .map_err(|e| e.to_string())?;
    Ok(new)
}

/// An arrow the desk proposes. Refused when the user already rejected it.
pub fn propose(conn: &Connection, project_id: &str, source_id: &str, task: &str, on: &str, reason: &str) -> Result<bool, String> {
    let state: Option<String> = conn
        .query_row(
            "SELECT state FROM task_deps WHERE project_id = ?1 AND source_id = ?2 AND task_id = ?3 AND depends_on = ?4",
            params![project_id, source_id, task, on],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    match state.as_deref() {
        Some("rejected") => Err("the user rejected that dependency before: don't propose it again".into()),
        Some(_) => Ok(false),
        None => insert_arrow(conn, project_id, source_id, task, on, "agent", Some(reason.trim())),
    }
}

/// The user's answer about one arrow (or a new one of theirs).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EdgeDecision {
    pub source_id: String,
    pub task_id: String,
    pub depends_on: String,
    pub state: String,
    #[serde(default)]
    pub mode: Option<String>,
}

pub fn decide_edges(conn: &Connection, project_id: &str, decisions: &[EdgeDecision]) -> Result<(), String> {
    for d in decisions {
        if !matches!(d.state.as_str(), "approved" | "rejected") {
            return Err(format!("'{}' isn't a decision", d.state));
        }
        let mode = d.mode.as_deref().unwrap_or("auto");
        if !matches!(mode, "auto" | "merge") {
            return Err(format!("'{mode}' isn't a mode"));
        }
        if d.task_id == d.depends_on {
            return Err("a task can't wait on itself".into());
        }
        conn.execute(
            "INSERT INTO task_deps (project_id, source_id, task_id, depends_on, origin, state, mode, created_at, decided_at, notified) VALUES (?1, ?2, ?3, ?4, 'user', ?5, ?6, ?7, ?7, 1)
             ON CONFLICT (project_id, source_id, task_id, depends_on) DO UPDATE SET state = ?5, mode = ?6, decided_at = ?7, notified = 1",
            params![project_id, d.source_id, d.task_id, d.depends_on, d.state, mode, now()],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn rules(conn: &Connection, project_id: &str, source_id: &str) -> HashMap<String, Action> {
    let Ok(mut stmt) = conn.prepare("SELECT status, action FROM dep_rules WHERE project_id = ?1 AND source_id = ?2") else { return HashMap::new() };
    stmt.query_map(params![project_id, source_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map(|rows| rows.filter_map(Result::ok).filter_map(|(s, a)| Some((s.to_lowercase(), Action::parse(&a)?))).collect())
        .unwrap_or_default()
}

pub fn save_rules(conn: &Connection, project_id: &str, source_id: &str, rules: &HashMap<String, Action>) -> Result<(), String> {
    conn.execute("DELETE FROM dep_rules WHERE project_id = ?1 AND source_id = ?2", params![project_id, source_id]).map_err(|e| e.to_string())?;
    for (status, action) in rules {
        conn.execute(
            "INSERT INTO dep_rules (project_id, source_id, status, action) VALUES (?1, ?2, ?3, ?4)",
            params![project_id, source_id, status.to_lowercase(), action.as_str()],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The action for a status: the user's rule, or the default.
pub struct Rules {
    per_source: HashMap<String, (HashMap<String, Action>, RoleMap)>,
}

impl Rules {
    pub fn load(conn: &Connection, project_id: &str, sources: impl IntoIterator<Item = String>) -> Rules {
        let per_source = sources.into_iter().map(|s| (s.clone(), (rules(conn, project_id, &s), cards::role_map(conn, project_id, &s)))).collect();
        Rules { per_source }
    }
    pub fn action(&self, source_id: &str, status: &str, kind: Option<&str>) -> Action {
        match self.per_source.get(source_id) {
            Some((rules, map)) => rules.get(&status.to_lowercase()).copied().unwrap_or_else(|| default_action(status, kind, map)),
            None => default_action(status, kind, &RoleMap::default()),
        }
    }
}

// ---------------------------------------------------------------- deciding

/// A card of the project, as the graph sees it.
#[derive(Debug, Clone)]
pub struct CardRef {
    pub id: String,
    pub key: String,
    pub branch: String,
    /// The task of the card it started stacked on.
    pub stacked_on_task: Option<String>,
}

pub struct World<'a> {
    pub edges: &'a [Edge],
    pub seen: &'a HashMap<String, Seen>,
    /// By `k(source, external_id)`.
    pub cards: &'a HashMap<String, CardRef>,
    pub rules: &'a Rules,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Ready,
    Stacked { on: String, branch: String, key: String },
    Wait(String),
    Stop(String),
    Ask(String),
}

impl<'a> World<'a> {
    fn key_of(&self, source: &str, id: &str) -> String {
        self.seen.get(&k(source, id)).map(|s| s.key.clone()).or_else(|| self.cards.get(&k(source, id)).map(|c| c.key.clone())).unwrap_or_else(|| id.to_string())
    }

    /// What an approved arrow to `on` allows, with the status for the reason.
    fn allows(&self, edge: &Edge) -> Option<(Action, String)> {
        let seen = self.seen.get(&k(&edge.source_id, &edge.depends_on))?;
        let status = seen.status.clone()?;
        let mut action = self.rules.action(&edge.source_id, &status, seen.kind.as_deref());
        if action == Action::Stack && edge.mode == "merge" {
            action = Action::Wait;
        }
        Some((action, status))
    }

    /// The path of a cycle through `start` over the arrows not rejected, if any.
    pub fn cycle_through(&self, source: &str, start: &str) -> Option<Vec<String>> {
        let mut path = vec![start.to_string()];
        let mut seen = HashSet::new();
        fn walk(w: &World, source: &str, start: &str, path: &mut Vec<String>, seen: &mut HashSet<String>) -> bool {
            let at = path.last().cloned().unwrap_or_default();
            for e in w.edges.iter().filter(|e| e.source_id == source && e.task_id == at && e.state != "rejected") {
                if e.depends_on == start {
                    return true;
                }
                if seen.insert(e.depends_on.clone()) {
                    path.push(e.depends_on.clone());
                    if walk(w, source, start, path, seen) {
                        return true;
                    }
                    path.pop();
                }
            }
            false
        }
        if walk(self, source, start, &mut path, &mut seen) {
            path.push(start.to_string());
            Some(path.iter().map(|id| self.key_of(source, id)).collect())
        } else {
            None
        }
    }

    /// How many unmerged parts a card stacked on `card` would have below it.
    fn stack_depth(&self, source: &str, card_task: &str) -> usize {
        let mut depth = 1;
        let mut at = card_task.to_string();
        let mut visited = HashSet::new();
        while visited.insert(at.clone()) {
            let Some(below) = self.cards.get(&k(source, &at)).and_then(|c| c.stacked_on_task.clone()) else { break };
            let edge = Edge { source_id: source.into(), task_id: at.clone(), depends_on: below.clone(), origin: String::new(), state: "approved".into(), mode: "auto".into(), reason: None };
            match self.allows(&edge) {
                Some((Action::Base, _)) | None => break,
                Some(_) => {
                    depth += 1;
                    at = below;
                }
            }
        }
        depth
    }

    /// Whether a card for `task` may start (`running == false`) or keep
    /// going (`running == true`).
    pub fn decide(&self, source: &str, task: &str, running: bool) -> Decision {
        let incoming: Vec<&Edge> = self.edges.iter().filter(|e| e.source_id == source && e.task_id == task && e.state != "rejected").collect();
        if incoming.is_empty() {
            return Decision::Ready;
        }
        if !running {
            if incoming.iter().any(|e| e.state == "proposed") {
                return Decision::Wait("espera que apruebes una dependencia (✅/❌)".into());
            }
            if let Some(cycle) = self.cycle_through(source, task) {
                return Decision::Wait(format!("cycle: {}", cycle.join(" → ")));
            }
        }
        let mut stop = None;
        let mut ask = None;
        let mut wait = None;
        let mut stacks: Vec<(&CardRef, String)> = Vec::new();
        for edge in incoming.iter().filter(|e| e.state == "approved") {
            let key = self.key_of(source, &edge.depends_on);
            let Some((action, status)) = self.allows(edge) else {
                if !running {
                    wait.get_or_insert(format!("{key} can't be read"));
                }
                continue;
            };
            match action {
                Action::Base => {}
                Action::Stack => match self.cards.get(&k(source, &edge.depends_on)) {
                    Some(card) => stacks.push((card, key)),
                    // A colleague's task: its branch isn't known, so nothing
                    // stacks on it — it waits until the task is done.
                    None => {
                        wait.get_or_insert(format!("waits for {key} ({status}) to be done"));
                    }
                },
                Action::Wait if edge.mode == "merge" && self.cards.contains_key(&k(source, &edge.depends_on)) => {
                    wait.get_or_insert(format!("waits for {key} to be merged"));
                }
                Action::Wait => {
                    wait.get_or_insert(format!("waits for {key} ({status})"));
                }
                Action::Stop => {
                    stop.get_or_insert(format!("{key} is {status}"));
                }
                Action::Ask => {
                    ask.get_or_insert(format!("{key} is {status}: what should happen to this one?"));
                }
            }
        }
        if running {
            // It already started: what was a go when it started and is a
            // wait now means the dependency went back.
            if let Some(reason) = stop.or(wait) {
                return Decision::Stop(reason);
            }
            return ask.map(Decision::Ask).unwrap_or(Decision::Ready);
        }
        if let Some(reason) = stop.or(wait) {
            return Decision::Wait(reason);
        }
        if let Some(reason) = ask {
            return Decision::Ask(reason);
        }
        match stacks.as_slice() {
            [] => Decision::Ready,
            [(card, key)] => {
                let below = self.stack_depth(source, &card_task_of(self, card).unwrap_or_default());
                if below >= STACK_LIMIT {
                    Decision::Wait(format!("stack limit: {STACK_LIMIT} unmerged parts below"))
                } else {
                    Decision::Stacked { on: card.id.clone(), branch: card.branch.clone(), key: key.clone() }
                }
            }
            more => Decision::Wait(format!("{} aren't merged yet: it can't start from two branches", more.iter().map(|(_, key)| key.as_str()).collect::<Vec<_>>().join(" and "))),
        }
    }
}

fn card_task_of(w: &World, card: &CardRef) -> Option<String> {
    w.cards.iter().find(|(_, c)| c.id == card.id).and_then(|(key, _)| key.split('\u{1}').nth(1).map(str::to_string))
}

// ---------------------------------------------------------------- the project's world

pub struct Loaded {
    pub edges: Vec<Edge>,
    pub seen: HashMap<String, Seen>,
    pub cards: HashMap<String, CardRef>,
    pub rules: Rules,
}

impl Loaded {
    pub fn load(conn: &Connection, project_id: &str) -> Result<Loaded, String> {
        let edges = edges(conn, project_id)?;
        let seen = seen(conn, project_id)?;
        let all = cards::list(conn, None, Some(project_id))?;
        let by_id: HashMap<&str, &Card> = all.iter().map(|c| (c.id.as_str(), c)).collect();
        let cards = all
            .iter()
            .map(|c| {
                let below = c.stacked_on.as_deref().and_then(|id| by_id.get(id)).map(|b| b.external_id.clone());
                (k(&c.source_id, &c.external_id), CardRef { id: c.id.clone(), key: c.key.clone(), branch: c.branch.clone(), stacked_on_task: below })
            })
            .collect();
        let mut sources: HashSet<String> = edges.iter().map(|e| e.source_id.clone()).collect();
        sources.extend(all.iter().map(|c| c.source_id.clone()));
        let rules = Rules::load(conn, project_id, sources);
        Ok(Loaded { edges, seen, cards, rules })
    }

    pub fn world(&self) -> World<'_> {
        World { edges: &self.edges, seen: &self.seen, cards: &self.cards, rules: &self.rules }
    }
}

/// A queued card that may start now, and what it stacks on.
#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    pub card_id: String,
    pub stack: Option<(String, String, String)>,
}

fn set_waiting(conn: &Connection, id: &str, reason: Option<&str>) -> Result<(), String> {
    conn.execute("UPDATE agent_cards SET waiting = ?2 WHERE id = ?1 AND waiting IS NOT ?2", params![id, reason]).map_err(|e| e.to_string())?;
    Ok(())
}

/// The agent's queued cards that may start now, in queue order, up to its
/// free slots. A card that waits on a dependency doesn't hold the ones
/// behind it, and the reason it waits is written on it.
pub fn startable(conn: &Connection, agent_id: &str, max_parallel: i64) -> Result<Vec<Start>, String> {
    let mut free = (max_parallel.max(1) - cards::slots_used(conn, agent_id)?).max(0);
    let queued: Vec<Card> = cards::list(conn, Some(agent_id), None)?.into_iter().filter(|c| c.state == "queued").collect();
    let mut worlds: HashMap<String, Loaded> = HashMap::new();
    let mut out = Vec::new();
    for card in queued {
        if !worlds.contains_key(&card.project_id) {
            worlds.insert(card.project_id.clone(), Loaded::load(conn, &card.project_id)?);
        }
        let decision = worlds[&card.project_id].world().decide(&card.source_id, &card.external_id, false);
        match decision {
            Decision::Ready | Decision::Stacked { .. } => {
                set_waiting(conn, &card.id, None)?;
                if free > 0 {
                    free -= 1;
                    let stack = match decision {
                        Decision::Stacked { on, branch, key } => Some((on, branch, key)),
                        _ => None,
                    };
                    out.push(Start { card_id: card.id, stack });
                }
            }
            Decision::Wait(reason) | Decision::Stop(reason) => set_waiting(conn, &card.id, Some(&reason))?,
            Decision::Ask(reason) => set_waiting(conn, &card.id, Some(&format!("asks you: {reason}")))?,
        }
    }
    Ok(out)
}

/// What a fresh read changes for the cards of a project.
#[derive(Debug, Default)]
pub struct Review {
    /// Working cards whose dependency went back: pause them.
    pub pause: Vec<(Card, String)>,
    /// Cards Hangar paused for a dependency that now allows them.
    pub resume: Vec<Card>,
    /// Cards waiting on a status set to "ask".
    pub ask: Vec<(Card, String)>,
}

pub fn review(conn: &Connection, project_id: &str) -> Result<Review, String> {
    let loaded = Loaded::load(conn, project_id)?;
    let world = loaded.world();
    let mut out = Review::default();
    for card in cards::list(conn, None, Some(project_id))? {
        match card.state.as_str() {
            "planning" | "working" => match world.decide(&card.source_id, &card.external_id, true) {
                Decision::Stop(reason) => out.pause.push((card, reason)),
                Decision::Ask(reason) => out.ask.push((card, reason)),
                _ => {}
            },
            "paused" if card.dep_paused => match world.decide(&card.source_id, &card.external_id, false) {
                Decision::Ready | Decision::Stacked { .. } => out.resume.push(card),
                Decision::Wait(reason) | Decision::Stop(reason) => set_waiting(conn, &card.id, Some(&reason))?,
                Decision::Ask(reason) => out.ask.push((card, reason)),
            },
            "queued" => {
                if let Decision::Ask(reason) = world.decide(&card.source_id, &card.external_id, false) {
                    out.ask.push((card, reason));
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Arrows proposed and not told yet that touch a card that isn't done.
/// The proposed arrows touching live cards not yet told: each is announced
/// once, with ✅/❌.
fn untold_proposals(conn: &Connection, project_id: &str) -> Result<Vec<Edge>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT d.source_id, d.task_id, d.depends_on, d.origin, d.state, d.mode, d.reason FROM task_deps d WHERE d.project_id = ?1 AND d.state = 'proposed' AND d.notified = 0
               AND EXISTS (SELECT 1 FROM agent_cards c WHERE c.project_id = d.project_id AND c.source_id = d.source_id AND c.state != 'done' AND c.external_id IN (d.task_id, d.depends_on))",
        )
        .map_err(|e| e.to_string())?;
    let rows: Vec<Edge> = stmt
        .query_map(params![project_id], |r| {
            Ok(Edge { source_id: r.get(0)?, task_id: r.get(1)?, depends_on: r.get(2)?, origin: r.get(3)?, state: r.get(4)?, mode: r.get(5)?, reason: r.get(6)? })
        })
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    if !rows.is_empty() {
        conn.execute("UPDATE task_deps SET notified = 1 WHERE project_id = ?1 AND state = 'proposed'", params![project_id]).map_err(|e| e.to_string())?;
    }
    Ok(rows)
}

/// The chats' id for one arrow.
pub fn approval_ref(project_id: &str, e: &Edge) -> String {
    format!("{project_id}|{}|{}|{}", e.source_id, e.task_id, e.depends_on)
}

/// How an arrow reads in a chat: "CE-2.4 espera a CE-2.3".
pub fn arrow_title(seen: &HashMap<String, Seen>, e: &Edge) -> String {
    let name = |id: &str| seen.get(&k(&e.source_id, id)).map(|s| if s.title.is_empty() { s.key.clone() } else { format!("{} «{}»", s.key, s.title) }).unwrap_or_else(|| id.to_string());
    format!("🔗 Dependencia propuesta: {} espera a {}", name(&e.task_id), name(&e.depends_on))
}

/// ✅/❌ on an arrow's message in a chat. `id` is `approval_ref`'s.
pub fn decide_from_chat<R: Runtime>(app: &AppHandle<R>, id: &str, allow: bool) -> Result<String, String> {
    let mut parts = id.splitn(4, '|');
    let (Some(project), Some(source), Some(task), Some(on)) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err("not an arrow".into());
    };
    let pending = with_conn(app, |c| edges(c, project))?.into_iter().any(|e| e.source_id == source && e.task_id == task && e.depends_on == on && e.state == "proposed");
    if !pending {
        return Err("no longer pending".into());
    }
    let state = if allow { "approved" } else { "rejected" };
    with_conn(app, |c| decide_edges(c, project, &[EdgeDecision { source_id: source.into(), task_id: task.into(), depends_on: on.into(), state: state.into(), mode: None }]))?;
    evaluate(app, project)?;
    Ok(if allow { "la tarjeta sigue según tus reglas".into() } else { "la tarjeta ya no la espera".into() })
}

// ---------------------------------------------------------------- the graph, for the screens and the desk

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeCard {
    pub id: String,
    pub agent_id: String,
    pub state: String,
    pub waiting: Option<String>,
    pub stacked_on_key: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphNode {
    pub source_id: String,
    pub external_id: String,
    pub key: String,
    pub title: String,
    pub status: Option<String>,
    pub readable: bool,
    pub depth: usize,
    pub card: Option<NodeCard>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    #[serde(flatten)]
    pub edge: Edge,
    pub task_key: String,
    pub depends_on_key: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphView {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub cycles: Vec<Vec<String>>,
    pub proposed: usize,
}

/// A task, by source and external id.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct TaskRef {
    pub source_id: String,
    pub external_id: String,
}

/// The part of the graph that touches `tasks` (every arrow reachable from
/// them, either way), or, without tasks, the part that touches the
/// project's cards that aren't done.
pub fn graph(conn: &Connection, project_id: &str, tasks: &[TaskRef]) -> Result<GraphView, String> {
    let loaded = Loaded::load(conn, project_id)?;
    let world = loaded.world();
    let all_cards = cards::list(conn, None, Some(project_id))?;
    let mut start: Vec<String> = tasks.iter().map(|t| k(&t.source_id, &t.external_id)).collect();
    if tasks.is_empty() {
        start = all_cards.iter().filter(|c| c.state != "done").map(|c| k(&c.source_id, &c.external_id)).collect();
    }
    let mut nodes: Vec<String> = Vec::new();
    let mut set: HashSet<String> = HashSet::new();
    let mut todo = start.clone();
    while let Some(at) = todo.pop() {
        if !set.insert(at.clone()) {
            continue;
        }
        nodes.push(at.clone());
        for e in &loaded.edges {
            let (a, b) = (k(&e.source_id, &e.task_id), k(&e.source_id, &e.depends_on));
            if a == at && e.state != "rejected" {
                todo.push(b);
            } else if b == at && e.state != "rejected" {
                todo.push(a);
            }
        }
    }
    let in_view = |e: &Edge| set.contains(&k(&e.source_id, &e.task_id)) && set.contains(&k(&e.source_id, &e.depends_on));
    let view_edges: Vec<&Edge> = loaded.edges.iter().filter(|e| in_view(e)).collect();
    // Depth: the longest chain of arrows (not rejected) below a node.
    let mut depth: HashMap<String, usize> = HashMap::new();
    fn depth_of(at: &str, edges: &[&Edge], memo: &mut HashMap<String, usize>, stack: &mut HashSet<String>) -> usize {
        if let Some(d) = memo.get(at) {
            return *d;
        }
        if !stack.insert(at.to_string()) {
            return 0;
        }
        let d = edges
            .iter()
            .filter(|e| e.state != "rejected" && k(&e.source_id, &e.task_id) == at)
            .map(|e| 1 + depth_of(&k(&e.source_id, &e.depends_on), edges, memo, stack))
            .max()
            .unwrap_or(0);
        stack.remove(at);
        memo.insert(at.to_string(), d);
        d
    }
    for n in &nodes {
        depth_of(n, &view_edges, &mut depth, &mut HashSet::new());
    }
    let mut out_nodes: Vec<GraphNode> = nodes
        .iter()
        .map(|n| {
            let (source, ext) = n.split_once('\u{1}').unwrap_or(("", n));
            let seen = loaded.seen.get(n).cloned().unwrap_or_default();
            let card = all_cards.iter().filter(|c| c.source_id == source && c.external_id == ext).max_by_key(|c| c.state != "done").map(|c| NodeCard {
                id: c.id.clone(),
                agent_id: c.agent_id.clone(),
                state: c.state.clone(),
                waiting: c.waiting.clone(),
                stacked_on_key: c.stacked_on_key.clone(),
            });
            GraphNode {
                source_id: source.to_string(),
                external_id: ext.to_string(),
                key: world.key_of(source, ext),
                title: if seen.title.is_empty() { all_cards.iter().find(|c| c.source_id == source && c.external_id == ext).map(|c| c.title.clone()).unwrap_or_default() } else { seen.title },
                readable: seen.status.is_some(),
                status: seen.status,
                depth: depth.get(n).copied().unwrap_or(0),
                card,
            }
        })
        .collect();
    out_nodes.sort_by(|a, b| a.depth.cmp(&b.depth).then(a.key.cmp(&b.key)));
    let mut cycles: Vec<Vec<String>> = Vec::new();
    for n in &out_nodes {
        if let Some(c) = world.cycle_through(&n.source_id, &n.external_id) {
            let mut sorted = c.clone();
            sorted.sort();
            if !cycles.iter().any(|known| {
                let mut s = known.clone();
                s.sort();
                s == sorted
            }) {
                cycles.push(c);
            }
        }
    }
    let edges_out: Vec<GraphEdge> = view_edges
        .iter()
        .map(|e| GraphEdge { edge: (*e).clone(), task_key: world.key_of(&e.source_id, &e.task_id), depends_on_key: world.key_of(&e.source_id, &e.depends_on) })
        .collect();
    let proposed = edges_out.iter().filter(|e| e.edge.state == "proposed").count();
    Ok(GraphView { nodes: out_nodes, edges: edges_out, cycles, proposed })
}

/// The graph as text, for the desk.
pub fn describe(view: &GraphView) -> String {
    if view.edges.is_empty() {
        return "No dependencies between your cards. Propose one with propose_dependency when a task needs another first.".into();
    }
    let mut lines = Vec::new();
    for e in &view.edges {
        let state = match e.edge.state.as_str() {
            "approved" => "",
            "proposed" => " — proposed, waiting for the user's ✅/❌ (chat or Hangar)",
            _ => " — rejected by the user",
        };
        let mode = if e.edge.mode == "merge" { " (always waits for the merge)" } else { "" };
        let origin = match e.edge.origin.as_str() {
            "tracker" => "tracker",
            "subtasks" => "subtask order",
            "agent" => "proposed by an agent",
            _ => "the user",
        };
        lines.push(format!("- {} waits on {}{mode} [{origin}]{state}", e.task_key, e.depends_on_key));
    }
    for n in &view.nodes {
        let status = n.status.clone().unwrap_or_else(|| "can't be read".into());
        let card = n.card.as_ref().map(|c| {
            let extra = c.waiting.clone().map(|w| format!(", {w}")).or_else(|| c.stacked_on_key.clone().map(|s| format!(", stacked on {s}"))).unwrap_or_default();
            format!(" · card {}{extra}", c.state)
        });
        lines.push(format!("  {} «{}» — {status}{}", n.key, n.title, card.unwrap_or_default()));
    }
    for c in &view.cycles {
        lines.push(format!("! cycle: {} — the user has to remove one arrow", c.join(" → ")));
    }
    lines.join("\n")
}

// ---------------------------------------------------------------- reading and acting (with the app)

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.state::<crate::db::DbConnection>();
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

/// Reads the project's tasks (never writes) and records statuses and arrows.
/// The tasks a dependency points to outside the board are read one by one.
pub fn refresh<R: Runtime>(app: &AppHandle<R>, project_id: &str) -> Result<(), String> {
    let db = app.state::<crate::db::DbConnection>();
    // `fetch_project` records what it saw (`observe`).
    let fetched = crate::task_sources::fetch_project(&db, project_id)?;
    let missing: Vec<(String, String)> = with_conn(app, |c| {
        let seen = seen(c, project_id)?;
        Ok(edges(c, project_id)?
            .into_iter()
            .filter(|e| e.state != "rejected")
            .flat_map(|e| [(e.source_id.clone(), e.depends_on.clone()), (e.source_id, e.task_id)])
            .filter(|(s, id)| !fetched.tasks.iter().any(|t| &t.source_id == s && &t.external_id == id) || !seen.contains_key(&k(s, id)))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect())
    })?;
    for (source, id) in missing {
        let kind: Option<String> = with_conn(app, |c| c.query_row("SELECT kind FROM task_sources WHERE id = ?1", params![source], |r| r.get(0)).optional().map_err(|e| e.to_string()))?;
        if kind.as_deref() != Some("clickup") {
            continue;
        }
        let Ok(token) = crate::task_sources::credential_for(&db, &source) else { continue };
        match crate::task_sources::clickup::task_summary(crate::task_sources::clickup::API_ROOT, &token, &id, &source) {
            Ok(task) => with_conn(app, |c| record_seen(c, project_id, &task))?,
            Err(e) => log::info!("deps: could not read {id}: {e}"),
        }
    }
    Ok(())
}

static ASKED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Acts on a fresh read: pauses what must stop, brings back what may go on,
/// tells about proposals and questions, and moves the queues.
pub fn evaluate<R: Runtime>(app: &AppHandle<R>, project_id: &str) -> Result<(), String> {
    let review = with_conn(app, |c| review(c, project_id))?;
    let mut agents: HashSet<String> = HashSet::new();
    for (card, reason) in &review.pause {
        let note = format!("paused by Hangar: {reason}");
        match super::board::pause_card(app, card, "hangar", &note) {
            Ok(said) => {
                let _ = with_conn(app, |c| {
                    c.execute("UPDATE agent_cards SET dep_paused = 1, waiting = ?2 WHERE id = ?1", params![card.id, reason]).map_err(|e| e.to_string())?;
                    Ok(())
                });
                let body = format!("{reason}. It comes back by itself when that allows it{}.", said.iter().map(|s| format!("; {s}")).collect::<String>());
                crate::notifications::record(app, crate::notifications::kind::TASK, |_| true, &format!("{} paused: its dependency went back", card.key), &body, crate::notifications::Target::new("deps", project_id));
            }
            Err(e) => log::warn!("deps: could not pause {}: {e}", card.key),
        }
        agents.insert(card.agent_id.clone());
    }
    for card in &review.resume {
        let _ = with_conn(app, |c| {
            c.execute("UPDATE agent_cards SET dep_paused = 0, waiting = NULL WHERE id = ?1", params![card.id]).map_err(|e| e.to_string())?;
            cards::queue_first(c, &card.id, "hangar")
        });
        agents.insert(card.agent_id.clone());
    }
    for (card, reason) in &review.ask {
        let fresh = ASKED.lock().map(|mut g| g.get_or_insert_with(HashSet::new).insert(format!("{}|{reason}", card.id))).unwrap_or(false);
        if fresh {
            crate::notifications::record(app, crate::notifications::kind::TASK, |_| true, &format!("{}: what now?", card.key), &format!("{reason} Remove the dependency to go on without it, or remove the card."), crate::notifications::Target::new("deps", project_id));
        }
    }
    let untold = with_conn(app, |c| untold_proposals(c, project_id))?;
    if !untold.is_empty() {
        let seen = with_conn(app, |c| seen(c, project_id)).unwrap_or_default();
        for e in &untold {
            let why = e.reason.clone().filter(|r| !r.trim().is_empty()).map(|r| format!("{r}\n")).unwrap_or_default();
            crate::notifications::record_with_reply(
                app,
                crate::notifications::kind::APPROVAL,
                |_| true,
                &arrow_title(&seen, e),
                &format!("{why}Su tarjeta espera hasta que decidas.\n\n✅ la tarjeta espera a la otra · ❌ arranca sin esperarla."),
                crate::notifications::Target::new("deps", project_id),
                Some(crate::chat::replies::ReplyRef::Approval(format!("dep:{}", approval_ref(project_id, e)))),
            );
        }
    }
    let queued: Vec<String> = with_conn(app, |c| {
        let mut stmt = c.prepare("SELECT DISTINCT agent_id FROM agent_cards WHERE project_id = ?1 AND state = 'queued'").map_err(|e| e.to_string())?;
        let rows = stmt.query_map(params![project_id], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
        Ok(rows)
    })?;
    agents.extend(queued);
    for agent in agents {
        super::board::kick(app, &agent);
    }
    let _ = app.emit("agent-cards-changed", ());
    let _ = app.emit("agent-deps-changed", project_id);
    Ok(())
}

static WAKE: Mutex<Option<std::sync::mpsc::Sender<()>>> = Mutex::new(None);

/// Reads the statuses every couple of minutes, without a model, while a
/// project has active cards; `wake` makes it read now.
pub fn watch<R: Runtime>(app: AppHandle<R>) {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    if let Ok(mut guard) = WAKE.lock() {
        *guard = Some(tx);
    }
    std::thread::spawn(move || loop {
        let _ = rx.recv_timeout(EVERY);
        while rx.try_recv().is_ok() {}
        let projects: Vec<String> = with_conn(&app, |c| {
            let mut stmt = c
                .prepare("SELECT DISTINCT project_id FROM agent_cards WHERE state IN ('queued', 'planning', 'working', 'review') OR dep_paused = 1")
                .map_err(|e| e.to_string())?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
            Ok(rows)
        })
        .unwrap_or_default();
        for project in projects {
            if let Err(e) = refresh(&app, &project) {
                log::info!("deps: could not read the tasks of {project}: {e}");
            }
            if let Err(e) = evaluate(&app, &project) {
                log::warn!("deps: {e}");
            }
        }
    });
}

pub fn wake() {
    if let Ok(guard) = WAKE.lock() {
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(());
        }
    }
}

// ---------------------------------------------------------------- commands

#[tauri::command]
pub async fn dependency_graph<R: Runtime>(app: AppHandle<R>, project_id: String, tasks: Option<Vec<TaskRef>>) -> Result<GraphView, String> {
    crate::blocking::run_blocking(move || {
        if let Err(e) = refresh(&app, &project_id) {
            log::info!("deps: reading for the graph failed ({e}); showing what was read before");
        }
        with_conn(&app, |c| graph(c, &project_id, tasks.as_deref().unwrap_or(&[])))
    })
    .await?
}

#[tauri::command]
pub async fn decide_dependencies<R: Runtime>(app: AppHandle<R>, project_id: String, decisions: Vec<EdgeDecision>) -> Result<(), String> {
    crate::blocking::run_blocking(move || {
        with_conn(&app, |c| decide_edges(c, &project_id, &decisions))?;
        // Their messages in the chats say it was decided here.
        for d in &decisions {
            let e = Edge { source_id: d.source_id.clone(), task_id: d.task_id.clone(), depends_on: d.depends_on.clone(), origin: String::new(), state: d.state.clone(), mode: String::new(), reason: None };
            crate::chat::replies::settled(&app, &format!("dep:{}", approval_ref(&project_id, &e)), d.state == "approved");
        }
        evaluate(&app, &project_id)
    })
    .await?
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusRule {
    pub status: String,
    pub kind: Option<String>,
    pub action: Action,
    pub default: Action,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRules {
    pub source_id: String,
    pub label: String,
    pub kind: String,
    pub statuses: Vec<StatusRule>,
    pub note: Option<String>,
}

/// The project's trackers with their statuses (read, never changed) and
/// what each does to the tasks waiting on one in it.
#[tauri::command]
pub async fn get_dep_rules<R: Runtime>(app: AppHandle<R>, project_id: String) -> Result<Vec<SourceRules>, String> {
    crate::blocking::run_blocking(move || {
        let db = app.state::<crate::db::DbConnection>();
        let sources: Vec<(String, String, String, Option<String>)> = with_conn(&app, |conn| {
            let mut stmt = conn
                .prepare("SELECT s.id, s.label, s.kind, l.scope_id FROM task_sources s LEFT JOIN task_source_links l ON l.source_id = s.id AND l.project_id = ?1 ORDER BY s.created_at")
                .map_err(|e| e.to_string())?;
            let rows = stmt.query_map(params![project_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
            Ok(rows)
        })?;
        let mut out = Vec::new();
        for (source_id, label, kind, scope) in sources {
            let mut found: Vec<(String, Option<String>)> = Vec::new();
            let mut note = None;
            if kind == "clickup" {
                if let (Ok(token), Some(list)) = (crate::task_sources::credential_for(&db, &source_id), scope.as_deref().filter(|s| !s.trim().is_empty())) {
                    match crate::task_sources::clickup::list_statuses_with_kind(crate::task_sources::clickup::API_ROOT, &token, list) {
                        Ok(list) => found.extend(list),
                        Err(e) => note = Some(e),
                    }
                }
            }
            // And whatever was seen on the tasks themselves.
            let seen_here: Vec<(String, Option<String>)> = with_conn(&app, |c| {
                let mut stmt = c.prepare("SELECT DISTINCT status, status_kind FROM task_status_seen WHERE project_id = ?1 AND source_id = ?2 AND status IS NOT NULL").map_err(|e| e.to_string())?;
                let rows = stmt.query_map(params![project_id, source_id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
                Ok(rows)
            })?;
            found.extend(seen_here);
            let mut known = HashSet::new();
            found.retain(|(s, _)| known.insert(s.to_lowercase()));
            let (saved, map) = with_conn(&app, |c| Ok((rules(c, &project_id, &source_id), cards::role_map(c, &project_id, &source_id))))?;
            let statuses = found
                .into_iter()
                .map(|(status, kind)| {
                    let default = default_action(&status, kind.as_deref(), &map);
                    let action = saved.get(&status.to_lowercase()).copied().unwrap_or(default);
                    StatusRule { status, kind, action, default }
                })
                .collect();
            out.push(SourceRules { source_id, label, kind, statuses, note });
        }
        Ok(out)
    })
    .await?
}

#[tauri::command]
pub async fn save_dep_rules<R: Runtime>(app: AppHandle<R>, project_id: String, source_id: String, rules: HashMap<String, Action>) -> Result<(), String> {
    crate::blocking::run_blocking(move || {
        with_conn(&app, |c| save_rules(c, &project_id, &source_id, &rules))?;
        evaluate(&app, &project_id)
    })
    .await?
}

#[tauri::command]
pub fn refresh_dependencies() {
    wake();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(task: &str, on: &str, state: &str) -> Edge {
        Edge { source_id: "s".into(), task_id: task.into(), depends_on: on.into(), origin: "tracker".into(), state: state.into(), mode: "auto".into(), reason: None }
    }

    fn seen_of(list: &[(&str, &str, Option<&str>)]) -> HashMap<String, Seen> {
        list.iter().map(|(id, status, kind)| (k("s", id), Seen { key: format!("CU-{id}"), title: String::new(), status: Some(status.to_string()), kind: kind.map(str::to_string) })).collect()
    }

    fn card(id: &str, below: Option<&str>) -> (String, CardRef) {
        (k("s", id), CardRef { id: format!("card-{id}"), key: format!("CU-{id}"), branch: format!("feat/CU-{id}"), stacked_on_task: below.map(str::to_string) })
    }

    fn rules() -> Rules {
        let mut map = RoleMap::default();
        map.todo = Some("backlog".into());
        map.in_progress = Some("em andamento".into());
        map.paused = Some("pausa".into());
        map.in_review = Some("verificar".into());
        let mut per_source = HashMap::new();
        per_source.insert("s".to_string(), (HashMap::from([("cancelada".to_string(), Action::Ask)]), map));
        Rules { per_source }
    }

    #[test]
    fn defaults_follow_the_kind_and_the_roles() {
        let r = rules();
        assert_eq!(r.action("s", "concluído", Some("done")), Action::Base);
        assert_eq!(r.action("s", "Verificar", Some("custom")), Action::Stack);
        assert_eq!(r.action("s", "pausa", Some("custom")), Action::Stop);
        assert_eq!(r.action("s", "em andamento", Some("custom")), Action::Wait);
        assert_eq!(r.action("s", "cancelada", Some("closed")), Action::Ask, "the user's rule wins over the kind");
    }

    #[test]
    fn a_card_waits_stacks_or_starts_from_the_base() {
        let r = rules();
        let cards: HashMap<String, CardRef> = [card("1", None)].into_iter().collect();
        let decide = |edges: &[Edge], seen: &HashMap<String, Seen>, running: bool| World { edges, seen, cards: &cards, rules: &r }.decide("s", "2", running);
        assert_eq!(decide(&[], &HashMap::new(), false), Decision::Ready);
        assert_eq!(decide(&[edge("2", "1", "proposed")], &seen_of(&[("1", "verificar", None)]), false), Decision::Wait("espera que apruebes una dependencia (✅/❌)".into()));
        let approved = [edge("2", "1", "approved")];
        assert_eq!(decide(&approved, &seen_of(&[("1", "em andamento", None)]), false), Decision::Wait("waits for CU-1 (em andamento)".into()));
        assert_eq!(decide(&approved, &seen_of(&[("1", "verificar", None)]), false), Decision::Stacked { on: "card-1".into(), branch: "feat/CU-1".into(), key: "CU-1".into() });
        assert_eq!(decide(&approved, &seen_of(&[("1", "concluído", Some("done"))]), false), Decision::Ready);
        assert_eq!(decide(&approved, &seen_of(&[("1", "pausa", None)]), false), Decision::Wait("CU-1 is pausa".into()));
        assert!(matches!(decide(&approved, &seen_of(&[("1", "cancelada", None)]), false), Decision::Ask(_)));
        assert_eq!(decide(&approved, &HashMap::new(), false), Decision::Wait("CU-1 can't be read".into()), "named after its card");
        // Always wait for the merge.
        let merge = [Edge { mode: "merge".into(), ..edge("2", "1", "approved") }];
        assert_eq!(decide(&merge, &seen_of(&[("1", "verificar", None)]), false), Decision::Wait("waits for CU-1 to be merged".into()));
        // A rejected arrow doesn't count.
        assert_eq!(decide(&[edge("2", "1", "rejected")], &seen_of(&[("1", "em andamento", None)]), false), Decision::Ready);
    }

    #[test]
    fn nothing_stacks_on_a_colleagues_task() {
        let r = rules();
        let cards = HashMap::new();
        let edges = [edge("2", "9", "approved")];
        let seen = seen_of(&[("9", "verificar", None)]);
        let w = World { edges: &edges, seen: &seen, cards: &cards, rules: &r };
        assert_eq!(w.decide("s", "2", false), Decision::Wait("waits for CU-9 (verificar) to be done".into()));
    }

    #[test]
    fn a_running_card_stops_when_its_dependency_goes_back() {
        let r = rules();
        let cards: HashMap<String, CardRef> = [card("1", None)].into_iter().collect();
        let edges = [edge("2", "1", "approved"), edge("2", "3", "proposed")];
        let check = |status: &str| World { edges: &edges, seen: &seen_of(&[("1", status, None)]), cards: &cards, rules: &r }.decide("s", "2", true);
        assert_eq!(check("verificar"), Decision::Ready, "a proposed arrow doesn't stop a running card");
        assert_eq!(check("backlog"), Decision::Stop("waits for CU-1 (backlog)".into()));
        assert_eq!(check("pausa"), Decision::Stop("CU-1 is pausa".into()));
    }

    #[test]
    fn the_stack_has_a_limit_and_one_branch_below() {
        let r = rules();
        // 1 ← 2 ← 3 ← 4 stacked, all in review; 5 would be the fifth.
        let cards: HashMap<String, CardRef> = [card("1", None), card("2", Some("1")), card("3", Some("2")), card("4", Some("3"))].into_iter().collect();
        let edges = [edge("2", "1", "approved"), edge("3", "2", "approved"), edge("4", "3", "approved"), edge("5", "4", "approved")];
        let seen = seen_of(&[("1", "verificar", None), ("2", "verificar", None), ("3", "verificar", None), ("4", "verificar", None)]);
        let w = World { edges: &edges, seen: &seen, cards: &cards, rules: &r };
        assert_eq!(w.decide("s", "5", false), Decision::Wait(format!("stack limit: {STACK_LIMIT} unmerged parts below")));
        // Once 1 is merged, there's room.
        let seen = seen_of(&[("1", "concluído", Some("done")), ("2", "verificar", None), ("3", "verificar", None), ("4", "verificar", None)]);
        let w = World { edges: &edges, seen: &seen, cards: &cards, rules: &r };
        assert!(matches!(w.decide("s", "5", false), Decision::Stacked { .. }));
        // Two unmerged dependencies: no single branch to start from.
        let cards: HashMap<String, CardRef> = [card("1", None), card("2", None)].into_iter().collect();
        let edges = [edge("3", "1", "approved"), edge("3", "2", "approved")];
        let seen = seen_of(&[("1", "verificar", None), ("2", "verificar", None)]);
        let w = World { edges: &edges, seen: &seen, cards: &cards, rules: &r };
        assert!(matches!(w.decide("s", "3", false), Decision::Wait(reason) if reason.contains("two branches")));
    }

    #[test]
    fn a_cycle_blocks_its_cards() {
        let r = rules();
        let cards = HashMap::new();
        let edges = [edge("2", "3", "approved"), edge("3", "2", "approved")];
        let seen = seen_of(&[("2", "backlog", None), ("3", "backlog", None)]);
        let w = World { edges: &edges, seen: &seen, cards: &cards, rules: &r };
        assert_eq!(w.decide("s", "2", false), Decision::Wait("cycle: CU-2 → CU-3 → CU-2".into()));
    }

    fn task(id: &str, deps: &[&str], parent: Option<&str>, order: Option<f64>) -> crate::task_sources::Task {
        crate::task_sources::Task {
            source_id: "s".into(),
            depends_on: deps.iter().map(|d| d.to_string()).collect(),
            parent: parent.map(str::to_string),
            order,
            status: Some("backlog".into()),
            ..cards::tests::task(id)
        }
    }

    fn conn() -> Connection {
        cards::tests::conn()
    }

    #[test]
    fn the_tracker_and_the_subtasks_propose_and_a_rejection_sticks() {
        let conn = conn();
        let tasks = [task("1", &[], Some("10"), Some(1.0)), task("2", &["1"], Some("10"), Some(2.0)), task("3", &[], Some("10"), Some(3.0)), task("4", &["9"], None, None)];
        assert_eq!(observe(&conn, "p1", &tasks).unwrap(), 3, "2→1 and 4→9 from the tracker, 3→2 from the order (2→1 already known)");
        let all = edges(&conn, "p1").unwrap();
        assert!(all.iter().any(|e| e.task_id == "3" && e.depends_on == "2" && e.origin == "subtasks" && e.state == "approved"), "the tracker's arrows need no second yes");
        decide_edges(&conn, "p1", &[EdgeDecision { source_id: "s".into(), task_id: "4".into(), depends_on: "9".into(), state: "rejected".into(), mode: None }]).unwrap();
        assert_eq!(observe(&conn, "p1", &tasks).unwrap(), 0, "nothing new, and the rejected one isn't proposed again");
        assert!(propose(&conn, "p1", "s", "4", "9", "x").is_err(), "the desk can't bring back what the user rejected");
        assert!(propose(&conn, "p1", "s", "3", "1", "uses its table").unwrap());
        assert!(edges(&conn, "p1").unwrap().iter().any(|e| e.task_id == "3" && e.depends_on == "1" && e.state == "proposed"), "an agent's arrow waits for the user");
        // One proposed before the tracker was trusted is approved on the next read.
        conn.execute("UPDATE task_deps SET state = 'proposed' WHERE task_id = '2' AND depends_on = '1'", []).unwrap();
        observe(&conn, "p1", &tasks).unwrap();
        assert!(edges(&conn, "p1").unwrap().iter().any(|e| e.task_id == "2" && e.depends_on == "1" && e.state == "approved"));
        let seen = seen(&conn, "p1").unwrap();
        assert_eq!(seen[&k("s", "1")].status.as_deref(), Some("backlog"));
    }

    #[test]
    fn the_queue_skips_a_waiting_card_and_says_why() {
        let conn = conn();
        let enqueue = |id: &str| {
            cards::enqueue(&conn, "a1", "p1", &cards::NewCard { task: task(id, &[], None, None), branch: format!("feat/CU-{id}"), create: true, base_branch: None, notes: None, feature: None }).unwrap()
        };
        let one = enqueue("1");
        let two = enqueue("2");
        let three = enqueue("3");
        observe(&conn, "p1", &[task("1", &[], None, None), task("2", &["1"], None, None), task("3", &[], None, None)]).unwrap();
        decide_edges(&conn, "p1", &[EdgeDecision { source_id: "s".into(), task_id: "2".into(), depends_on: "1".into(), state: "approved".into(), mode: None }]).unwrap();
        let starts = startable(&conn, "a1", 2).unwrap();
        assert_eq!(starts.iter().map(|s| s.card_id.clone()).collect::<Vec<_>>(), vec![one.id.clone(), three.id.clone()], "2 waits; 3, behind it, starts");
        assert_eq!(cards::get(&conn, &two.id).unwrap().waiting.as_deref(), Some("waits for CU-1 (backlog)"));
        // 1 opens its MR: 2 may start, stacked on 1's branch.
        let mut seen_task = task("1", &[], None, None);
        seen_task.status = Some("verificar".into());
        record_seen(&conn, "p1", &seen_task).unwrap();
        let mut map = RoleMap::default();
        map.in_review = Some("verificar".into());
        cards::save_role_map(&conn, "p1", "s", &map).unwrap();
        let starts = startable(&conn, "a1", 3).unwrap();
        let start = starts.iter().find(|s| s.card_id == two.id).expect("2 can start now");
        assert_eq!(start.stack, Some((one.id.clone(), "feat/CU-1".into(), "CU-1".into())));
        assert_eq!(cards::get(&conn, &two.id).unwrap().waiting, None);
    }

    #[test]
    fn an_agents_arrow_reads_with_the_tasks_names() {
        let mut seen = HashMap::new();
        seen.insert(k("s", "2"), Seen { key: "CE-2.4".into(), title: "editar".into(), status: None, kind: None });
        let e = Edge { source_id: "s".into(), task_id: "2".into(), depends_on: "1".into(), origin: "agent".into(), state: "proposed".into(), mode: "auto".into(), reason: None };
        assert_eq!(arrow_title(&seen, &e), "🔗 Dependencia propuesta: CE-2.4 «editar» espera a 1");
        assert_eq!(approval_ref("p", &e), "p|s|2|1");
    }

}
