//! Merging a card's merge request when the project's policy allows it (spec
//! 9). This is the **only** place in Hangar that merges: the agent asks with
//! `merge_request_merge`, and Hangar decides on facts read at that moment.
//!
//! In order, every one of them has to hold:
//! 1. the project's switch, «Hangar puede fusionar en este proyecto», is on
//!    (off by default);
//! 2. the card has its own merge request, from its own branch;
//! 3. it is open;
//! 4. the target's rule says «con condiciones», and the target doesn't
//!    publish a build — into those Hangar never merges, it only tells;
//! 5. `policy::check` passes on fresh facts, including the threads the
//!    heartbeat follows;
//! 6. the forge knows the head commit: the merge is pinned to it, so anything
//!    pushed after the check makes the forge refuse.
//!
//! Then it merges with the policy's method, leaves a marked comment saying why,
//! and the heartbeat turns the card done and runs the cascade, exactly as when
//! a person merges. The task tracker isn't touched; nothing is approved.

use super::policy::{self, Merge, Policy, Verdict};
use crate::forges::merge::{BranchRules, MergeFacts};
use rusqlite::{params, Connection};
use serde::Serialize;

/// The forge, as a merge needs it. `Live` in the app, a simulation in tests.
pub trait MergeForge {
    fn facts(&self, number: i64) -> Result<MergeFacts, String>;
    fn rules(&self, target: &str) -> BranchRules;
    fn merge(&self, number: i64, head_sha: &str, method: &str, delete_branch: bool, source: &str) -> Result<(), String>;
    fn comment(&self, number: i64, body: &str) -> Result<(), String>;
}

pub struct Live(pub crate::forges::RepoRef);

impl MergeForge for Live {
    fn facts(&self, number: i64) -> Result<MergeFacts, String> {
        crate::forges::merge::merge_facts(&self.0, number)
    }
    fn rules(&self, target: &str) -> BranchRules {
        crate::forges::merge::branch_rules(&self.0, &[target.to_string()])
    }
    fn merge(&self, number: i64, head_sha: &str, method: &str, delete_branch: bool, source: &str) -> Result<(), String> {
        crate::forges::merge::merge_now(&self.0, number, head_sha, method, delete_branch, source)
    }
    fn comment(&self, number: i64, body: &str) -> Result<(), String> {
        crate::forges::merge::comment(&self.0, number, body)
    }
}

/// What a request needs from the card and the project, read before touching
/// the forge.
pub struct Input<'a> {
    pub card_branch: &'a str,
    pub mr_number: Option<i64>,
    /// Threads the heartbeat follows that wait for the agent (spec 7).
    pub pending_threads: usize,
    pub agent_name: &'a str,
    pub policy: &'a Policy,
    pub default_branch: Option<&'a str>,
}

/// What was merged, for `card_merges`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Merged {
    pub number: i64,
    pub sha: String,
    pub method: String,
    pub target: String,
    pub rule: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub merged: Option<Merged>,
    /// For the agent, in English: what happened or what is missing.
    pub reason: String,
    pub verdict: Option<Verdict>,
}

fn refused(reason: impl Into<String>, verdict: Option<Verdict>) -> Attempt {
    Attempt { merged: None, reason: reason.into(), verdict }
}

/// Why a target never gets merged by Hangar, if it doesn't: no rule, «nunca»,
/// or a branch that publishes a build. `None`: its rule allows it.
pub fn blocked_target(policy: &Policy, target: &str, default_branch: Option<&str>) -> Option<String> {
    match policy::target_rule(policy, target) {
        Some(r) if r.merge == Merge::Conditions => {
            (policy::publishes_build(target, default_branch) || policy::publishes_build(&r.pattern, default_branch))
                .then(|| format!("{target} publishes a build: Hangar never merges into it, it only tells. A person merges it."))
        }
        _ => Some(format!("this project doesn't merge into {target}: a person does.")),
    }
}

/// What the card's «¿Se podría fusionar?» adds (spec 9): `None` when the
/// switch is off (nothing to say), else whether Hangar would merge it now and,
/// if not, why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WouldMerge {
    pub merges: bool,
    pub reason: Option<String>,
}

pub fn would_merge(policy: &Policy, v: &Verdict, default_branch: Option<&str>) -> Option<WouldMerge> {
    if !policy.merging_enabled {
        return None;
    }
    if let Some(why) = blocked_target(policy, &v.target, default_branch) {
        return Some(WouldMerge { merges: false, reason: Some(why) });
    }
    Some(if v.ready { WouldMerge { merges: true, reason: None } } else { WouldMerge { merges: false, reason: Some("not every condition holds yet".into()) } })
}

