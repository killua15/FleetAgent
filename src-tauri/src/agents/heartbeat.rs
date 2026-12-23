//! The heartbeat (spec 7): reads, without any model, the merge requests of
//! an agent's cards in review, keeps the state of every thread, and wakes the
//! card's session only when someone wrote and nobody answered yet — after two
//! quiet minutes, so a reviewer's comments go together.
//!
//! A thread is **pending** when its last note from someone else has no reply
//! from the agent after it, **answered** when it has, and **resolved** when the
//! forge says so and nobody wrote since. The agent's replies go out with the
//! same forge account as the user's own comments, so they are told apart by
//! the notes Hangar posted (`mr_posted_notes`), never by author.
//!
//! Nothing here merges, approves or moves a task back: a card fixing comments
//! keeps its task in review.

use super::cards::{self, Card};
use crate::db::DbConnection;
use crate::forges::merge::{BranchRules, MergeFacts};
use crate::forges::threads::{Live, Thread, ThreadForge};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// How long after the last new comment the session is woken.
pub const QUIET: Duration = Duration::from_secs(120);
/// How often the watcher looks at whether a round is due.
const TICK: Duration = Duration::from_secs(60);
/// The mark every reply carries, so the reviewer knows the user didn't write
/// it (both go out with the user's forge account).
pub fn mark(agent_name: &str) -> String {
    format!("🤖 *Agente de Hangar ({agent_name})*:")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredThread {
    pub thread_id: String,
    pub kind: String,
    pub path: Option<String>,
    pub line: Option<i64>,
    pub resolvable: bool,
    pub resolved: bool,
    pub last_other_id: Option<String>,
    pub last_other_at: Option<String>,
    pub last_other_author: Option<String>,
    pub last_other_body: Option<String>,
    pub state: String,
    pub notified_note: Option<String>,
}

const THREAD_COLUMNS: &str = "thread_id, kind, path, line, resolvable, resolved, last_other_id, last_other_at, last_other_author, last_other_body, state, notified_note";

fn row_to_thread(r: &rusqlite::Row) -> rusqlite::Result<StoredThread> {
    Ok(StoredThread {
        thread_id: r.get(0)?,
        kind: r.get(1)?,
        path: r.get(2)?,
        line: r.get(3)?,
        resolvable: r.get(4)?,
        resolved: r.get(5)?,
        last_other_id: r.get(6)?,
        last_other_at: r.get(7)?,
        last_other_author: r.get(8)?,
        last_other_body: r.get(9)?,
        state: r.get(10)?,
        notified_note: r.get(11)?,
    })
}

pub fn threads(conn: &Connection, card_id: &str) -> Result<Vec<StoredThread>, String> {
    let mut stmt = conn.prepare(&format!("SELECT {THREAD_COLUMNS} FROM mr_threads WHERE card_id = ?1 ORDER BY last_other_at")).map_err(|e| e.to_string())?;
    let rows = stmt.query_map(params![card_id], row_to_thread).map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/// The note ids Hangar posted for the card, and per thread the notes they
/// answered (a reply outside the thread, as on GitHub's general comments).
/// Posted note ids, and per thread the notes they answered.
type Posted = (HashSet<String>, HashMap<String, HashSet<String>>);

fn posted(conn: &Connection, card_id: &str) -> Result<Posted, String> {
    let mut stmt = conn.prepare("SELECT thread_id, note_id, answers_note FROM mr_posted_notes WHERE card_id = ?1").map_err(|e| e.to_string())?;
    let rows = stmt.query_map(params![card_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?))).map_err(|e| e.to_string())?;
    let (mut ids, mut answers) = (HashSet::new(), HashMap::<String, HashSet<String>>::new());
    for (thread, note, answered) in rows.filter_map(Result::ok) {
        ids.insert(note);
        if let Some(a) = answered {
            answers.entry(thread).or_default().insert(a);
        }
    }
    Ok((ids, answers))
}

pub fn record_posted(conn: &Connection, card_id: &str, thread_id: &str, note_id: &str, answers: Option<&str>) -> Result<(), String> {
    conn.execute(
        "INSERT OR IGNORE INTO mr_posted_notes (card_id, thread_id, note_id, answers_note, posted_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![card_id, thread_id, note_id, answers, chrono::Utc::now().to_rfc3339()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// What a thread is now, from its notes. `None` when nobody but the agent (or
/// an ignored author) wrote in it.
pub fn judge(thread: &Thread, posted: &HashSet<String>, answers: Option<&HashSet<String>>, ignored: &[String], before: Option<&StoredThread>) -> Option<StoredThread> {
    let ignored = |a: &str| ignored.iter().any(|i| i.trim_start_matches('@').eq_ignore_ascii_case(a));
    let notes: Vec<_> = thread.notes.iter().filter(|n| posted.contains(&n.id) || !ignored(&n.author)).collect();
    let last_other = notes.iter().rposition(|n| !posted.contains(&n.id))?;
    let last_mine = notes.iter().rposition(|n| posted.contains(&n.id));
    let other = notes[last_other];
    let answered = last_mine.is_some_and(|m| m > last_other) || answers.is_some_and(|a| a.contains(&other.id));
    let new_since = before.is_some_and(|b| b.last_other_id.as_deref() != Some(other.id.as_str()));
    let state = if thread.resolved && (answered || !new_since) {
        "resolved"
    } else if answered {
        "answered"
    } else {
        "pending"
    };
    Some(StoredThread {
        thread_id: thread.id.clone(),
        kind: thread.kind.to_string(),
        path: thread.path.clone(),
        line: thread.line,
        resolvable: thread.resolvable,
        resolved: thread.resolved,
        last_other_id: Some(other.id.clone()),
        last_other_at: Some(other.created_at.clone()),
        last_other_author: Some(other.author.clone()),
        last_other_body: Some(other.body.chars().take(2000).collect()),
        state: state.to_string(),
        notified_note: before.and_then(|b| b.notified_note.clone()),
    })
}

/// Stores the threads as the forge has them now; returns them.
pub fn reconcile(conn: &Connection, card_id: &str, found: &[Thread], ignored: &[String]) -> Result<Vec<StoredThread>, String> {
    let (ids, answers) = posted(conn, card_id)?;
    let before: HashMap<String, StoredThread> = threads(conn, card_id)?.into_iter().map(|t| (t.thread_id.clone(), t)).collect();
    let now = chrono::Utc::now().to_rfc3339();
    let mut out = Vec::new();
    for t in found {
        let Some(judged) = judge(t, &ids, answers.get(&t.id), ignored, before.get(&t.id)) else { continue };
        conn.execute(
            &format!(
                "INSERT INTO mr_threads (card_id, {THREAD_COLUMNS}, seen_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT(card_id, thread_id) DO UPDATE SET kind = excluded.kind, path = excluded.path, line = excluded.line, resolvable = excluded.resolvable,
                 resolved = excluded.resolved, last_other_id = excluded.last_other_id, last_other_at = excluded.last_other_at, last_other_author = excluded.last_other_author,
                 last_other_body = excluded.last_other_body, state = excluded.state, seen_at = excluded.seen_at"
            ),
            params![
                card_id,
                judged.thread_id,
                judged.kind,
                judged.path,
                judged.line,
                judged.resolvable,
                judged.resolved,
                judged.last_other_id,
                judged.last_other_at,
                judged.last_other_author,
                judged.last_other_body,
                judged.state,
                judged.notified_note,
                now
            ],
        )
        .map_err(|e| e.to_string())?;
        out.push(judged);
    }
    let seen: HashSet<&str> = out.iter().map(|t| t.thread_id.as_str()).collect();
    for gone in before.keys().filter(|k| !seen.contains(k.as_str())) {
        conn.execute("DELETE FROM mr_threads WHERE card_id = ?1 AND thread_id = ?2", params![card_id, gone]).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// The pending threads the session hasn't been told about yet.
pub fn untold(threads: &[StoredThread]) -> Vec<&StoredThread> {
    threads.iter().filter(|t| t.state == "pending" && t.notified_note != t.last_other_id).collect()
}

/// Whether the last of the untold comments is at least [`QUIET`] old. A date
/// that can't be read counts as old: better late than never.
pub fn quiet_enough(untold: &[&StoredThread], now: chrono::DateTime<chrono::Utc>) -> bool {
    let newest = untold.iter().filter_map(|t| t.last_other_at.as_deref()).filter_map(|at| chrono::DateTime::parse_from_rfc3339(at).ok()).max();
    match newest {
        Some(at) => now.signed_duration_since(at.with_timezone(&chrono::Utc)).to_std().map(|d| d >= QUIET).unwrap_or(false),
        None => true,
    }
}

fn one_line(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max {
        format!("{}…", flat.chars().take(max).collect::<String>())
    } else {
        flat
    }
}

/// What the session is told, in one line (a newline would send the start
/// alone).
pub fn wake_message(number: i64, threads: &[&StoredThread]) -> String {
    let list = threads
        .iter()
        .map(|t| {
            let place = match (&t.path, t.line) {
                (Some(p), Some(l)) => format!(" {p}:{l}"),
                (Some(p), None) => format!(" {p}"),
                _ => String::new(),
            };
            format!("[{}]{place} @{}: «{}»", t.thread_id, t.last_other_author.as_deref().unwrap_or("?"), one_line(t.last_other_body.as_deref().unwrap_or(""), 400))
        })
        .collect::<Vec<_>>()
        .join(" · ");
    format!(
        "New review comments on merge request !{number}: {list} — Fix them, run the tests, push with git_push, then answer each thread with mr_reply (pass the commit). If one is a question for the user or a decision that isn't yours, ask the user instead. Your task stays in review: don't move it."
    )
}

// ------------------------------------------------------------- one card

/// The forge, as the heartbeat needs it. `Live` in the app, a simulation in
/// tests.
pub trait HeartbeatForge: ThreadForge {
    fn facts(&self, number: i64) -> Result<MergeFacts, String>;
    fn rules(&self, target: &str) -> BranchRules;
}

impl HeartbeatForge for Live {
    fn facts(&self, number: i64) -> Result<MergeFacts, String> {
        crate::forges::merge::merge_facts(&self.0, number)
    }
    fn rules(&self, target: &str) -> BranchRules {
        crate::forges::merge::branch_rules(&self.0, &[target.to_string()])
    }
}

/// What a round did to one card, for the tests and the log.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Round {
    pub woke: Option<String>,
    pub pending: usize,
    pub merged: bool,
    pub closed: bool,
    pub ready: bool,
    pub notices: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct CardMr {
    pub number: i64,
    pub fixing: bool,
    pub ready_notified: bool,
    pub closed_notified: bool,
}

pub fn card_mr(conn: &Connection, card_id: &str) -> Option<CardMr> {
    conn.query_row("SELECT number, fixing, ready_notified, closed_notified FROM card_mrs WHERE card_id = ?1", params![card_id], |r| {
        Ok(CardMr { number: r.get(0)?, fixing: r.get(1)?, ready_notified: r.get(2)?, closed_notified: r.get(3)? })
    })
    .optional()
    .ok()
    .flatten()
}

pub fn record_mr(conn: &Connection, card_id: &str, number: i64, url: &str, target: Option<&str>) -> Result<(), String> {
    conn.execute(
        "INSERT INTO card_mrs (card_id, number, url, target, state) VALUES (?1, ?2, ?3, ?4, 'opened')
         ON CONFLICT(card_id) DO UPDATE SET number = excluded.number, url = excluded.url, target = COALESCE(excluded.target, card_mrs.target), state = 'opened',
         ready_notified = CASE WHEN card_mrs.number = excluded.number THEN card_mrs.ready_notified ELSE 0 END, closed_notified = 0",
        params![card_id, number, url, target],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

pub(crate) fn set_fixing(conn: &Connection, card_id: &str, fixing: bool) -> Result<(), String> {
    conn.execute("UPDATE card_mrs SET fixing = ?2 WHERE card_id = ?1", params![card_id, fixing]).map(|_| ()).map_err(|e| e.to_string())
}

/// What happens to the card, decided from the database and the forge; the
/// effects outside (waking, notices, moving the task) are left to the caller
/// through `wake`. Pure enough to run against a simulated forge.
pub fn round(conn: &Connection, card: &Card, forge: &dyn HeartbeatForge, now: chrono::DateTime<chrono::Utc>) -> Result<Round, String> {
    let Some(mr) = card_mr(conn, &card.id) else { return Ok(Round::default()) };
    let mut out = Round::default();
    let facts = forge.facts(mr.number)?;
    conn.execute("UPDATE card_mrs SET state = ?2, url = ?3, target = ?4, checked_at = ?5 WHERE card_id = ?1", params![card.id, facts.state, facts.url, facts.target, now.to_rfc3339()])
        .map_err(|e| e.to_string())?;
    match facts.state.as_str() {
        "merged" => {
            out.merged = true;
            set_fixing(conn, &card.id, false)?;
            if card.state != "done" {
                let by_hangar = super::merging::merged_by_hangar(conn, &card.id);
                let note = if by_hangar { format!("merge request !{} merged by Hangar", mr.number) } else { format!("merge request !{} merged", mr.number) };
                cards::set_state(conn, &card.id, "done", "hangar", None, &note)?;
                let title = if by_hangar { format!("{}: !{} merged by Hangar", card.key, mr.number) } else { format!("{}: !{} was merged", card.key, mr.number) };
                out.notices.push((title, "Its card is done in Hangar. The task tracker wasn't touched.".into()));
            }
            return Ok(out);
        }
        "closed" => {
            out.closed = true;
            if !mr.closed_notified {
                conn.execute("UPDATE card_mrs SET closed_notified = 1 WHERE card_id = ?1", params![card.id]).map_err(|e| e.to_string())?;
                out.notices.push((format!("{}: !{} was closed without merging", card.key, mr.number), "What now? Reopen it, give the card to the agent again, or remove the card.".into()));
            }
            return Ok(out);
        }
        _ => {}
    }
    let policy = super::policy::load(conn, &card.project_id);
    let found = forge.threads(mr.number)?;
    let stored = reconcile(conn, &card.id, &found, &policy.ignored_authors)?;
    let pending = stored.iter().filter(|t| t.state == "pending").count();
    out.pending = pending;
    let untold = untold(&stored);
    let can_wake = matches!(card.state.as_str(), "review" | "working" | "planning");
    if !untold.is_empty() && can_wake && quiet_enough(&untold, now) {
        out.woke = Some(wake_message(mr.number, &untold));
        for t in &untold {
            conn.execute("UPDATE mr_threads SET notified_note = last_other_id WHERE card_id = ?1 AND thread_id = ?2", params![card.id, t.thread_id]).map_err(|e| e.to_string())?;
        }
        set_fixing(conn, &card.id, true)?;
    }
    // A conflict over the part below (spec 8) keeps it fixing until the
    // card pushes the fix.
    if pending == 0 && mr.fixing && card.sync_state.as_deref() != Some("conflict") {
        set_fixing(conn, &card.id, false)?;
    }
    if pending == 0 {
        let facts = MergeFacts { pending_threads: Some(0), ..facts };
        let rules = forge.rules(&facts.target);
        let verdict = super::policy::check(&policy, &facts, Some(&rules));
        super::policy::remember(&card.id, &verdict);
        out.ready = verdict.ready;
        if verdict.ready && !mr.ready_notified {
            conn.execute("UPDATE card_mrs SET ready_notified = 1 WHERE card_id = ?1", params![card.id]).map_err(|e| e.to_string())?;
            out.notices.push((format!("{}: !{} meets the policy", card.key, mr.number), "Every condition holds. A person merges it: Hangar doesn't.".into()));
        }
    }
    Ok(out)
}

// ------------------------------------------------------------- app

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

fn repo_of<R: Runtime>(app: &AppHandle<R>, project_id: &str) -> Result<crate::forges::RepoRef, String> {
    let path: String = with_conn(app, |c| c.query_row("SELECT path FROM projects WHERE id = ?1", params![project_id], |r| r.get(0)).map_err(|e| e.to_string()))?;
    crate::forges::detect_repo(std::path::Path::new(&path))
}

/// Tells the card's session: typed into its terminal when open, else it
/// reopens in its own conversation with the message (taking a slot, or
/// waiting in the queue for one).
pub fn wake<R: Runtime>(app: &AppHandle<R>, card: &Card, message: &str) -> Result<(), String> {
    // Open here or on another machine (spec 11): typed into its session.
    if super::remote::is_open(app, card) {
        return super::remote::tell(app, card, message);
    }
    super::desk::leave_message(&card.id, message);
    with_conn(app, |c| cards::queue_first(c, &card.id, "hangar"))?;
    super::board::kick(app, &card.agent_id);
    Ok(())
}

/// One round over one card, with its effects.
pub fn check_card<R: Runtime>(app: &AppHandle<R>, card_id: &str) -> Result<Round, String> {
    let mut card = with_conn(app, |c| cards::get(c, card_id))?;
    let repo = repo_of(app, &card.project_id)?;
    if with_conn(app, |c| Ok(card_mr(c, card_id)))?.is_none() {
        let Some(number) = crate::forges::merge::find_open(&repo, &card.branch)? else { return Ok(Round::default()) };
        with_conn(app, |c| record_mr(c, card_id, number, "", None))?;
        card = with_conn(app, |c| cards::get(c, card_id))?;
    }
    let forge = Live(repo);
    let was_fixing = card.fixing;
    let was_done = card.state == "done";
    let number = card.mr_number.ok_or("the card has no merge request")?;
    // The forge is read first, without the database lock, so a slow forge
    // never holds it.
    let facts = forge.facts(number);
    let threads = forge.threads(number);
    let rules = facts.as_ref().map(|f| forge.rules(&f.target)).unwrap_or_default();
    let cached = Cached { facts, threads, rules, commit: |sha: &str| forge.commit_url(sha) };
    let result = with_conn(app, |c| round(c, &card, &cached, chrono::Utc::now()))?;
    if let Some(message) = &result.woke {
        if let Err(e) = wake(app, &card, message) {
            log::warn!("heartbeat: could not wake {} — {e}", card.key);
        }
        // Spec 14: whoever listens to «comentarios en MR» hears it too. The
        // card's own agent was already woken to fix them.
        let agent = with_conn(app, |c| super::get(c, &card.agent_id)).map(|a| a.name).unwrap_or_default();
        let subject = format!("comments:{}:{}", card.id, chrono::Utc::now().timestamp() / 600);
        let summary = format!("!{number} ({} de {agent}) tiene {} hilo(s) por responder. {agent} ya fue avisado para corregirlos; tú analiza si algo no es suyo (una decisión, otra tarea) y díselo a quien toque.", card.key, result.pending);
        let _ = with_conn(app, |c| super::routing::record(c, "mr_comment", Some(&card.project_id), &subject, &summary).map(|_| ()));
    }
    if was_fixing && result.pending == 0 {
        back_in_review(app, &card);
    }
    for (title, body) in &result.notices {
        crate::notifications::record(app, crate::notifications::kind::TASK, |_| true, title, body, crate::notifications::Target::new("agent", card.agent_id.clone()));
    }
    if result.merged || result.woke.is_some() || result.pending > 0 || was_fixing {
        let _ = app.emit("agent-cards-changed", ());
    }
    if result.merged {
        super::board::kick(app, &card.agent_id);
        // The parts stacked on it go back to its target and come up to date
        // (spec 8). Only once, when it turns done.
        if !was_done {
            super::cascade::spawn(app, &card.id, super::cascade::Event::Merged);
        }
    }
    Ok(result)
}

/// The forge's answers read before taking the database lock.
struct Cached<F: Fn(&str) -> String> {
    facts: Result<MergeFacts, String>,
    threads: Result<Vec<Thread>, String>,
    rules: BranchRules,
    commit: F,
}

impl<F: Fn(&str) -> String> ThreadForge for Cached<F> {
    fn threads(&self, _: i64) -> Result<Vec<Thread>, String> {
        self.threads.clone()
    }
    fn reply(&self, _: i64, _: &Thread, _: &str) -> Result<String, String> {
        Err("a heartbeat round doesn't write".into())
    }
    fn resolve(&self, _: i64, _: &Thread) -> Result<(), String> {
        Err("a heartbeat round doesn't write".into())
    }
    fn commit_url(&self, sha: &str) -> String {
        (self.commit)(sha)
    }
}

impl<F: Fn(&str) -> String> HeartbeatForge for Cached<F> {
    fn facts(&self, _: i64) -> Result<MergeFacts, String> {
        self.facts.clone()
    }
    fn rules(&self, _: &str) -> BranchRules {
        self.rules.clone()
    }
}

/// Nothing left to answer: the card no longer holds a slot, and a task that
/// went to in progress meanwhile (after a question) goes back to in review —
/// one of the allowed moves.
fn back_in_review<R: Runtime>(app: &AppHandle<R>, card: &Card) {
    let map = with_conn(app, |c| Ok(cards::role_map(c, &card.project_id, &card.source_id))).unwrap_or_default();
    if card.source_kind == "clickup" && !map.is_empty() && card.last_status.as_deref().and_then(|s| map.role_of(s)) == Some(cards::Role::InProgress) {
        if let Err(e) = super::board::tracker_for(app, card).and_then(|t| cards::move_task(card, &map, &t, cards::Role::InReview, false)) {
            log::warn!("heartbeat: {} stays where it is — {e}", card.key);
        }
    }
    super::board::kick(app, &card.agent_id);
}

/// The agent's cards a round looks at: in review, or with an open merge
/// request Hangar knows of, and not done.
pub fn watched(conn: &Connection, agent_id: &str, project_id: Option<&str>) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id FROM agent_cards a WHERE agent_id = ?1 AND (?2 IS NULL OR project_id = ?2) AND state != 'done'
             AND (state = 'review' OR EXISTS (SELECT 1 FROM card_mrs m WHERE m.card_id = a.id AND m.state = 'opened'))",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map(params![agent_id, project_id], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// A round over every watched card of an agent (in a project, or all).
pub fn check_agent<R: Runtime>(app: &AppHandle<R>, agent_id: &str, project_id: Option<&str>) -> Vec<(String, Result<Round, String>)> {
    let ids = with_conn(app, |c| watched(c, agent_id, project_id)).unwrap_or_default();
    ids.into_iter()
        .map(|id| {
            let r = check_card(app, &id);
            if let Err(e) = &r {
                log::warn!("heartbeat: card {id} — {e}");
            }
            (id, r)
        })
        .collect()
}

static WAKER: Mutex<Option<Sender<()>>> = Mutex::new(None);

/// Starts the watcher. A round per agent every `heartbeat_minutes`; a card
/// with comments waiting for the quiet minutes is looked at again each
/// minute until its session is told.
pub fn watch<R: Runtime>(app: AppHandle<R>) {
    let (tx, rx) = channel::<()>();
    if let Ok(mut w) = WAKER.lock() {
        *w = Some(tx);
    }
    std::thread::spawn(move || {
        let mut last: HashMap<String, Instant> = HashMap::new();
        loop {
            let _ = rx.recv_timeout(TICK);
            // Cards on other machines that went quiet, or came back (spec 11).
            super::remote::watch(&app);
            let agents = with_conn(&app, super::list).unwrap_or_default();
            for agent in agents.iter().filter(|a| a.heartbeat_minutes > 0) {
                let due = last.get(&agent.id).is_none_or(|at| at.elapsed() >= Duration::from_secs(agent.heartbeat_minutes as u64 * 60));
                let waiting: Vec<String> = with_conn(&app, |c| {
                    let mut stmt = c
                        .prepare("SELECT DISTINCT t.card_id FROM mr_threads t JOIN agent_cards a ON a.id = t.card_id WHERE a.agent_id = ?1 AND t.state = 'pending' AND (t.notified_note IS NULL OR t.notified_note != t.last_other_id)")
                        .map_err(|e| e.to_string())?;
                    let rows = stmt.query_map(params![agent.id], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
                    Ok(rows.filter_map(Result::ok).collect())
                })
                .unwrap_or_default();
                if due {
                    last.insert(agent.id.clone(), Instant::now());
                    check_agent(&app, &agent.id, None);
                } else {
                    for id in waiting {
                        let _ = check_card(&app, &id);
                    }
                }
            }
        }
    });
}

/// Looks again soon (after an agent's settings change, say).
pub fn nudge() {
    if let Some(tx) = WAKER.lock().ok().and_then(|w| w.clone()) {
        let _ = tx.send(());
    }
}

// ------------------------------------------------------------- commands

/// The threads Hangar follows on a card's merge request, as last read.
#[tauri::command]
pub fn card_threads(db: tauri::State<DbConnection>, card_id: String) -> Result<Vec<StoredThread>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    threads(&conn, &card_id)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundView {
    pub woke: bool,
    pub pending: usize,
    pub merged: bool,
    pub closed: bool,
    pub ready: bool,
    /// The card has no merge request open.
    pub none: bool,
}

/// «Revisar ahora»: a round over one card. Reads the forge, wakes the
/// session if comments wait, never writes to the forge.
#[tauri::command]
pub async fn check_card_now(app: AppHandle, card_id: String) -> Result<RoundView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let r = check_card(&app, &card_id)?;
        let none = with_conn(&app, |c| Ok(card_mr(c, &card_id).is_none()))?;
        Ok(RoundView { woke: r.woke.is_some(), pending: r.pending, merged: r.merged, closed: r.closed, ready: r.ready, none })
    })
    .await
    .map_err(|e| e.to_string())?
}

// ------------------------------------------------------------- reply

/// `mr_reply`: answers one thread of the card's own merge request, with the
/// mark and, when given, a link to a commit that is on the pushed branch.
/// Resolves it when the project's policy says the agent does.
pub fn reply(conn_card: (&Card, &super::policy::Policy, &str), forge: &dyn ThreadForge, number: i64, thread_id: &str, body: &str, commit_on_branch: Option<&str>) -> Result<(String, bool), String> {
    let (card, policy, agent_name) = conn_card;
    let body = body.trim();
    if body.is_empty() {
        return Err("say what you did".into());
    }
    if body.chars().count() > 4_000 {
        return Err("keep the reply under 4000 characters".into());
    }
    let threads = forge.threads(number)?;
    let thread = threads.iter().find(|t| t.id == thread_id).ok_or_else(|| format!("merge request !{number} of {} has no thread [{thread_id}]: see mr_threads", card.key))?;
    let link = commit_on_branch.map(|sha| format!("\n\nCommit: {}", forge.commit_url(sha))).unwrap_or_default();
    let text = format!("{} {body}{link}", mark(agent_name));
    let note = forge.reply(number, thread, &text)?;
    let resolve = policy.threads == super::policy::Threads::AgentResolves && thread.resolvable && !thread.resolved;
    if resolve {
        forge.resolve(number, thread)?;
    }
    Ok((note, resolve))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forges::threads::Note;
    use std::cell::RefCell;

    fn note(id: &str, author: &str, at: &str) -> Note {
        Note { id: id.into(), author: author.into(), body: format!("note {id}"), created_at: at.into() }
    }

    fn thread(id: &str, notes: Vec<Note>) -> Thread {
        Thread { id: id.into(), kind: "diff", path: Some("a.rs".into()), line: Some(3), resolvable: true, resolved: false, notes }
    }

    #[test]
    fn a_thread_is_judged_by_who_wrote_last() {
        let none = HashSet::new();
        let t = thread("t", vec![note("1", "ana", "2026-12-22T10:00:00Z")]);
        assert_eq!(judge(&t, &none, None, &[], None).unwrap().state, "pending");
        // Our reply comes after: answered. Same author as the user's own
        // comments, told apart by the posted id.
        let mine: HashSet<String> = ["2".to_string()].into();
        let t = thread("t", vec![note("1", "me", "a"), note("2", "me", "b")]);
        assert_eq!(judge(&t, &mine, None, &[], None).unwrap().state, "answered");
        // Someone writes again: pending.
        let t = thread("t", vec![note("1", "ana", "a"), note("2", "me", "b"), note("3", "ana", "c")]);
        let j = judge(&t, &mine, None, &[], None).unwrap();
        assert_eq!((j.state.as_str(), j.last_other_id.as_deref()), ("pending", Some("3")));
        // A reply outside the thread (GitHub's general comments).
        let answers: HashSet<String> = ["1".to_string()].into();
        let t = thread("t", vec![note("1", "ana", "a")]);
        assert_eq!(judge(&t, &none, Some(&answers), &[], None).unwrap().state, "answered");
        // Only ignored authors or only us: no thread to follow.
        let t = thread("t", vec![note("1", "sonar-bot", "a")]);
        assert!(judge(&t, &none, None, &["@Sonar-Bot".into()], None).is_none());
        assert!(judge(&thread("t", vec![note("2", "me", "a")]), &mine, None, &[], None).is_none());
    }

    #[test]
    fn a_resolved_thread_comes_back_when_someone_writes() {
        let none = HashSet::new();
        let mut t = thread("t", vec![note("1", "ana", "a")]);
        t.resolved = true;
        let first = judge(&t, &none, None, &[], None).unwrap();
        assert_eq!(first.state, "resolved");
        t.notes.push(note("4", "ana", "d"));
        assert_eq!(judge(&t, &none, None, &[], Some(&first)).unwrap().state, "pending", "a new note in a resolved thread");
        let again = judge(&t, &none, None, &[], Some(&StoredThread { last_other_id: Some("4".into()), ..first })).unwrap();
        assert_eq!(again.state, "resolved", "nothing new since");
    }

    #[test]
    fn the_session_is_told_after_two_quiet_minutes() {
        let at = |s: &str| StoredThread {
            thread_id: "t".into(),
            kind: "diff".into(),
            path: Some("a.rs".into()),
            line: Some(3),
            resolvable: true,
            resolved: false,
            last_other_id: Some("1".into()),
            last_other_at: Some(s.into()),
            last_other_author: Some("ana".into()),
            last_other_body: Some("rename\nthis".into()),
            state: "pending".into(),
            notified_note: None,
        };
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-22T10:03:00Z").unwrap().with_timezone(&chrono::Utc);
        let (old, fresh) = (at("2026-12-22T10:00:30Z"), at("2026-12-22T10:02:00Z"));
        assert!(quiet_enough(&[&old], now));
        assert!(!quiet_enough(&[&old, &fresh], now), "the newest decides");
        assert!(quiet_enough(&[&at("not a date")], now));
        let told = StoredThread { notified_note: Some("1".into()), ..old.clone() };
        assert!(untold(&[told]).is_empty());
        let msg = wake_message(12, &[&old]);
        assert!(msg.starts_with("New review comments on merge request !12: [t] a.rs:3 @ana: «rename this»"), "{msg}");
        assert!(!msg.contains('\n'));
    }

    /// A simulated forge: threads, facts and what was written to it.
    pub(crate) struct Sim {
        pub threads: RefCell<Vec<Thread>>,
        pub facts: RefCell<MergeFacts>,
        pub written: RefCell<Vec<String>>,
        pub next: RefCell<u32>,
    }

    impl Sim {
        pub fn new(threads: Vec<Thread>) -> Sim {
            Sim {
                threads: RefCell::new(threads),
                facts: RefCell::new(MergeFacts { number: 12, url: "u".into(), state: "opened".into(), target: "dev".into(), approved_by: vec!["ana".into()], pipeline: Some("success".into()), conflicts: Some(false), unresolved_threads: Some(0), ..Default::default() }),
                written: RefCell::new(Vec::new()),
                next: RefCell::new(100),
            }
        }
    }

    impl ThreadForge for Sim {
        fn threads(&self, _: i64) -> Result<Vec<Thread>, String> {
            Ok(self.threads.borrow().clone())
        }
        fn reply(&self, _: i64, thread: &Thread, body: &str) -> Result<String, String> {
            let id = {
                let mut n = self.next.borrow_mut();
                *n += 1;
                n.to_string()
            };
            self.written.borrow_mut().push(format!("reply {} {body}", thread.id));
            if let Some(t) = self.threads.borrow_mut().iter_mut().find(|t| t.id == thread.id) {
                t.notes.push(Note { id: id.clone(), author: "me".into(), body: body.into(), created_at: "z".into() });
            }
            Ok(id)
        }
        fn resolve(&self, _: i64, thread: &Thread) -> Result<(), String> {
            self.written.borrow_mut().push(format!("resolve {}", thread.id));
            if let Some(t) = self.threads.borrow_mut().iter_mut().find(|t| t.id == thread.id) {
                t.resolved = true;
            }
            Ok(())
        }
        fn commit_url(&self, sha: &str) -> String {
            format!("https://forge/commit/{sha}")
        }
    }

    impl HeartbeatForge for Sim {
        fn facts(&self, _: i64) -> Result<MergeFacts, String> {
            Ok(self.facts.borrow().clone())
        }
        fn rules(&self, _: &str) -> BranchRules {
            BranchRules::default()
        }
    }

    fn setup() -> (Connection, Card) {
        let conn = cards::tests::conn();
        conn.execute_batch(crate::db::INTEGRATION_POLICY_DDL).unwrap();
        let new = cards::NewCard { task: cards::tests::task("1"), branch: "feat/CU-1".into(), create: true, base_branch: None, notes: None, feature: None };
        let card = cards::enqueue(&conn, "a1", "p1", &new).unwrap();
        cards::set_state(&conn, &card.id, "review", "hangar", Some("verificar"), "merge request opened").unwrap();
        record_mr(&conn, &card.id, 12, "u", Some("dev")).unwrap();
        let card = cards::get(&conn, &card.id).unwrap();
        (conn, card)
    }

    fn at(s: &str) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&chrono::Utc)
    }

    #[test]
    fn three_comments_wake_the_session_once_after_the_quiet_minutes() {
        let (conn, card) = setup();
        let sim = Sim::new(vec![
            thread("t1", vec![note("1", "ana", "2026-12-22T10:00:00Z")]),
            thread("t2", vec![note("2", "ana", "2026-12-22T10:00:30Z")]),
            thread("t3", vec![note("3", "pm", "2026-12-22T10:01:00Z")]),
        ]);
        // A minute after the last one: not yet.
        let r = round(&conn, &card, &sim, at("2026-12-22T10:02:00Z")).unwrap();
        assert_eq!((r.woke.is_none(), r.pending), (true, 3));
        // Two minutes after: one message with the three.
        let r = round(&conn, &card, &sim, at("2026-12-22T10:03:01Z")).unwrap();
        let msg = r.woke.expect("woken");
        assert!(msg.contains("[t1]") && msg.contains("[t2]") && msg.contains("[t3]"));
        let card = cards::get(&conn, &card.id).unwrap();
        assert!(card.fixing);
        assert_eq!(card.pending_threads, 3);
        assert_eq!(cards::slots_used(&conn, "a1").unwrap(), 0, "no terminal open: it takes a slot when it reopens");
        // Told: not again.
        assert!(round(&conn, &card, &sim, at("2026-12-22T10:10:00Z")).unwrap().woke.is_none());
        assert!(sim.written.borrow().is_empty(), "a round never writes to the forge");
        assert_eq!(card.last_status.as_deref(), Some("verificar"), "the task stays in review");
    }

    #[test]
    fn replies_answer_resolve_and_a_new_note_reopens() {
        let (conn, card) = setup();
        let sim = Sim::new(vec![thread("t1", vec![note("1", "ana", "2026-12-22T10:00:00Z")]), {
            let mut g = thread("g1", vec![note("2", "pm", "2026-12-22T10:00:10Z")]);
            g.kind = "general";
            g.resolvable = false;
            g
        }]);
        round(&conn, &card, &sim, at("2026-12-22T10:05:00Z")).unwrap();
        let policy = super::super::policy::Policy::default();
        let (note, resolved) = reply((&card, &policy, "Dev"), &sim, 12, "t1", "Renamed it.", Some("abc123")).unwrap();
        assert!(resolved, "the default policy: the agent resolves when it answers");
        record_posted(&conn, &card.id, "t1", &note, Some("1")).unwrap();
        let (gnote, gresolved) = reply((&card, &policy, "Dev"), &sim, 12, "g1", "Added.", None).unwrap();
        assert!(!gresolved, "a general comment can't be resolved");
        record_posted(&conn, &card.id, "g1", &gnote, Some("2")).unwrap();
        assert_eq!(sim.written.borrow()[0], "reply t1 🤖 *Agente de Hangar (Dev)*: Renamed it.\n\nCommit: https://forge/commit/abc123");
        assert_eq!(sim.written.borrow()[1], "resolve t1");
        let r = round(&conn, &card, &sim, at("2026-12-22T10:06:00Z")).unwrap();
        assert_eq!(r.pending, 0);
        assert!(!cards::get(&conn, &card.id).unwrap().fixing);
        // Our own note didn't reopen it; Ana writing again does.
        sim.threads.borrow_mut()[0].notes.push(note_of("7", "ana", "2026-12-22T10:07:00Z"));
        let r = round(&conn, &card, &sim, at("2026-12-22T10:10:00Z")).unwrap();
        assert_eq!(r.pending, 1);
        assert!(r.woke.unwrap().contains("[t1]"));
        // Wrong thread, empty, too long.
        assert!(reply((&card, &policy, "Dev"), &sim, 12, "nope", "x", None).is_err());
        assert!(reply((&card, &policy, "Dev"), &sim, 12, "t1", "  ", None).is_err());
        assert!(reply((&card, &policy, "Dev"), &sim, 12, "t1", &"x".repeat(4001), None).is_err());
        let author = super::super::policy::Policy { threads: super::super::policy::Threads::AuthorResolves, ..Default::default() };
        sim.threads.borrow_mut()[0].resolved = false;
        assert!(!reply((&card, &author, "Dev"), &sim, 12, "t1", "ok", None).unwrap().1, "only the author resolves");
    }

    fn note_of(id: &str, author: &str, at: &str) -> Note {
        note(id, author, at)
    }

    #[test]
    fn merged_closed_and_ready_are_told_once() {
        let (conn, card) = setup();
        let policy = super::super::policy::Policy {
            targets: vec![super::super::policy::TargetRule {
                pattern: "dev".into(),
                merge: super::super::policy::Merge::Conditions,
                conditions: super::super::policy::Conditions { approvals: true, pipeline: true, comments: true, ..Default::default() },
            }],
            approvers: super::super::policy::Approvers { users: vec!["ana".into()], need: super::super::policy::Need::All },
            ..Default::default()
        };
        super::super::policy::save(&conn, "p1", &policy).unwrap();
        let sim = Sim::new(vec![]);
        let r = round(&conn, &card, &sim, at("2026-12-22T10:00:00Z")).unwrap();
        assert!(r.ready);
        assert_eq!(r.notices.len(), 1);
        assert!(round(&conn, &card, &sim, at("2026-12-22T10:10:00Z")).unwrap().notices.is_empty(), "told once");

        sim.facts.borrow_mut().state = "closed".into();
        assert_eq!(round(&conn, &card, &sim, at("2026-12-22T10:20:00Z")).unwrap().notices.len(), 1);
        assert!(round(&conn, &card, &sim, at("2026-12-22T10:30:00Z")).unwrap().notices.is_empty());

        sim.facts.borrow_mut().state = "merged".into();
        let r = round(&conn, &card, &sim, at("2026-12-22T10:40:00Z")).unwrap();
        assert!(r.merged);
        let card = cards::get(&conn, &card.id).unwrap();
        assert_eq!(card.state, "done");
        assert_eq!(card.last_status.as_deref(), Some("verificar"), "the tracker isn't touched");
    }

    #[test]
    fn a_closed_session_reopens_with_the_message_and_holds_a_slot() {
        let (conn, card) = setup();
        conn.execute("UPDATE card_mrs SET fixing = 1 WHERE card_id = ?1", params![card.id]).unwrap();
        // One slot, held by another card: the queue can't start this one
        // while the test looks at it.
        conn.execute("UPDATE agents SET max_parallel = 1 WHERE id = 'a1'", []).unwrap();
        let filler = cards::enqueue(&conn, "a1", "p1", &cards::NewCard { task: cards::tests::task("2"), branch: "feat/CU-2".into(), create: true, base_branch: None, notes: None, feature: None }).unwrap();
        cards::set_state(&conn, &filler.id, "working", "agent", None, "").unwrap();
        cards::attach(&conn, &filler.id, None, Some("t-fill"), None).unwrap();
        let app = tauri::test::mock_app();
        app.manage(DbConnection(Mutex::new(conn)));
        let handle = app.handle().clone();
        wake(&handle, &card, "New review comments on merge request !12").unwrap();
        let now = with_conn(&handle, |c| cards::get(c, &card.id)).unwrap();
        assert_eq!(now.state, "queued", "it waits for a slot like any other");
        assert_eq!(super::super::desk::take_pending(&card.id).as_deref(), Some("New review comments on merge request !12"));
        // Reopened (as `board::start` leaves it): in review, fixing, with a
        // terminal — that holds a slot until no thread is pending.
        with_conn(&handle, |c| {
            cards::set_state(c, &card.id, "review", "hangar", None, "reopened for review comments")?;
            cards::attach(c, &card.id, None, Some("t9"), None)
        })
        .unwrap();
        assert_eq!(with_conn(&handle, |c| cards::slots_used(c, "a1")).unwrap(), 2);
        with_conn(&handle, |c| set_fixing(c, &card.id, false)).unwrap();
        assert_eq!(with_conn(&handle, |c| cards::slots_used(c, "a1")).unwrap(), 1, "a card in review that isn't fixing doesn't");
    }

    #[test]
    fn ignored_authors_wake_nobody() {
        let (conn, card) = setup();
        let policy = super::super::policy::Policy { ignored_authors: vec!["sonar-bot".into()], ..Default::default() };
        super::super::policy::save(&conn, "p1", &policy).unwrap();
        let sim = Sim::new(vec![thread("t1", vec![note("1", "sonar-bot", "2026-12-22T10:00:00Z")])]);
        let r = round(&conn, &card, &sim, at("2026-12-22T11:00:00Z")).unwrap();
        assert_eq!((r.pending, r.woke), (0, None));
    }
}
