//! Spec 14: the hierarchy. Who takes each piece of work, without the chief
//! reading everything.
//!
//! - **Rules** (`agent_routes`): a task whose tag, list or title matches goes
//!   to that agent — by itself (`auto`) or as a proposal (`propose`). The
//!   user writes them, or teaches them from a proposal («📌 Siempre así»).
//!   An agent's «qué trabajo acepta» tags are rules too, when only one agent
//!   of the project takes the tag.
//! - **The chief by exception**: what no rule settles goes to the chief,
//!   woken with the list, and only then. In strict mode every assignment is a
//!   proposal for the user.
//! - **Events** (`agent_events`): a stage reached review, a merge request got
//!   comments, a card stalled, a task arrived. Recorded once, then given to
//!   the agents that listen to that kind («qué trabajo acepta › eventos»), or
//!   to the chief.
//! - **Rounds**: at the times in Autonomía (08:00 and 18:00 by default) the
//!   backlog is triaged, stalls are looked for, and the user gets a summary.
//! - **`request_work`**: a worker asks for work of a kind (`dev`, `prd`…);
//!   Hangar finds who takes it, or asks the chief.

use super::autonomy::{self, Party};
use super::Agent;
use crate::db::DbConnection;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// The events an agent may listen to.
pub const EVENT_KINDS: &[(&str, &str)] = &[
    ("task_new", "Una tarea nueva que ninguna regla reparte"),
    ("stage_review", "Una tarjeta llegó a revisión (su merge request está abierta)"),
    ("mr_comment", "Comentarios nuevos en la merge request de una tarjeta"),
    ("card_stalled", "Una tarjeta lleva horas sin avanzar"),
];

/// A card with no news for this long is stalled.
pub const STALL: chrono::Duration = chrono::Duration::hours(3);
const LAST_ROUND: &str = "chief_last_round";

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

// ---------------------------------------------------------------- rules

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    pub id: String,
    /// `None`: every project.
    pub project_id: Option<String>,
    /// `tag`, `list` or `text` (in the title).
    pub match_kind: String,
    pub match_value: String,
    pub agent_id: String,
    /// `auto` assigns by itself; `propose` leaves it for the user.
    pub mode: String,
    /// `user`, or `learned` («📌 Siempre así»).
    pub origin: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteInput {
    pub id: Option<String>,
    pub project_id: Option<String>,
    pub match_kind: String,
    pub match_value: String,
    pub agent_id: String,
    pub mode: String,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Route> {
    Ok(Route { id: r.get(0)?, project_id: r.get(1)?, match_kind: r.get(2)?, match_value: r.get(3)?, agent_id: r.get(4)?, mode: r.get(5)?, origin: r.get(6)?, created_at: r.get(7)? })
}

pub fn routes(conn: &Connection) -> Result<Vec<Route>, String> {
    let mut stmt = conn.prepare("SELECT id, project_id, match_kind, match_value, agent_id, mode, origin, created_at FROM agent_routes ORDER BY project_id IS NULL, created_at").map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], row).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    Ok(rows)
}

pub fn save_route(conn: &Connection, input: RouteInput, origin: &str) -> Result<Route, String> {
    let value = input.match_value.trim().trim_start_matches('#').to_lowercase();
    if value.is_empty() {
        return Err("say what the rule matches".into());
    }
    if !["tag", "list", "text"].contains(&input.match_kind.as_str()) || !["auto", "propose"].contains(&input.mode.as_str()) {
        return Err("unknown kind of rule".into());
    }
    let agent = super::get(conn, &input.agent_id)?;
    if agent.is_chief() {
        return Err("the chief takes no tasks: route them to a worker".into());
    }
    let project = input.project_id.filter(|p| !p.trim().is_empty());
    let id = match input.id {
        Some(id) => {
            conn.execute("UPDATE agent_routes SET project_id = ?2, match_kind = ?3, match_value = ?4, agent_id = ?5, mode = ?6 WHERE id = ?1", params![id, project, input.match_kind, value, input.agent_id, input.mode]).map_err(|e| e.to_string())?;
            id
        }
        None => {
            // One rule per match and project: a newer one replaces it.
            conn.execute("DELETE FROM agent_routes WHERE match_kind = ?1 AND match_value = ?2 AND project_id IS ?3", params![input.match_kind, value, project]).map_err(|e| e.to_string())?;
            let id = uuid::Uuid::new_v4().to_string();
            conn.execute(
                "INSERT INTO agent_routes (id, project_id, match_kind, match_value, agent_id, mode, origin, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![id, project, input.match_kind, value, input.agent_id, input.mode, origin, now()],
            )
            .map_err(|e| e.to_string())?;
            id
        }
    };
    conn.query_row("SELECT id, project_id, match_kind, match_value, agent_id, mode, origin, created_at FROM agent_routes WHERE id = ?1", params![id], row).map_err(|e| e.to_string())
}

