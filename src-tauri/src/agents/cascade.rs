//! Stacked parts kept up to date (spec 8). Only cards that started stacked
//! (spec 6) are ever touched, so a project that never stacks sees nothing of
//! this.
//!
//! Two moments call for a cascade, both seen without a model:
//!
//! - the part below was **merged** (the heartbeat sees it, spec 7): the merge
//!   request above is pointed where the one below went, unless the forge did
//!   it already, and the card stops stacking on a merged part;
//! - the part below **moved** (a `git_push` of its card).
//!
//! Then each part above is brought up to date, from the bottom up, with the
//! project's strategy (`policy::StackUpdate`): `git merge`, or `git rebase
//! --onto` the tip it sat on, pushed with `--force-with-lease` and only on the
//! card's own branch. Hangar does it in the card's worktree only while its
//! session is closed and the worktree clean; an open session is told instead
//! and integrates itself (agents never force-push, so it merges). A conflict
//! is aborted, the card is woken with the files, and the parts above it wait.

use super::cards::{self, Card};
use super::policy::StackUpdate;
use crate::commands::pull_requests::git_capture_with_env;
use crate::db::DbConnection;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// What happened to the part below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Its merge request was merged.
    Merged,
    /// New commits were pushed to its branch.
    Moved,
}

// ------------------------------------------------------------- the plan

/// What to do with one part directly above.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub card_id: String,
    pub key: String,
    /// The part below was merged into this branch: the card goes back to it
    /// (and onto the card whose branch it is, when that one isn't merged).
    pub unstack: Option<(String, Option<String>)>,
    /// The merge request above, to point at `unstack`'s branch if it still
    /// targets the merged one.
    pub retarget: Option<i64>,
    /// The branch it is brought up to date with.
    pub onto: String,
    /// Its session is open: told, its worktree left alone.
    pub tell: bool,
}