/// The checks, in order, then the merge and its comment. Nothing is written to
/// the forge unless every check holds.
pub fn attempt(input: &Input, forge: &impl MergeForge) -> Attempt {
    if !input.policy.merging_enabled {
        return refused("Hangar doesn't merge in this project (its switch is off): a person merges it.", None);
    }
    let Some(number) = input.mr_number else {
        return refused("your card has no merge request yet: open it with open_merge_request.", None);
    };
    let facts = match forge.facts(number) {
        Ok(f) => f,
        Err(e) => return refused(format!("the merge request couldn't be read, so nothing was merged: {e}"), None),
    };
    if !facts.source.is_empty() && facts.source != input.card_branch {
        return refused(format!("!{number} comes from {}, not from your branch {}: Hangar only merges a card's own merge request.", facts.source, input.card_branch), None);
    }
    if facts.state != "opened" {
        return refused(format!("!{number} is {}, not open: there is nothing to merge.", facts.state), None);
    }
    if let Some(why) = blocked_target(input.policy, &facts.target, input.default_branch) {
        return refused(why, None);
    }
    let facts = MergeFacts { pending_threads: Some(input.pending_threads), ..facts };
    let rules = forge.rules(&facts.target);
    let verdict = policy::check(input.policy, &facts, Some(&rules));
    if !verdict.ready {
        return refused(format!("not merged, something is missing:\n{}", missing(&verdict)), Some(verdict));
    }
    let Some(sha) = facts.head_sha.clone() else {
        return refused("the forge didn't say which commit is the head, and Hangar doesn't merge blind: try again.", Some(verdict));
    };
    let rule = verdict.rule.clone().unwrap_or_else(|| facts.target.clone());
    let method = input.policy.method.as_str();
    if let Err(e) = forge.merge(number, &sha, method, input.policy.delete_branch, &facts.source) {
        return refused(forge_refusal(&e), Some(verdict));
    }
    if let Err(e) = forge.comment(number, &comment(input.agent_name, &rule, &facts.target, &verdict, &sha)) {
        // Merged all the same: the note is a courtesy, the record is in Hangar.
        log::warn!("merged !{number} but couldn't leave the note: {e}");
    }
    let merged = Merged { number, sha, method: method.to_string(), target: facts.target.clone(), rule };
    Attempt { reason: format!("Merged !{number} into {} ({method}). The card turns done; the stacked parts above, if any, come up to date.", merged.target), merged: Some(merged), verdict: Some(verdict) }
}

/// The conditions still missing, one per line, in English for the agent.
fn missing(v: &Verdict) -> String {
    policy::describe(v).lines().filter(|l| l.starts_with("- [missing]") || l.starts_with("- [can't be read]")).collect::<Vec<_>>().join("\n")
}

/// The forge's no, worded. A head that moved is the one worth explaining.
fn forge_refusal(e: &str) -> String {
    let lower = e.to_lowercase();
    if lower.contains("sha") || lower.contains("head branch was modified") || lower.contains("409") {
        "the branch moved after the check (something was pushed), so the forge refused and nothing was merged. Check again with merge_check.".to_string()
    } else {
        format!("the forge refused the merge, nothing was merged: {e}")
    }
}

/// The note left on the merge request: who merged it and on what grounds.
pub fn comment(agent_name: &str, rule: &str, target: &str, v: &Verdict, sha: &str) -> String {
    let held: Vec<String> = v
        .conditions
        .iter()
        .filter(|c| !matches!(c.kind, "open" | "rule"))
        .map(|c| match c.kind {
            "approvals" => format!("- aprobaciones ({})", c.detail),
            "comments" => "- hilos contestados y resueltos".to_string(),
            "pipeline" => "- pipeline en verde".to_string(),
            "conflicts" => "- sin conflictos con el destino".to_string(),
            "draft" => "- no es borrador".to_string(),
            "label" => format!("- etiqueta «{}»", c.detail),
            other => format!("- {other}"),
        })
        .collect();
    let short = &sha[..sha.len().min(10)];
    format!(
        "{} Hangar fusionó esta MR en `{target}` porque cumple la regla «{rule}» de la política de integración del proyecto:\n{}\n\nCommit fusionado: `{short}`.",
        super::heartbeat::mark(agent_name),
        if held.is_empty() { "- (la regla no pide más condiciones)".to_string() } else { held.join("\n") }
    )
}