pub fn delete_route(conn: &Connection, id: &str) -> Result<(), String> {
    conn.execute("DELETE FROM agent_routes WHERE id = ?1", params![id]).map(|_| ()).map_err(|e| e.to_string())
}

pub fn matches(route: &Route, task: &crate::task_sources::Task) -> bool {
    let v = route.match_value.as_str();
    match route.match_kind.as_str() {
        "tag" => task.tags.iter().any(|t| t == v),
        "list" => task.container.as_deref().is_some_and(|c| c.to_lowercase() == v),
        "text" => task.title.to_lowercase().contains(v),
        _ => false,
    }
}

/// Where a task goes by the rules: the agent, and whether by itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Routed {
    pub agent: Agent,
    pub auto: bool,
    /// What decided it, for the user: «regla #prd», «acepta #dev».
    pub why: String,
}

fn works_on(agent: &Agent, project_id: &str) -> bool {
    agent.projects.as_ref().is_none_or(|ps| ps.is_empty() || ps.iter().any(|p| p == project_id))
}

/// The rule for a task of `project_id`, if one settles it: the project's
/// rules, then the global ones, then the tags agents accept — only when a
/// single agent of the project takes it.
pub fn route_for(routes: &[Route], agents: &[Agent], project_id: &str, task: &crate::task_sources::Task) -> Option<Routed> {
    let by_id: HashMap<&str, &Agent> = agents.iter().map(|a| (a.id.as_str(), a)).collect();
    let ordered = routes.iter().filter(|r| r.project_id.as_deref() == Some(project_id)).chain(routes.iter().filter(|r| r.project_id.is_none()));
    for r in ordered {
        if matches(r, task) {
            if let Some(agent) = by_id.get(r.agent_id.as_str()).filter(|a| works_on(a, project_id)) {
                let sign = match r.match_kind.as_str() {
                    "tag" => format!("#{}", r.match_value),
                    "list" => format!("lista «{}»", r.match_value),
                    _ => format!("«{}» en el título", r.match_value),
                };
                return Some(Routed { agent: (*agent).clone(), auto: r.mode == "auto", why: format!("regla {sign}") });
            }
        }
    }
    for tag in &task.tags {
        let takers: Vec<&Agent> = agents.iter().filter(|a| !a.is_chief() && works_on(a, project_id) && a.accepts.tags.iter().any(|t| t == tag)).collect();
        if let [one] = takers.as_slice() {
            return Some(Routed { agent: (*one).clone(), auto: true, why: format!("{} acepta #{tag}", one.name) });
        }
    }
    None
}