/// What a cascade does with the parts directly above `below`, from the
/// database alone. `open` says whether a card's session is open.
pub fn plan(conn: &Connection, below: &Card, event: Event, merged_into: Option<&str>, open: &dyn Fn(&Card) -> bool) -> Result<Vec<Plan>, String> {
    let above = cards::stacked_above(conn, &below.id)?;
    let mut out = Vec::new();
    for card in above {
        let (unstack, onto) = match (event, merged_into) {
            (Event::Merged, Some(target)) => {
                // Merged into another part that isn't merged yet: it stacks on
                // that one now.
                let onto_card: Option<String> = conn
                    .query_row(
                        "SELECT id FROM agent_cards WHERE project_id = ?1 AND branch = ?2 AND state != 'done' AND id != ?3 LIMIT 1",
                        params![card.project_id, target, card.id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                (Some((target.to_string(), onto_card)), target.to_string())
            }
            (Event::Merged, None) => return Err(format!("{}'s merge request was merged into a branch Hangar doesn't know", below.key)),
            (Event::Moved, _) => (None, below.branch.clone()),
        };
        out.push(Plan {
            card_id: card.id.clone(),
            key: card.key.clone(),
            retarget: if unstack.is_some() { card.mr_number } else { None },
            unstack,
            onto,
            tell: open(&card),
        });
    }
    Ok(out)
}

// ------------------------------------------------------------- git

/// How bringing one branch up to date went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The branch has new commits; its new tip.
    Updated(String),
    /// Nothing to do: the branch already had everything.
    Current,
    /// It didn't apply; the worktree is as it was. The files in conflict.
    Conflict(Vec<String>),
    /// Uncommitted changes in the worktree: left alone.
    Dirty,
}

fn git(dir: &Path, args: &[&str], env: &[(String, String)]) -> Result<String, String> {
    git_capture_with_env(dir, args, env)
}

fn conflicted(dir: &Path) -> Vec<String> {
    git(dir, &["diff", "--name-only", "--diff-filter=U"], &[]).map(|out| out.lines().map(str::to_string).filter(|l| !l.is_empty()).collect()).unwrap_or_default()
}

/// Brings the branch checked out in `dir` up to date with `onto` (a ref such
/// as `origin/dev`). With `Rebase`, the commits up to `old_tip` — the part
/// below as the branch had it — are dropped, so a squash-merged part leaves
/// only the branch's own commits.
pub fn update(dir: &Path, strategy: StackUpdate, onto: &str, old_tip: Option<&str>, env: &[(String, String)]) -> Result<Outcome, String> {
    if !git(dir, &["status", "--porcelain"], &[])?.trim().is_empty() {
        return Ok(Outcome::Dirty);
    }
    let before = git(dir, &["rev-parse", "HEAD"], &[])?;
    if git(dir, &["merge-base", "--is-ancestor", onto, "HEAD"], &[]).is_ok() {
        return Ok(Outcome::Current);
    }
    let result = match strategy {
        StackUpdate::Merge => git(dir, &["merge", "--no-edit", onto], env),
        StackUpdate::Rebase => {
            let upstream = match old_tip.filter(|sha| git(dir, &["merge-base", "--is-ancestor", sha, "HEAD"], &[]).is_ok()) {
                Some(sha) => sha.to_string(),
                None => git(dir, &["merge-base", "HEAD", onto], &[])?,
            };
            git(dir, &["rebase", "--onto", onto, &upstream], env)
        }
    };
    if let Err(e) = result {
        let files = conflicted(dir);
        let _ = match strategy {
            StackUpdate::Merge => git(dir, &["merge", "--abort"], &[]),
            StackUpdate::Rebase => git(dir, &["rebase", "--abort"], &[]),
        };
        if files.is_empty() {
            return Err(e);
        }
        return Ok(Outcome::Conflict(files));
    }
    let after = git(dir, &["rev-parse", "HEAD"], &[])?;
    Ok(if after == before { Outcome::Current } else { Outcome::Updated(after) })
}

// ------------------------------------------------------------- app

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

/// Cards a cascade is running for, so a push and a heartbeat round never run
/// two over the same part at once.
static RUNNING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

struct Running(String);

impl Running {
    fn take(id: &str) -> Option<Running> {
        let mut guard = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        guard.get_or_insert_with(HashSet::new).insert(id.to_string()).then(|| Running(id.to_string()))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Ok(mut guard) = RUNNING.lock() {
            guard.get_or_insert_with(HashSet::new).remove(&self.0);
        }
    }
}

/// Runs the cascade over the parts above `below_id` in the background.
pub fn spawn<R: Runtime>(app: &AppHandle<R>, below_id: &str, event: Event) {
    let (app, id) = (app.clone(), below_id.to_string());
    std::thread::spawn(move || {
        let mut report = Report::default();
        if let Err(e) = run(&app, &id, event, &mut report) {
            log::warn!("cascade over {id}: {e}");
        }
        report.tell(&app);
    });
}

/// What a whole cascade did, told once at the end.
#[derive(Default)]
struct Report {
    agent_id: Option<String>,
    onto: Option<String>,
    updated: Vec<String>,
    stuck: Vec<(String, String)>,
    feature_done: Option<(String, String)>,
}

impl Report {
    fn tell<R: Runtime>(&self, app: &AppHandle<R>) {
        let Some(agent) = self.agent_id.clone() else { return };
        let target = || crate::notifications::Target::new("agent", agent.clone());
        let record = |title: &str, body: &str| crate::notifications::record(app, crate::notifications::kind::TASK, |_| true, title, body, target());
        if !self.updated.is_empty() {
            let title = format!("{} updated over {}", join_keys(&self.updated), self.onto.clone().unwrap_or_default());
            record(&title, "The stacked parts above were brought up to date and pushed. Their merge requests' pipelines check them.");
        }
        for (key, why) in &self.stuck {
            record(&format!("{key}: stuck updating its stacked part"), why);
        }
        if let Some((feature, base)) = &self.feature_done {
            record(&format!("Every part of {feature} is in {base}"), "Taking the base further is a decision for people: Hangar opens no merge request for it.");
        }
        let _ = app.emit("agent-cards-changed", ());
    }
}

fn join_keys(keys: &[String]) -> String {
    match keys {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The worktree a card's branch is checked out in, if Hangar still has it.
fn worktree_of(conn: &Connection, card: &Card) -> Option<PathBuf> {
    let id = card.session_id.as_deref()?;
    let path: Option<String> = conn.query_row("SELECT worktree_path FROM sessions WHERE id = ?1", params![id], |r| r.get(0)).optional().ok().flatten().flatten();
    path.map(PathBuf::from).filter(|p| p.is_dir())
}

/// A worktree Hangar opens just for the update, removed afterwards.
struct Scratch {
    repo: PathBuf,
    dir: PathBuf,
}

impl Scratch {
    fn open(repo: &Path, branch: &str) -> Result<Scratch, String> {
        let dir = std::env::temp_dir().join(format!("hangar-cascade-{}", uuid::Uuid::new_v4()));
        git(repo, &["worktree", "add", &dir.to_string_lossy(), branch], &[])?;
        Ok(Scratch { repo: repo.to_path_buf(), dir })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = git(&self.repo, &["worktree", "remove", "--force", &self.dir.to_string_lossy()], &[]);
    }
}

fn run<R: Runtime>(app: &AppHandle<R>, below_id: &str, event: Event, report: &mut Report) -> Result<(), String> {
    let Some(_running) = Running::take(below_id) else {
        log::info!("cascade: one already runs over {below_id}");
        return Ok(());
    };
    // Open here, or running on another machine (spec 11): Hangar has no
    // worktree of a card there, so its session is told and integrates.
    let open = |card: &Card| super::remote::is_open(app, card) || card.machine_id.is_some();
    let (below, plans, policy, project_path) = with_conn(app, |c| {
        let below = cards::get(c, below_id)?;
        let merged_into: Option<String> = match event {
            Event::Merged => c.query_row("SELECT target FROM card_mrs WHERE card_id = ?1", params![below_id], |r| r.get(0)).optional().map_err(|e| e.to_string())?.flatten(),
            Event::Moved => None,
        };
        let plans = plan(c, &below, event, merged_into.as_deref(), &open)?;
        let policy = super::policy::load(c, &below.project_id);
        let path: String = c.query_row("SELECT path FROM projects WHERE id = ?1", params![below.project_id], |r| r.get(0)).map_err(|e| e.to_string())?;
        Ok((below, plans, policy, PathBuf::from(path)))
    })?;
    report.agent_id.get_or_insert(below.agent_id.clone());
    if event == Event::Merged {
        report.feature_done = feature_done(app, &below);
    }
    let env = crate::git_identity::git_env_for_project(app, &below.project_id);
    let _ = git(&project_path, &["fetch", "--prune", "origin"], &env);
    for p in plans {
        report.onto.get_or_insert(p.onto.clone());
        match one(app, &below, &p, policy.stack_update, &project_path, &env) {
            Ok(true) => {
                report.updated.push(p.key.clone());
                run(app, &p.card_id, Event::Moved, report)?;
            }
            Ok(false) => {}
            Err(why) => {
                let _ = with_conn(app, |c| cards::set_sync(c, &p.card_id, Some("failed"), Some(&why)));
                report.stuck.push((p.key.clone(), why));
            }
        }
    }
    Ok(())
}

/// The ref a part is brought up to date with: the remote's, or the local
/// branch when it was never pushed.
fn onto_ref(repo: &Path, branch: &str) -> String {
    let remote = format!("refs/remotes/origin/{branch}");
    if git(repo, &["rev-parse", "--verify", "--quiet", &remote], &[]).is_ok() {
        remote
    } else {
        format!("refs/heads/{branch}")
    }
}

/// One part above. `Ok(true)`: its branch moved, so the parts above it come
/// next.
fn one<R: Runtime>(app: &AppHandle<R>, below: &Card, p: &Plan, strategy: StackUpdate, repo: &Path, env: &[(String, String)]) -> Result<bool, String> {
    if let Some((base, onto_card)) = &p.unstack {
        with_conn(app, |c| cards::unstack(c, &p.card_id, base, onto_card.as_deref()))?;
        if let Some(number) = p.retarget {
            retarget(app, below, &p.card_id, number, base)?;
        }
    }
    let card = with_conn(app, |c| cards::get(c, &p.card_id))?;
    // Not started yet: its branch will be cut from the right place.
    if git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{}", card.branch)], &[]).is_err() {
        return Ok(false);
    }
    let onto = onto_ref(repo, &p.onto);
    let short = p.onto.clone();
    if p.tell {
        let message = format!(
            "Hangar: the part below changed ({} {}). When you reach a good point, fetch with git_fetch, run `git merge {}`, resolve anything in conflict, run the tests and push with git_push. Don't rebase: agents never force-push.",
            below.key,
            if p.unstack.is_some() { format!("was merged into {short}") } else { format!("has new commits on {short}") },
            onto.trim_start_matches("refs/remotes/").trim_start_matches("refs/heads/"),
        );
        if card.terminal_id.is_some() {
            if let Err(e) = super::remote::tell(app, &card, &message) {
                log::warn!("cascade: couldn't tell {} — {e}", card.key);
            }
        }
        with_conn(app, |c| cards::set_sync(c, &card.id, Some("behind"), Some(&format!("behind {short}: its session was told"))))?;
        return Ok(false);
    }
    with_conn(app, |c| cards::set_sync(c, &card.id, Some("updating"), Some(&format!("updating over {short}"))))?;
    let _ = app.emit("agent-cards-changed", ());
    let existing = with_conn(app, |c| Ok(worktree_of(c, &card)))?;
    let scratch = match &existing {
        Some(_) => None,
        None => Some(Scratch::open(repo, &card.branch)?),
    };
    let dir = existing.as_deref().unwrap_or_else(|| scratch.as_ref().map(|s| s.dir.as_path()).unwrap_or(repo));
    if git(dir, &["rev-parse", "--abbrev-ref", "HEAD"], &[]).ok().as_deref() != Some(card.branch.as_str()) {
        return Err(format!("its worktree isn't on {} any more: left alone", card.branch));
    }
    // The remote tip before, for the lease of a rewrite.
    let remote_before = git(dir, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/origin/{}", card.branch)], &[]).ok();
    let old_tip = card.stack_base_sha.clone().or_else(|| git(dir, &["merge-base", "HEAD", &format!("refs/heads/{}", below.branch)], &[]).ok());
    let base_tip = git(dir, &["rev-parse", &onto], &[]).ok();
    match update(dir, strategy, &onto, old_tip.as_deref(), env)? {
        Outcome::Current => {
            with_conn(app, |c| {
                cards::set_stack_base(c, &card.id, base_tip.as_deref())?;
                cards::set_sync(c, &card.id, Some("current"), Some(&format!("up to date with {short}")))
            })?;
            Ok(false)
        }
        Outcome::Updated(_) => {
            if let Some(expected) = remote_before {
                push(app, &card, dir, strategy, &expected, env)?;
            }
            with_conn(app, |c| {
                cards::set_stack_base(c, &card.id, base_tip.as_deref())?;
                cards::set_sync(c, &card.id, Some("current"), Some(&format!("up to date with {short}")))
            })?;
            Ok(true)
        }
        Outcome::Conflict(files) => {
            let note = format!("conflict updating over {short}: {}", files.join(", "));
            with_conn(app, |c| {
                cards::set_sync(c, &card.id, Some("conflict"), Some(&note))?;
                if card.mr_number.is_some() {
                    super::heartbeat::set_fixing(c, &card.id, true)?;
                }
                Ok(())
            })?;
            let message = format!(
                "Hangar: {} changed and your branch doesn't apply cleanly over {short} ({}). Fetch with git_fetch, run `git merge {}`, resolve the conflicts, run the tests and push with git_push. If you can't decide how, ask with ask_user.",
                below.key,
                files.join(", "),
                onto.trim_start_matches("refs/remotes/").trim_start_matches("refs/heads/"),
            );
            super::heartbeat::wake(app, &card, &message)?;
            Err(note)
        }
        Outcome::Dirty => {
            let note = format!("uncommitted changes in its worktree: not updated over {short}");
            with_conn(app, |c| cards::set_sync(c, &card.id, Some("behind"), Some(&note)))?;
            Err(note)
        }
    }
}

/// Points the merge request above at `branch`, unless the forge did it.
fn retarget<R: Runtime>(app: &AppHandle<R>, below: &Card, card_id: &str, number: i64, branch: &str) -> Result<(), String> {
    let path: String = with_conn(app, |c| c.query_row("SELECT path FROM projects WHERE id = ?1", params![below.project_id], |r| r.get(0)).map_err(|e| e.to_string()))?;
    let repo = crate::forges::detect_repo(Path::new(&path))?;
    let facts = crate::forges::merge::merge_facts(&repo, number)?;
    if facts.state == "opened" && facts.target == below.branch {
        crate::forges::merge::retarget(&repo, number, branch)?;
        log::info!("cascade: !{number} now targets {branch}");
    }
    with_conn(app, |c| c.execute("UPDATE card_mrs SET target = ?2 WHERE card_id = ?1", params![card_id, branch]).map(|_| ()).map_err(|e| e.to_string()))
}

/// Pushes a part Hangar brought up to date: plainly after a merge, with a
/// lease after a rebase, and only within `git_tools`' limits.
fn push<R: Runtime>(app: &AppHandle<R>, card: &Card, dir: &Path, strategy: StackUpdate, expected: &str, env: &[(String, String)]) -> Result<(), String> {
    use super::git_tools;
    let origin = git_tools::origin_url(dir)?;
    let key = git_tools::repo_key(&origin);
    let repo = crate::forges::parse_repo_from_url(&origin);
    let default_branch = repo.as_ref().and_then(|r| crate::forges::default_branch(r, dir)).unwrap_or_else(|| crate::commands::pull_requests::detect_default_branch(dir));
    let mut protected = repo.as_ref().and_then(crate::forges::protected_branches).unwrap_or_default();
    let owned = with_conn(app, |c| {
        protected.extend(super::policy::extra_protected(c, &card.project_id));
        super::mcp::owned(c, &key, &card.branch)
    })?;
    match strategy {
        StackUpdate::Merge => git_tools::push(dir, &card.branch, env, Some(&default_branch), &protected, owned).map(|_| ()),
        StackUpdate::Rebase => git_tools::push_rewrite(dir, &card.branch, &card.branch, expected, env, Some(&default_branch), &protected, owned),
    }
}

/// Every card of the merged part's feature is done: its title and where the
/// last part went.
fn feature_done<R: Runtime>(app: &AppHandle<R>, below: &Card) -> Option<(String, String)> {
    let feature = below.feature.as_ref()?;
    with_conn(app, |c| {
        let mut stmt = c.prepare("SELECT feature_json, state FROM agent_cards WHERE project_id = ?1 AND feature_json IS NOT NULL").map_err(|e| e.to_string())?;
        let rows: Vec<(String, String)> = stmt.query_map(params![below.project_id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?.filter_map(Result::ok).collect();
        let parts: Vec<&String> = rows.iter().filter(|(json, _)| serde_json::from_str::<cards::FeatureLink>(json).map(|f| f.path == feature.path).unwrap_or(false)).map(|(_, state)| state).collect();
        let target: Option<String> = c.query_row("SELECT target FROM card_mrs WHERE card_id = ?1", params![below.id], |r| r.get(0)).optional().map_err(|e| e.to_string())?.flatten();
        Ok((parts.len() > 1 && parts.iter().all(|s| s.as_str() == "done")).then(|| (feature.title.clone(), target.unwrap_or_default())))
    })
    .ok()
    .flatten()
}

/// After a card's own push: whether it now holds what it was behind on (or
/// in conflict over), so its chip says it's current again.
pub fn after_push(conn: &Connection, card: &Card, dir: &Path) -> Result<(), String> {
    after_push_at(conn, card, dir, "HEAD")
}

/// `after_push` against any tip: `HEAD` in the card's worktree, or
/// `refs/remotes/origin/<branch>` for a card pushed from another machine
/// (spec 11), whose worktree isn't here.
pub fn after_push_at(conn: &Connection, card: &Card, dir: &Path, tip: &str) -> Result<(), String> {
    if !matches!(card.sync_state.as_deref(), Some("behind" | "conflict" | "failed")) {
        return Ok(());
    }
    let Some(target) = cards::target_branch(conn, card) else { return Ok(()) };
    let onto = onto_ref(dir, &target);
    if git(dir, &["merge-base", "--is-ancestor", &onto, tip], &[]).is_ok() {
        let tip = git(dir, &["rev-parse", &onto], &[]).ok();
        cards::set_stack_base(conn, &card.id, tip.as_deref())?;
        cards::set_sync(conn, &card.id, Some("current"), Some(&format!("up to date with {target}")))?;
        if card.pending_threads == 0 {
            super::heartbeat::set_fixing(conn, &card.id, false)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn sh(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").args(args).current_dir(dir).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(dir: &Path, file: &str, text: &str, msg: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        sh(dir, &["add", file]);
        sh(dir, &["commit", "-q", "-m", msg]);
    }

    fn env() -> Vec<(String, String)> {
        ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"].iter().map(|k| (k.to_string(), "t".into())).chain(["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"].iter().map(|k| (k.to_string(), "t@t".into()))).collect()
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// dev ← A (a.txt) ← B (b.txt). Returns the repo and A's tip.
    fn stack() -> (TempDir, String) {
        let t = TempDir(std::env::temp_dir().join(format!("hangar-cascade-test-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir_all(t.path()).unwrap();
        let d = t.path();
        sh(d, &["init", "-q", "-b", "dev"]);
        commit(d, "base.txt", "base\n", "base");
        sh(d, &["switch", "-q", "-c", "feat/a"]);
        commit(d, "a.txt", "a1\n", "a1");
        commit(d, "a.txt", "a1\na2\n", "a2");
        let a_tip = sh(d, &["rev-parse", "HEAD"]);
        sh(d, &["switch", "-q", "-c", "feat/b"]);
        commit(d, "b.txt", "b\n", "b");
        (t, a_tip)
    }

    fn own_commits(d: &Path, base: &str) -> Vec<String> {
        sh(d, &["log", "--format=%s", &format!("{base}..HEAD")]).lines().map(str::to_string).collect()
    }

    #[test]
    fn a_merge_commit_below_is_merged_or_rebased_in() {
        for strategy in [StackUpdate::Merge, StackUpdate::Rebase] {
            let (t, a_tip) = stack();
            let d = t.path();
            sh(d, &["switch", "-q", "dev"]);
            sh(d, &["merge", "-q", "--no-ff", "-m", "merge a", "feat/a"]);
            sh(d, &["switch", "-q", "feat/b"]);
            let out = update(d, strategy, "dev", Some(&a_tip), &env()).unwrap();
            assert!(matches!(out, Outcome::Updated(_)), "{strategy:?}: {out:?}");
            assert!(sh(d, &["merge-base", "--is-ancestor", "dev", "HEAD"]).is_empty());
            assert!(own_commits(d, "dev").contains(&"b".to_string()));
        }
    }

    #[test]
    fn after_a_squash_a_rebase_keeps_only_the_branchs_own_commits() {
        let (t, a_tip) = stack();
        let d = t.path();
        sh(d, &["switch", "-q", "dev"]);
        sh(d, &["merge", "-q", "--squash", "feat/a"]);
        sh(d, &["commit", "-q", "-m", "a (squashed)"]);
        sh(d, &["switch", "-q", "feat/b"]);
        assert_eq!(update(d, StackUpdate::Rebase, "dev", Some(&a_tip), &env()).unwrap(), Outcome::Updated(sh(d, &["rev-parse", "HEAD"])));
        assert_eq!(own_commits(d, "dev"), vec!["b".to_string()], "a1 and a2 are dropped: they're in dev as the squash");
        // A merge keeps them reachable but applies cleanly.
        let (t, _) = stack();
        let d = t.path();
        sh(d, &["switch", "-q", "dev"]);
        sh(d, &["merge", "-q", "--squash", "feat/a"]);
        sh(d, &["commit", "-q", "-m", "a (squashed)"]);
        sh(d, &["switch", "-q", "feat/b"]);
        assert!(matches!(update(d, StackUpdate::Merge, "dev", None, &env()).unwrap(), Outcome::Updated(_)));
    }

    #[test]
    fn a_fast_forward_below_needs_nothing() {
        let (t, a_tip) = stack();
        let d = t.path();
        sh(d, &["switch", "-q", "dev"]);
        sh(d, &["merge", "-q", "--ff-only", "feat/a"]);
        sh(d, &["switch", "-q", "feat/b"]);
        for strategy in [StackUpdate::Merge, StackUpdate::Rebase] {
            assert_eq!(update(d, strategy, "dev", Some(&a_tip), &env()).unwrap(), Outcome::Current);
        }
    }

    #[test]
    fn new_commits_below_are_brought_up() {
        let (t, a_tip) = stack();
        let d = t.path();
        sh(d, &["switch", "-q", "feat/a"]);
        commit(d, "a.txt", "a1\na2\na3\n", "a3 (review)");
        sh(d, &["switch", "-q", "feat/b"]);
        assert!(matches!(update(d, StackUpdate::Rebase, "feat/a", Some(&a_tip), &env()).unwrap(), Outcome::Updated(_)));
        assert_eq!(own_commits(d, "feat/a"), vec!["b".to_string()]);
        assert!(std::fs::read_to_string(d.join("a.txt")).unwrap().contains("a3"));
    }

    #[test]
    fn a_conflict_is_aborted_and_named() {
        for strategy in [StackUpdate::Merge, StackUpdate::Rebase] {
            let (t, a_tip) = stack();
            let d = t.path();
            commit(d, "a.txt", "mine\n", "b touches a");
            let head = sh(d, &["rev-parse", "HEAD"]);
            sh(d, &["switch", "-q", "feat/a"]);
            commit(d, "a.txt", "theirs\n", "a changes a");
            sh(d, &["switch", "-q", "feat/b"]);
            assert_eq!(update(d, strategy, "feat/a", Some(&a_tip), &env()).unwrap(), Outcome::Conflict(vec!["a.txt".into()]), "{strategy:?}");
            assert_eq!(sh(d, &["rev-parse", "HEAD"]), head, "the branch is as it was");
            assert!(sh(d, &["status", "--porcelain"]).is_empty(), "and so is the worktree");
        }
    }

    #[test]
    fn a_dirty_worktree_is_left_alone() {
        let (t, a_tip) = stack();
        let d = t.path();
        std::fs::write(d.join("b.txt"), "half done\n").unwrap();
        assert_eq!(update(d, StackUpdate::Merge, "dev", Some(&a_tip), &env()).unwrap(), Outcome::Dirty);
        assert_eq!(std::fs::read_to_string(d.join("b.txt")).unwrap(), "half done\n");
    }

    fn conn() -> Connection {
        cards::tests::conn()
    }

    fn card(conn: &Connection, id: &str, on: Option<&str>) -> Card {
        let new = cards::NewCard { task: cards::tests::task(id), branch: format!("feat/CU-{id}"), create: true, base_branch: Some("dev".into()), notes: None, feature: None };
        let card = cards::enqueue(conn, "a1", "p1", &new).unwrap();
        cards::set_stack(conn, &card.id, on).unwrap();
        cards::get(conn, &card.id).unwrap()
    }

    #[test]
    fn the_plan_covers_the_parts_directly_above() {
        let conn = conn();
        let a = card(&conn, "1", None);
        let b = card(&conn, "2", Some(&a.id));
        let c = card(&conn, "3", Some(&b.id));
        let _side = card(&conn, "4", Some(&a.id));
        let done = card(&conn, "5", Some(&a.id));
        cards::set_state(&conn, &done.id, "done", "hangar", None, "").unwrap();
        conn.execute("INSERT INTO card_mrs (card_id, number, url, target) VALUES (?1, 12, '', ?2)", params![b.id, a.branch]).unwrap();
        let shut = |_: &Card| false;

        // A moved: B and the side part come up, C only after B moved.
        let moved = plan(&conn, &a, Event::Moved, None, &shut).unwrap();
        assert_eq!(moved.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(), vec!["CU-2", "CU-4"]);
        assert!(moved.iter().all(|p| p.onto == "feat/CU-1" && p.unstack.is_none() && p.retarget.is_none() && !p.tell));
        assert_eq!(plan(&conn, &b, Event::Moved, None, &shut).unwrap().iter().map(|p| p.key.clone()).collect::<Vec<_>>(), vec![c.key.clone()]);

        // A merged into dev: back to dev, and B's merge request is retargeted.
        let merged = plan(&conn, &a, Event::Merged, Some("dev"), &shut).unwrap();
        assert_eq!(merged[0].unstack, Some(("dev".into(), None)));
        assert_eq!(merged[0].retarget, Some(12));
        assert_eq!(merged[0].onto, "dev");
        assert_eq!(merged[1].retarget, None, "the side part has no merge request yet");

        // B merged into another part that isn't merged: C stacks on that one.
        let merged = plan(&conn, &b, Event::Merged, Some("feat/CU-1"), &shut).unwrap();
        assert_eq!(merged[0].unstack, Some(("feat/CU-1".into(), Some(a.id.clone()))));

        // An open session is told, never updated.
        let open = |card: &Card| card.id == b.id;
        assert!(plan(&conn, &a, Event::Moved, None, &open).unwrap()[0].tell);

        // Nothing stacks on C.
        assert!(plan(&conn, &c, Event::Merged, Some("dev"), &shut).unwrap().is_empty());
    }

    #[test]
    fn unstacking_moves_the_card_to_the_base() {
        let conn = conn();
        let a = card(&conn, "1", None);
        let b = card(&conn, "2", Some(&a.id));
        cards::unstack(&conn, &b.id, "dev", None).unwrap();
        let b = cards::get(&conn, &b.id).unwrap();
        assert_eq!((b.stacked_on.as_deref(), b.base_branch.as_deref()), (None, Some("dev")));
        assert_eq!(cards::target_branch(&conn, &b).as_deref(), Some("dev"));
    }

    #[test]
    fn keys_read_as_a_list() {
        assert_eq!(join_keys(&["CU-3".into()]), "CU-3");
        assert_eq!(join_keys(&["CU-3".into(), "CU-4".into()]), "CU-3 and CU-4");
        assert_eq!(join_keys(&["CU-3".into(), "CU-4".into(), "CU-5".into()]), "CU-3, CU-4 and CU-5");
    }
}