/// Keeps who merged what (spec 9: «que se vea quién fusionó»).
pub fn record(conn: &Connection, card_id: &str, agent_name: &str, m: &Merged) -> Result<(), String> {
    conn.execute(
        "INSERT INTO card_merges (card_id, number, sha, method, target, rule, agent_name, merged_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![card_id, m.number, m.sha, m.method, m.target, m.rule, agent_name, chrono::Utc::now().to_rfc3339()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Whether Hangar merged this card's merge request.
pub fn merged_by_hangar(conn: &Connection, card_id: &str) -> bool {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM card_merges WHERE card_id = ?1)", params![card_id], |r| r.get(0)).unwrap_or(false)
}

// ------------------------------------------------------------- app

use crate::db::DbConnection;
use tauri::{AppHandle, Manager, Runtime};

/// `merge_request_merge`: the card asks, Hangar checks and maybe merges.
/// Returns the answer for the agent.
pub fn request<R: Runtime>(app: &AppHandle<R>, card_id: &str, agent_name: &str) -> Result<String, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let (card, policy, path) = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        let card = super::cards::get(&conn, card_id)?;
        let policy = policy::load(&conn, &card.project_id);
        let path: String = conn.query_row("SELECT path FROM projects WHERE id = ?1", params![card.project_id], |r| r.get(0)).map_err(|_| "the project has no folder".to_string())?;
        (card, policy, std::path::PathBuf::from(path))
    };
    // Switched off: answered without reading the forge at all.
    if !policy.merging_enabled {
        return Ok(attempt(&Input { card_branch: &card.branch, mr_number: None, pending_threads: 0, agent_name, policy: &policy, default_branch: None }, &Never).reason);
    }
    let repo = crate::forges::detect_repo(&path)?;
    let default_branch = crate::forges::default_branch(&repo, &path);
    // The forge is read and written without the database lock.
    let input = Input {
        card_branch: &card.branch,
        mr_number: card.mr_number,
        pending_threads: card.pending_threads as usize,
        agent_name,
        policy: &policy,
        default_branch: default_branch.as_deref(),
    };
    let result = attempt(&input, &Live(repo));
    match &result.merged {
        Some(m) => {
            {
                let conn = db.0.lock().map_err(|e| e.to_string())?;
                record(&conn, card_id, agent_name, m)?;
            }
            log::info!("merged !{} for {} into {} ({})", m.number, card.key, m.target, m.method);
            // The heartbeat sees it merged: done, the notice, the cascade.
            if let Err(e) = super::heartbeat::check_card(app, card_id) {
                log::warn!("after merging {}: {e}", card.key);
            }
        }
        None => {
            if let Some(v) = &result.verdict {
                policy::remember(card_id, v);
            }
            crate::notifications::record(
                app,
                crate::notifications::kind::TASK,
                |_| true,
                &format!("{}: Hangar didn't merge it", card.key),
                &result.reason,
                crate::notifications::Target::new("agent", card.agent_id.clone()),
            );
        }
    }
    Ok(result.reason)
}

/// Used only when the switch is off: answers without any forge.
struct Never;