/// «📌 Siempre así»: a rule from a proposal the user liked — its first tag,
/// else its list.
pub fn learn(conn: &Connection, proposal_id: &str) -> Result<Route, String> {
    let (project_id, task_json, agent_id): (String, String, String) = conn
        .query_row("SELECT project_id, task_json, agent_id FROM chief_proposals WHERE id = ?1 AND kind = 'assign'", params![proposal_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or("that proposal isn't an assignment")?;
    let task: crate::task_sources::Task = serde_json::from_str(&task_json).map_err(|e| e.to_string())?;
    let (kind, value) = match (task.tags.first(), task.container.as_ref()) {
        (Some(tag), _) => ("tag", tag.clone()),
        (None, Some(list)) => ("list", list.to_lowercase()),
        _ => return Err("the task has no tag or list to make a rule of".into()),
    };
    save_route(conn, RouteInput { id: None, project_id: Some(project_id), match_kind: kind.into(), match_value: value, agent_id, mode: "auto".into() }, "learned")
}

// ---------------------------------------------------------------- events

/// Records an event once (kind + subject). Its delivery is `pump`'s.
pub fn record(conn: &Connection, kind: &str, project_id: Option<&str>, subject: &str, summary: &str) -> Result<bool, String> {
    let n = conn
        .execute(
            "INSERT OR IGNORE INTO agent_events (id, kind, project_id, subject, summary, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![uuid::Uuid::new_v4().to_string(), kind, project_id, subject, summary, now()],
        )
        .map_err(|e| e.to_string())?;
    if n > 0 {
        wake_pump();
    }
    Ok(n > 0)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: String,
    pub kind: String,
    pub project_id: Option<String>,
    pub subject: String,
    pub summary: String,
    pub created_at: String,
    pub handled_at: Option<String>,
    pub outcome: Option<String>,
}

pub fn events(conn: &Connection, limit: i64) -> Result<Vec<Event>, String> {
    let mut stmt = conn.prepare("SELECT id, kind, project_id, subject, summary, created_at, handled_at, outcome FROM agent_events ORDER BY created_at DESC LIMIT ?1").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![limit], |r| Ok(Event { id: r.get(0)?, kind: r.get(1)?, project_id: r.get(2)?, subject: r.get(3)?, summary: r.get(4)?, created_at: r.get(5)?, handled_at: r.get(6)?, outcome: r.get(7)? }))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

/// Who hears an event: the agents listening to its kind in its project, or
/// the chief for what needs a decision. Empty: nobody (it's only recorded).
pub fn listeners(agents: &[Agent], kind: &str, project_id: Option<&str>) -> Vec<Agent> {
    let on: Vec<Agent> = agents.iter().filter(|a| a.accepts.events.iter().any(|e| e == kind) && project_id.is_none_or(|p| works_on(a, p))).cloned().collect();
    if !on.is_empty() {
        return on;
    }
    if matches!(kind, "task_new" | "card_stalled") {
        return agents.iter().filter(|a| a.is_chief()).cloned().collect();
    }
    Vec::new()
}

static PUMP: std::sync::LazyLock<(std::sync::Mutex<bool>, std::sync::Condvar)> = std::sync::LazyLock::new(|| (std::sync::Mutex::new(false), std::sync::Condvar::new()));

fn wake_pump() {
    if let Ok(mut due) = PUMP.0.lock() {
        *due = true;
    }
    PUMP.1.notify_all();
}

/// Gives the events nobody handled yet to their listeners. Paused autonomy
/// leaves them waiting.
pub fn pump<R: Runtime>(app: &AppHandle<R>) {
    let (paused, pending, agents) = match with_conn(app, |c| {
        let paused = autonomy::load(c).paused;
        let pending: Vec<(String, String, Option<String>, String)> = c
            .prepare("SELECT id, kind, project_id, summary FROM agent_events WHERE handled_at IS NULL ORDER BY created_at LIMIT 20")
            .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<Vec<_>, _>>())
            .map_err(|e| e.to_string())?;
        Ok((paused, pending, super::list(c)?))
    }) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("routing: could not read the events — {e}");
            return;
        }
    };
    if paused {
        return;
    }
    for (id, kind, project_id, summary) in pending {
        let to = listeners(&agents, &kind, project_id.as_deref());
        let mut told = Vec::new();
        for agent in &to {
            let text = format!("[Hangar · {}] {summary}", label(&kind));
            match super::channel::message_agent(app, &Party::hangar(), agent, None, &text) {
                Ok(_) => told.push(agent.name.clone()),
                Err(e) => log::warn!("routing: could not tell {} about {kind} — {e}", agent.name),
            }
        }
        let outcome = if told.is_empty() { "recorded".to_string() } else { format!("told {}", told.join(", ")) };
        let _ = with_conn(app, |c| c.execute("UPDATE agent_events SET handled_at = ?2, outcome = ?3 WHERE id = ?1", params![id, now(), outcome]).map(|_| ()).map_err(|e| e.to_string()));
    }
    let _ = app.emit("agent-events-changed", ());
}

pub fn label(kind: &str) -> &'static str {
    match kind {
        "task_new" => "tarea nueva",
        "stage_review" => "etapa en revisión",
        "mr_comment" => "comentarios en MR",
        "card_stalled" => "tarjeta parada",
        _ => "evento",
    }
}

// ---------------------------------------------------------------- triage

/// What a triage did.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Triage {
    /// «CE-3.1 → PRD→TDD TMS (regla #prd)».
    pub assigned: Vec<String>,
    pub proposed: Vec<String>,
    /// Sent to the chief.
    pub unrouted: Vec<String>,
    pub errors: Vec<String>,
}

/// Splits a backlog by the rules: what goes by itself, what is proposed,
/// what goes to the chief. `seen` are tasks triaged before (left alone).
pub fn plan(routes: &[Route], agents: &[Agent], strict: bool, project_id: &str, tasks: &[crate::task_sources::Task]) -> (Vec<(crate::task_sources::Task, Routed)>, Vec<(crate::task_sources::Task, Routed)>, Vec<crate::task_sources::Task>) {
    let (mut auto, mut propose, mut unrouted) = (Vec::new(), Vec::new(), Vec::new());
    for t in tasks {
        match route_for(routes, agents, project_id, t) {
            Some(r) if r.auto && !strict => auto.push((t.clone(), r)),
            Some(r) => propose.push((t.clone(), r)),
            None => unrouted.push(t.clone()),
        }
    }
    (auto, propose, unrouted)
}

fn triaged_subject(t: &crate::task_sources::Task) -> String {
    format!("triage:{}:{}", t.source_id, t.external_id)
}

/// The backlog of the chief's projects, triaged by the rules. Needs a chief:
/// assignments are its proposals, approved at once when a rule allows it.
pub fn triage<R: Runtime>(app: &AppHandle<R>) -> Result<Triage, String> {
    let (chief, projects, routes, agents, strict) = with_conn(app, |c| {
        let chief = super::chief::chief(c)?.ok_or("there's no chief agent: create one to triage the backlog")?;
        let projects = super::chief::chief_projects(c, &chief)?;
        let seen = super::chief::visible(c, &chief)?;
        Ok((chief, projects, routes(c)?, seen, autonomy::load(c).strict))
    })?;
    let mut out = Triage::default();
    let mut fetched = Vec::new();
    for p in &projects {
        let db = app.try_state::<DbConnection>().ok_or("no database")?;
        match crate::task_sources::fetch_project(&db, &p.0) {
            Ok(f) => {
                out.errors.extend(f.errors.iter().map(|e| format!("{}: {e}", p.1)));
                fetched.push((p.clone(), f.tasks));
            }
            Err(e) => out.errors.push(format!("{}: {e}", p.1)),
        }
    }
    let mut asks_auto = Vec::new();
    let mut asks_propose = Vec::new();
    for (p, tasks) in &fetched {
        // Only tasks without a card, never triaged before.
        let fresh: Vec<crate::task_sources::Task> = with_conn(app, |c| {
            let carded = super::cards::list(c, None, Some(&p.0))?;
            Ok(tasks
                .iter()
                .filter(|t| !carded.iter().any(|cd| cd.source_id == t.source_id && cd.external_id == t.external_id))
                .filter(|t| c.query_row("SELECT 1 FROM agent_events WHERE kind = 'triaged' AND subject = ?1", params![triaged_subject(t)], |_| Ok(())).optional().ok().flatten().is_none())
                .cloned()
                .collect())
        })?;
        let (auto, propose, unrouted) = plan(&routes, &agents, strict, &p.0, &fresh);
        for (t, r) in auto {
            out.assigned.push(format!("{} → {} ({})", t.key, r.agent.name, r.why));
            asks_auto.push((p.clone(), t, r));
        }
        for (t, r) in propose {
            out.proposed.push(format!("{} → {} ({})", t.key, r.agent.name, r.why));
            asks_propose.push((p.clone(), t, r));
        }
        for t in unrouted {
            let tags = if t.tags.is_empty() { String::new() } else { format!(" #{}", t.tags.join(" #")) };
            out.unrouted.push(format!("{} · {} «{}»{tags}", p.1, t.key, t.title));
            with_conn(app, |c| record(c, "triaged", Some(&p.0), &triaged_subject(&t), &format!("{} to the chief", t.key)).map(|_| ()))?;
        }
    }
    let ask = |(p, t, r): &((String, String), crate::task_sources::Task, Routed)| super::chief::Ask { task: t.key.clone(), project: Some(p.1.clone()), agent: r.agent.slug.clone(), then: Vec::new(), reason: r.why.clone() };
    for (group, approve) in [(&asks_auto, true), (&asks_propose, false)] {
        if group.is_empty() {
            continue;
        }
        let asks: Vec<super::chief::Ask> = group.iter().map(ask).collect();
        let ids = with_conn(app, |c| {
            super::chief::propose_assignments_with(c, &chief, &asks, &fetched, false)?;
            let mut ids = Vec::new();
            for (p, t, _) in group.iter() {
                record(c, "triaged", Some(&p.0), &triaged_subject(t), &format!("{} by rule", t.key))?;
                if let Some(id) = c
                    .query_row("SELECT id FROM chief_proposals WHERE chief_id = ?1 AND state = 'proposed' AND kind = 'assign' AND source_id = ?2 AND external_id = ?3 ORDER BY created_at DESC LIMIT 1", params![chief.id, t.source_id, t.external_id], |r| r.get::<_, String>(0))
                    .optional()
                    .map_err(|e| e.to_string())?
                {
                    ids.push(id);
                }
            }
            Ok(ids)
        })?;
        if approve && !ids.is_empty() {
            super::chief::decide_chief_proposals(app.clone(), ids, Vec::new())?;
        } else {
            let _ = app.emit("chief-proposals-changed", ());
        }
    }
    if !out.unrouted.is_empty() {
        let text = format!(
            "[Hangar · tareas sin regla] Ninguna regla reparte estas tareas. Decide tú con `propose_assignments` (o déjalas, «none»), y si ves un patrón dile al usuario qué regla crear:\n- {}",
            out.unrouted.join("\n- ")
        );
        let all = with_conn(app, super::list)?;
        let mut to = listeners(&all, "task_new", None);
        if to.is_empty() {
            to.push(chief.clone());
        }
        for agent in to {
            if let Err(e) = super::channel::message_agent(app, &Party::hangar(), &agent, None, &text) {
                out.errors.push(format!("{}: {e}", agent.name));
            }
        }
    }
    Ok(out)
}