impl MergeForge for Never {
    fn facts(&self, _: i64) -> Result<MergeFacts, String> {
        Err("not read".into())
    }
    fn rules(&self, _: &str) -> BranchRules {
        BranchRules::default()
    }
    fn merge(&self, _: i64, _: &str, _: &str, _: bool, _: &str) -> Result<(), String> {
        Err("never".into())
    }
    fn comment(&self, _: i64, _: &str) -> Result<(), String> {
        Err("never".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::policy::{Approvers, Conditions, Need, TargetRule};
    use std::cell::RefCell;

    struct Sim {
        facts: RefCell<MergeFacts>,
        /// The head the forge has *now*: a merge pinned to another is refused.
        head_now: RefCell<String>,
        written: RefCell<Vec<String>>,
        read: RefCell<usize>,
    }

    impl Sim {
        fn new() -> Sim {
            Sim {
                facts: RefCell::new(MergeFacts {
                    number: 12,
                    url: "u".into(),
                    state: "opened".into(),
                    target: "feat/CU-9/base".into(),
                    source: "feat/CU-1".into(),
                    head_sha: Some("abc1234567".into()),
                    approved_by: vec!["ana".into()],
                    pipeline: Some("success".into()),
                    conflicts: Some(false),
                    unresolved_threads: Some(0),
                    ..Default::default()
                }),
                head_now: RefCell::new("abc1234567".into()),
                written: RefCell::new(Vec::new()),
                read: RefCell::new(0),
            }
        }
    }

    impl MergeForge for Sim {
        fn facts(&self, _: i64) -> Result<MergeFacts, String> {
            *self.read.borrow_mut() += 1;
            Ok(self.facts.borrow().clone())
        }
        fn rules(&self, _: &str) -> BranchRules {
            BranchRules::default()
        }
        fn merge(&self, n: i64, sha: &str, method: &str, delete: bool, source: &str) -> Result<(), String> {
            if sha != self.head_now.borrow().as_str() {
                return Err("409 SHA does not match HEAD of source branch".into());
            }
            self.written.borrow_mut().push(format!("merge {n} {sha} {method} {delete} {source}"));
            Ok(())
        }
        fn comment(&self, n: i64, body: &str) -> Result<(), String> {
            self.written.borrow_mut().push(format!("comment {n} {body}"));
            Ok(())
        }
    }

    fn policy() -> Policy {
        Policy {
            merging_enabled: true,
            protected: vec!["feat/*/base".into()],
            targets: vec![
                TargetRule { pattern: "feat/*/base".into(), merge: Merge::Conditions, conditions: Conditions { approvals: true, comments: true, pipeline: true, ..Default::default() } },
                TargetRule { pattern: "dev".into(), merge: Merge::Conditions, conditions: Conditions { approvals: true, pipeline: true, ..Default::default() } },
                TargetRule { pattern: "release".into(), merge: Merge::Never, conditions: Conditions::default() },
                TargetRule { pattern: "main".into(), merge: Merge::Conditions, conditions: Conditions { approvals: true, pipeline: true, ..Default::default() } },
            ],
            approvers: Approvers { users: vec!["ana".into(), "pm".into()], need: Need::AtLeast(1) },
            method: policy::Method::Squash,
            ..Policy::default()
        }
    }

    fn input<'a>(p: &'a Policy) -> Input<'a> {
        Input { card_branch: "feat/CU-1", mr_number: Some(12), pending_threads: 0, agent_name: "Dev", policy: p, default_branch: Some("main") }
    }

    fn writes(sim: &Sim) -> usize {
        sim.written.borrow().len()
    }

    #[test]
    fn everything_holding_merges_pinned_to_the_head_and_leaves_a_note() {
        let (p, sim) = (policy(), Sim::new());
        let a = attempt(&input(&p), &sim);
        let m = a.merged.expect("merged");
        assert_eq!((m.number, m.sha.as_str(), m.method.as_str(), m.rule.as_str()), (12, "abc1234567", "squash", "feat/*/base"));
        let w = sim.written.borrow();
        assert_eq!(w[0], "merge 12 abc1234567 squash true feat/CU-1");
        assert!(w[1].starts_with("comment 12 🤖 *Agente de Hangar (Dev)*: Hangar fusionó esta MR en `feat/CU-9/base`"), "{}", w[1]);
        assert!(w[1].contains("«feat/*/base»") && w[1].contains("aprobaciones (ana)") && w[1].contains("pipeline en verde") && w[1].contains("`abc1234567`"));
    }

    #[test]
    fn with_the_switch_off_nothing_is_read_or_written() {
        let p = Policy { merging_enabled: false, ..policy() };
        let sim = Sim::new();
        let a = attempt(&input(&p), &sim);
        assert!(a.merged.is_none() && a.reason.contains("switch is off"));
        assert_eq!((*sim.read.borrow(), writes(&sim)), (0, 0));
        // The default policy too: merges nothing, ever.
        let d = Policy::default();
        assert!(!d.merging_enabled);
        assert!(attempt(&input(&d), &sim).merged.is_none());
    }

    #[test]
    fn a_missing_approval_or_a_pending_thread_keeps_it_open() {
        let (p, sim) = (policy(), Sim::new());
        sim.facts.borrow_mut().approved_by.clear();
        let a = attempt(&input(&p), &sim);
        assert!(a.merged.is_none() && a.reason.contains("approvals"), "{}", a.reason);
        let sim = Sim::new();
        let a = attempt(&Input { pending_threads: 2, ..input(&p) }, &sim);
        assert!(a.merged.is_none() && a.reason.contains("thread"), "{}", a.reason);
        let sim2 = Sim::new();
        sim2.facts.borrow_mut().pipeline = Some("running".into());
        assert!(attempt(&input(&p), &sim2).reason.contains("pipeline"));
        assert_eq!(writes(&sim) + writes(&sim2), 0);
    }