/// Cards with no news for `STALL`, once a day each.
pub fn find_stalls(conn: &Connection, now: chrono::DateTime<chrono::Utc>) -> Result<usize, String> {
    let before = (now - STALL).to_rfc3339();
    let mut stmt = conn
        .prepare(
            "SELECT c.id, c.key, c.project_id, COALESCE(a.name, '') FROM agent_cards c LEFT JOIN agents a ON a.id = c.agent_id
             WHERE c.state IN ('planning', 'working') AND COALESCE(c.last_message_at, c.updated_at) < ?1
             AND NOT EXISTS (SELECT 1 FROM agent_questions q WHERE q.card_id = c.id AND q.state = 'pending')",
        )
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, String, String, String)> = stmt.query_map(params![before], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
    let day = now.format("%Y-%m-%d");
    let mut n = 0;
    for (id, key, project, agent) in rows {
        if record(conn, "card_stalled", Some(&project), &format!("stall:{id}:{day}"), &format!("{key} de {agent} lleva más de {} h sin avanzar. Mira su terminal (`terminal_tail`) o pregúntale, y decide: seguir, reasignar o avisar al usuario.", STALL.num_hours()))? {
            n += 1;
        }
    }
    Ok(n)
}

/// One round: triage, stalls, and a summary for the user.
pub fn round<R: Runtime>(app: &AppHandle<R>, at: &str) -> Result<Triage, String> {
    let triage = triage(app)?;
    let stalls = with_conn(app, |c| find_stalls(c, chrono::Utc::now()))?;
    pump(app);
    let mut lines = Vec::new();
    if !triage.assigned.is_empty() {
        lines.push(format!("{} asignada(s) por regla", triage.assigned.len()));
    }
    if !triage.proposed.is_empty() {
        lines.push(format!("{} propuesta(s) para ti", triage.proposed.len()));
    }
    if !triage.unrouted.is_empty() {
        lines.push(format!("{} sin regla → jefe", triage.unrouted.len()));
    }
    if stalls > 0 {
        lines.push(format!("{stalls} tarjeta(s) parada(s)"));
    }
    let today = with_conn(app, |c| Ok(c.query_row("SELECT COUNT(*) FROM agent_messages WHERE created_at > ?1", params![(chrono::Utc::now() - chrono::Duration::hours(12)).to_rfc3339()], |r| r.get::<_, i64>(0)).unwrap_or(0)))?;
    lines.push(format!("{today} mensaje(s) entre agentes en 12 h"));
    crate::notifications::record(app, crate::notifications::kind::AGENT, |_| true, &format!("Ronda de las {at}"), &lines.join(" · "), crate::notifications::Target::new("agents", "autonomy"));
    let _ = app.emit("chief-proposals-changed", ());
    Ok(triage)
}

/// Whether a round is due now: a configured time reached today, not run yet.
pub fn due(rounds: &[String], now_local: &str, today: &str, last: Option<&str>) -> Option<String> {
    rounds.iter().filter(|t| t.as_str() <= now_local).max().filter(|t| last != Some(&format!("{today} {t}"))).cloned()
}

/// The background of spec 14: events delivered as they come, rounds at
/// their times.
pub fn start<R: Runtime>(app: AppHandle<R>) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        let mut last_check = std::time::Instant::now() - Duration::from_secs(3600);
        loop {
            pump(&app);
            if last_check.elapsed() >= Duration::from_secs(30) {
                last_check = std::time::Instant::now();
                let local = chrono::Local::now();
                let (now_local, today) = (local.format("%H:%M").to_string(), local.format("%Y-%m-%d").to_string());
                let found = with_conn(&app, |c| {
                    let a = autonomy::load(c);
                    let last: Option<String> = c.query_row("SELECT value FROM app_settings WHERE key = ?1", params![LAST_ROUND], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
                    Ok((a.paused, due(&a.rounds, &now_local, &today, last.as_deref())))
                });
                if let Ok((false, Some(at))) = found {
                    let _ = with_conn(&app, |c| c.execute("INSERT INTO app_settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2", params![LAST_ROUND, format!("{today} {at}")]).map(|_| ()).map_err(|e| e.to_string()));
                    // A round started at launch for a time long gone would
                    // be noise: only within its hour.
                    if minutes(&now_local) - minutes(&at) < 60 {
                        if let Err(e) = round(&app, &at) {
                            log::warn!("routing: the {at} round failed — {e}");
                        }
                    }
                }
            }
            let (lock, cv) = &*PUMP;
            if let Ok(mut due) = lock.lock() {
                if !*due {
                    due = cv.wait_timeout(due, Duration::from_secs(10)).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0);
                }
                *due = false;
            }
        }
    });
}

fn minutes(hhmm: &str) -> i64 {
    hhmm.split_once(':').map(|(h, m)| h.parse::<i64>().unwrap_or(0) * 60 + m.parse::<i64>().unwrap_or(0)).unwrap_or(0)
}

// ---------------------------------------------------------------- request_work

/// Who takes work of `kind`: a rule for that tag, else an agent that
/// accepts it, else the chief.
pub fn taker(routes: &[Route], agents: &[Agent], kind: &str, project_id: Option<&str>, asker: &str) -> Option<Agent> {
    let kind = kind.trim().trim_start_matches('#').to_lowercase();
    let usable = |a: &&Agent| a.id != asker && !a.is_chief() && project_id.is_none_or(|p| works_on(a, p));
    let by_rule = routes.iter().filter(|r| r.match_kind == "tag" && r.match_value == kind && project_id.is_none_or(|p| r.project_id.as_deref().is_none_or(|rp| rp == p))).find_map(|r| agents.iter().filter(usable).find(|a| a.id == r.agent_id));
    by_rule
        .or_else(|| agents.iter().filter(usable).find(|a| a.accepts.tags.iter().any(|t| *t == kind)))
        .or_else(|| agents.iter().find(|a| a.is_chief() && a.id != asker))
        .cloned()
}

/// The `request_work` tool: finds who takes it and writes to them, by the
/// asker's Coordinación level.
pub fn request_work<R: Runtime>(app: &AppHandle<R>, asker: &Agent, project_id: Option<&str>, kind: &str, text: &str, task: Option<&str>) -> Result<String, String> {
    let (routes, agents) = with_conn(app, |c| Ok((routes(c)?, super::list(c)?)))?;
    let target = taker(&routes, &agents, kind, project_id, &asker.id).ok_or("nobody takes that kind of work and there's no chief: tell the user")?;
    let about = task.map(|t| format!(" sobre {t}")).unwrap_or_default();
    let body = format!("[request_work #{}{about}] {text}", kind.trim().trim_start_matches('#').to_lowercase());
    let sent = super::toolbox::message_agent_as(app, asker, &target, None, &body)?;
    Ok(format!("{} takes #{kind} work. {sent}", target.name))
}

#[cfg(test)]
mod tests;