    #[test]
    fn a_head_that_moved_after_the_check_is_refused_by_the_forge() {
        let (p, sim) = (policy(), Sim::new());
        *sim.head_now.borrow_mut() = "f00d".into();
        let a = attempt(&input(&p), &sim);
        assert!(a.merged.is_none() && a.reason.contains("branch moved"), "{}", a.reason);
        assert_eq!(writes(&sim), 0, "no merge, no note");
        let sim = Sim::new();
        sim.facts.borrow_mut().head_sha = None;
        assert!(attempt(&input(&p), &sim).reason.contains("merge blind"));
        assert_eq!(writes(&sim), 0);
    }

    #[test]
    fn never_without_a_rule_on_never_or_into_a_branch_that_publishes_a_build() {
        let p = policy();
        for (target, why) in [("release", "doesn't merge into release"), ("hotfix/x", "doesn't merge into hotfix/x"), ("main", "publishes a build"), ("dev", "publishes a build")] {
            let sim = Sim::new();
            sim.facts.borrow_mut().target = target.into();
            let a = attempt(&input(&p), &sim);
            assert!(a.merged.is_none() && a.reason.contains(why), "{target}: {}", a.reason);
            assert_eq!(writes(&sim), 0, "{target}");
        }
    }

    #[test]
    fn only_the_cards_own_open_merge_request() {
        let p = policy();
        let sim = Sim::new();
        sim.facts.borrow_mut().source = "feat/someone-else".into();
        assert!(attempt(&input(&p), &sim).reason.contains("own merge request"));
        for state in ["closed", "merged"] {
            let sim = Sim::new();
            sim.facts.borrow_mut().state = state.into();
            assert!(attempt(&input(&p), &sim).reason.contains("not open"), "{state}");
            assert_eq!(writes(&sim), 0);
        }
        let sim = Sim::new();
        assert!(attempt(&Input { mr_number: None, ..input(&p) }, &sim).reason.contains("no merge request yet"));
        assert_eq!(*sim.read.borrow(), 0);
    }

    #[test]
    fn a_merge_is_recorded_with_who_asked() {
        let conn = super::super::cards::tests::conn();
        conn.execute_batch(crate::db::CARD_MERGES_DDL).unwrap();
        let new = super::super::cards::NewCard { task: super::super::cards::tests::task("1"), branch: "feat/CU-1".into(), create: true, base_branch: None, notes: None, feature: None };
        let card = super::super::cards::enqueue(&conn, "a1", "p1", &new).unwrap();
        assert!(!merged_by_hangar(&conn, &card.id));
        let m = Merged { number: 12, sha: "abc".into(), method: "squash".into(), target: "feat/CU-9/base".into(), rule: "feat/*/base".into() };
        record(&conn, &card.id, "Dev", &m).unwrap();
        assert!(merged_by_hangar(&conn, &card.id));
        let who: String = conn.query_row("SELECT agent_name FROM card_merges WHERE card_id = ?1", params![card.id], |r| r.get(0)).unwrap();
        assert_eq!(who, "Dev");
    }

    #[test]
    fn the_card_says_whether_hangar_would_merge_it() {
        let p = policy();
        let v = |target: &str, ready: bool| Verdict { number: 12, url: "u".into(), target: target.into(), rule: None, conditions: vec![], ready };
        assert_eq!(would_merge(&Policy { merging_enabled: false, ..policy() }, &v("feat/CU-9/base", true), Some("main")), None);
        assert_eq!(would_merge(&p, &v("feat/CU-9/base", true), Some("main")), Some(WouldMerge { merges: true, reason: None }));
        assert!(would_merge(&p, &v("feat/CU-9/base", false), Some("main")).unwrap().reason.unwrap().contains("not every condition"));
        assert!(would_merge(&p, &v("main", true), Some("main")).unwrap().reason.unwrap().contains("publishes a build"));
    }

    /// «Nada fusiona» (spec 9): the forge's merge is called from this module
    /// and nowhere else in Hangar.
    #[test]
    fn nothing_else_in_hangar_merges() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut callers = Vec::new();
        let mut stack = vec![src];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    if text.contains("merge_now(") && !path.ends_with("forges/merge.rs") {
                        callers.push(path.file_name().unwrap().to_string_lossy().to_string());
                    }
                }
            }
        }
        assert_eq!(callers, vec!["merging.rs".to_string()]);
    }
}
