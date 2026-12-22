//! A project's integration policy (spec 2): which branches only a merge
//! request reaches, which targets could ever be merged into and on what
//! conditions, who approves, and how a merge would be made.
//!
//! **Nothing here merges.** The policy is saved, validated, compared with the
//! forge, and used to tell — reading only — whether a merge request would
//! meet it. Merging comes with spec 9, through the same [`check`]. The default
//! policy merges nothing and tags nothing.
//!
//! Issues, warnings and conditions are returned as codes with their data, so
//! the screen words them in Spanish and the agent reads them in English.

use super::git_tools::{matches_pattern, ALWAYS_PROTECTED};
use crate::forges::merge::{BranchRules, MergeFacts};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Merge {
    #[default]
    Never,
    Conditions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Conditions {
    pub approvals: bool,
    pub comments: bool,
    pub pipeline: bool,
    pub no_conflicts: bool,
    pub not_draft: bool,
    pub labels: Vec<String>,
}

impl Conditions {
    fn any(&self) -> bool {
        self.approvals || self.comments || self.pipeline || self.no_conflicts || self.not_draft || !self.labels.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetRule {
    pub pattern: String,
    #[serde(default)]
    pub merge: Merge,
    #[serde(default)]
    pub conditions: Conditions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Need {
    All,
    AtLeast(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Approvers {
    pub users: Vec<String>,
    pub need: Need,
}

impl Default for Approvers {
    fn default() -> Self {
        Approvers { users: Vec::new(), need: Need::All }
    }
}

impl Approvers {
    /// How many approvals the policy asks.
    pub fn count(&self) -> usize {
        match self.need {
            Need::All => self.users.len(),
            Need::AtLeast(n) => n as usize,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    #[default]
    Merge,
    Squash,
    Ff,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Merge => "merge",
            Method::Squash => "squash",
            Method::Ff => "ff",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Threads {
    #[default]
    AgentResolves,
    AuthorResolves,
}

/// How Hangar brings a stacked part up to date with the part below, or with
/// the base once that one is merged (spec 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StackUpdate {
    /// `git merge`: rewrites nothing, pushed without force.
    #[default]
    Merge,
    /// `git rebase --onto`: a clean history, pushed with `--force-with-lease`
    /// and only on the card's own branch.
    Rebase,
}

/// Tags have one value: an agent never creates them (a tag publishes to
/// production). Kept as a field so the saved policy says it out loud.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Tags {
    #[default]
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Policy {
    pub version: u32,
    /// Protected on top of Hangar's fixed list, the default branch and the
    /// forge's: `feat/*/base`.
    pub protected: Vec<String>,
    pub targets: Vec<TargetRule>,
    pub approvers: Approvers,
    pub method: Method,
    pub delete_branch: bool,
    pub threads: Threads,
    pub tags: Tags,
    /// Forge users whose comments wake nobody (CI bots…), spec 7.
    pub ignored_authors: Vec<String>,
    /// How stacked parts are brought up to date (spec 8).
    pub stack_update: StackUpdate,
    /// «Hangar puede fusionar en este proyecto» (spec 9): off by default. On,
    /// a card's agent may ask to merge, and Hangar merges what meets a
    /// «con condiciones» rule into a branch that doesn't publish a build.
    pub merging_enabled: bool,
}

impl Default for Policy {
    /// Merges nothing, tags nothing.
    fn default() -> Self {
        Policy {
            version: VERSION,
            protected: Vec::new(),
            targets: Vec::new(),
            approvers: Approvers::default(),
            method: Method::Merge,
            delete_branch: true,
            threads: Threads::AgentResolves,
            tags: Tags::Never,
            ignored_authors: Vec::new(),
            stack_update: StackUpdate::Merge,
            merging_enabled: false,
        }
    }
}

// ------------------------------------------------------------- storage

pub fn load(conn: &Connection, project_id: &str) -> Policy {
    conn.query_row("SELECT policy FROM integration_policies WHERE project_id = ?1", params![project_id], |r| r.get::<_, String>(0))
        .optional()
        .ok()
        .flatten()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

pub fn save(conn: &Connection, project_id: &str, policy: &Policy) -> Result<(), String> {
    let json = serde_json::to_string(&Policy { version: VERSION, ..policy.clone() }).map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT INTO integration_policies (project_id, policy, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(project_id) DO UPDATE SET policy = excluded.policy, updated_at = excluded.updated_at",
        params![project_id, json, chrono::Utc::now().to_rfc3339()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// The branches the project protects on top of the fixed list, for
/// `git_push`.
pub fn extra_protected(conn: &Connection, project_id: &str) -> Vec<String> {
    load(conn, project_id).protected
}

// ------------------------------------------------------------- rules

/// Whether a target pattern covers a branch that publishes a build: one of
/// Hangar's fixed branches or the default branch. `*` (everything) does.
pub fn publishes_build(pattern: &str, default_branch: Option<&str>) -> bool {
    let sample = |p: &str| p.replace('*', "x");
    let mut fixed: Vec<String> = ALWAYS_PROTECTED.iter().map(|p| p.to_string()).collect();
    if let Some(d) = default_branch {
        fixed.push(d.to_string());
    }
    fixed.iter().any(|f| f == pattern || matches_pattern(pattern, &sample(f)) || matches_pattern(f, &sample(pattern)))
}

/// The rule for a target branch: an exact name first, else the longest
/// matching pattern. `None` merges never.
pub fn target_rule<'a>(policy: &'a Policy, branch: &str) -> Option<&'a TargetRule> {
    policy.targets.iter().find(|t| t.pattern == branch).or_else(|| policy.targets.iter().filter(|t| matches_pattern(&t.pattern, branch)).max_by_key(|t| t.pattern.len()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    /// `bad_pattern`, `duplicate_target`, `no_conditions`, `build_needs`,
    /// `no_approvers`, `bad_count`, `empty_label`.
    pub code: &'static str,
    pub subject: String,
}

fn issue(code: &'static str, subject: impl Into<String>) -> Issue {
    Issue { code, subject: subject.into() }
}

fn valid_pattern(p: &str) -> bool {
    !p.is_empty() && p.matches('*').count() <= 1 && !p.chars().any(|c| c.is_whitespace() || matches!(c, ':' | '~' | '^' | '?' | '[' | '\\')) && !p.starts_with('-') && !p.starts_with('/') && !p.ends_with('/')
}

/// What keeps the policy from being saved. Empty: it can be.
pub fn validate(policy: &Policy, default_branch: Option<&str>) -> Vec<Issue> {
    let mut out = Vec::new();
    for p in &policy.protected {
        if !valid_pattern(p) {
            out.push(issue("bad_pattern", p.clone()));
        }
    }
    let mut seen = std::collections::HashSet::new();
    for t in &policy.targets {
        if !valid_pattern(&t.pattern) {
            out.push(issue("bad_pattern", t.pattern.clone()));
        }
        if !seen.insert(t.pattern.as_str()) {
            out.push(issue("duplicate_target", t.pattern.clone()));
        }
        if t.merge != Merge::Conditions {
            continue;
        }
        if !t.conditions.any() {
            out.push(issue("no_conditions", t.pattern.clone()));
        }
        if publishes_build(&t.pattern, default_branch) && !(t.conditions.approvals && t.conditions.pipeline) {
            out.push(issue("build_needs", t.pattern.clone()));
        }
        if t.conditions.labels.iter().any(|l| l.trim().is_empty()) {
            out.push(issue("empty_label", t.pattern.clone()));
        }
    }
    let wants_approvals = policy.targets.iter().any(|t| t.merge == Merge::Conditions && t.conditions.approvals);
    let users: Vec<&String> = policy.approvers.users.iter().filter(|u| !u.trim().is_empty()).collect();
    if wants_approvals && users.is_empty() {
        out.push(issue("no_approvers", ""));
    }
    if let Need::AtLeast(n) = policy.approvers.need {
        if n == 0 || (!users.is_empty() && n as usize > users.len()) {
            out.push(issue("bad_count", n.to_string()));
        }
    }
    out
}

// ------------------------------------------------------------- forge

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Warning {
    /// `forge_more_approvals`, `not_member`, `method_not_allowed`,
    /// `not_protected_on_forge`, `forge_requires_pipeline`,
    /// `forge_requires_threads`, `unreadable`.
    pub code: &'static str,
    pub subject: String,
    pub detail: String,
}

fn warning(code: &'static str, subject: impl Into<String>, detail: impl Into<String>) -> Warning {
    Warning { code, subject: subject.into(), detail: detail.into() }
}

/// What the forge enforces on `branch`, in approvals: the largest rule that
/// covers it.
fn forge_approvals(rules: &BranchRules, branch: &str) -> i64 {
    rules.required_approvals.iter().filter(|(b, _)| b == "*" || matches_pattern(b, branch)).map(|(_, n)| *n).max().unwrap_or(0)
}

fn forge_pipeline(rules: &BranchRules, branch: &str) -> bool {
    rules.pipeline_required.iter().any(|b| b == "*" || matches_pattern(b, branch))
}

/// Where the policy and the forge don't agree. Changes nothing anywhere.
pub fn compare(policy: &Policy, rules: &BranchRules) -> Vec<Warning> {
    let mut out: Vec<Warning> = rules.notes.iter().map(|n| warning("unreadable", "", n.clone())).collect();
    for t in policy.targets.iter().filter(|t| t.merge == Merge::Conditions) {
        let forge = forge_approvals(rules, &t.pattern);
        let ours = if t.conditions.approvals { policy.approvers.count() as i64 } else { 0 };
        if forge > ours {
            out.push(warning("forge_more_approvals", t.pattern.clone(), format!("{forge}/{ours}")));
        }
        if forge_pipeline(rules, &t.pattern) && !t.conditions.pipeline {
            out.push(warning("forge_requires_pipeline", t.pattern.clone(), ""));
        }
        if rules.threads_required && !t.conditions.comments {
            out.push(warning("forge_requires_threads", t.pattern.clone(), ""));
        }
    }
    if let Some(members) = &rules.members {
        for u in &policy.approvers.users {
            if !members.iter().any(|m| m.eq_ignore_ascii_case(u)) {
                out.push(warning("not_member", u.clone(), ""));
            }
        }
    }
    if let Some(methods) = &rules.methods {
        if policy.targets.iter().any(|t| t.merge == Merge::Conditions) && !methods.iter().any(|m| m == policy.method.as_str()) {
            out.push(warning("method_not_allowed", policy.method.as_str(), methods.join(", ")));
        }
    }
    if let Some(forge_protected) = &rules.protected {
        let mut names: Vec<String> = policy.targets.iter().filter(|t| t.merge == Merge::Conditions).map(|t| t.pattern.clone()).chain(policy.protected.iter().cloned()).collect();
        let mut seen = std::collections::HashSet::new();
        names.retain(|n| seen.insert(n.clone()));
        for name in names {
            if !forge_protected.iter().any(|f| f == &name || matches_pattern(f, &name.replace('*', "x"))) {
                out.push(warning("not_protected_on_forge", name, ""));
            }
        }
    }
    out
}

// ------------------------------------------------------------- checker

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Condition {
    /// `open`, `rule`, `approvals`, `comments`, `pipeline`, `conflicts`,
    /// `draft`, `label`.
    pub kind: &'static str,
    /// `None`: it couldn't be read, which is never a pass.
    pub ok: Option<bool>,
    /// The fact: a pipeline status, a label, a count, a target.
    pub detail: String,
    /// Who or what is still missing.
    pub missing: Vec<String>,
}

fn cond(kind: &'static str, ok: Option<bool>, detail: impl Into<String>, missing: Vec<String>) -> Condition {
    Condition { kind, ok, detail: detail.into(), missing }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    pub number: i64,
    pub url: String,
    pub target: String,
    /// The rule's pattern; `None` when no rule covers the target.
    pub rule: Option<String>,
    pub conditions: Vec<Condition>,
    /// Every condition holds and the rule allows a merge.
    pub ready: bool,
}

/// Whether the merge request meets the policy — and the forge, whichever is
/// stricter. Pure: the same function spec 9 runs before merging.
pub fn check(policy: &Policy, facts: &MergeFacts, forge: Option<&BranchRules>) -> Verdict {
    let mut conditions = Vec::new();
    let rule = target_rule(policy, &facts.target);
    conditions.push(cond("open", Some(facts.state == "opened"), facts.state.clone(), Vec::new()));
    match rule {
        Some(r) if r.merge == Merge::Conditions => {
            conditions.push(cond("rule", Some(true), facts.target.clone(), Vec::new()));
            let c = &r.conditions;
            let forge_count = forge.map(|f| forge_approvals(f, &facts.target)).unwrap_or(0);
            if c.approvals || forge_count > 0 || facts.approvals_left.is_some_and(|n| n > 0) {
                let approved: Vec<&String> = facts.approved_by.iter().collect();
                let has = |u: &String| approved.iter().any(|a| a.eq_ignore_ascii_case(u));
                let mut missing: Vec<String> = Vec::new();
                let mut ok = true;
                if c.approvals {
                    let ours: Vec<&String> = policy.approvers.users.iter().filter(|u| has(u)).collect();
                    let need = policy.approvers.count();
                    if ours.len() < need {
                        ok = false;
                        match policy.approvers.need {
                            Need::All => missing.extend(policy.approvers.users.iter().filter(|u| !has(u)).cloned()),
                            Need::AtLeast(n) => missing.push(format!("{} of {}", n as usize - ours.len(), policy.approvers.users.join(", "))),
                        }
                    }
                }
                if (approved.len() as i64) < forge_count {
                    ok = false;
                    missing.push(format!("forge: {} more", forge_count - approved.len() as i64));
                }
                if let Some(left) = facts.approvals_left.filter(|n| *n > 0) {
                    ok = false;
                    missing.push(format!("forge: {left} more"));
                }
                missing.dedup();
                conditions.push(cond("approvals", Some(ok), facts.approved_by.join(", "), missing));
            }
            if c.comments || forge.is_some_and(|f| f.threads_required) {
                // A card's merge request is followed thread by thread (spec 7):
                // nothing pending, and resolved on the forge when the agent is
                // the one who resolves (or the forge demands it).
                let forge_demands = forge.is_some_and(|f| f.threads_required);
                let resolved = facts.unresolved_threads.map(|n| n == 0);
                let (ok, detail) = match facts.pending_threads {
                    Some(p) if p > 0 => (Some(false), p.to_string()),
                    Some(_) if policy.threads == Threads::AuthorResolves && !forge_demands => (Some(true), "0".to_string()),
                    _ => (resolved, facts.unresolved_threads.map(|n| n.to_string()).unwrap_or_default()),
                };
                conditions.push(cond("comments", ok, detail, Vec::new()));
            }
            if c.pipeline || forge.is_some_and(|f| forge_pipeline(f, &facts.target)) {
                let status = facts.pipeline.clone().unwrap_or_else(|| "none".into());
                conditions.push(cond("pipeline", Some(status == "success"), status, Vec::new()));
            }
            if c.no_conflicts {
                conditions.push(cond("conflicts", facts.conflicts.map(|has| !has), String::new(), Vec::new()));
            }
            if c.not_draft {
                conditions.push(cond("draft", Some(!facts.draft), String::new(), Vec::new()));
            }
            for label in &c.labels {
                let ok = facts.labels.iter().any(|l| l.eq_ignore_ascii_case(label));
                conditions.push(cond("label", Some(ok), label.clone(), Vec::new()));
            }
        }
        _ => conditions.push(cond("rule", Some(false), facts.target.clone(), Vec::new())),
    }
    let ready = conditions.iter().all(|c| c.ok == Some(true));
    Verdict { number: facts.number, url: facts.url.clone(), target: facts.target.clone(), rule: rule.map(|r| r.pattern.clone()), conditions, ready }
}

/// The verdict in English, for the agent and the desk. Says it can't merge.
pub fn describe(v: &Verdict) -> String {
    let mut lines = vec![format!("Merge request !{} into {}:", v.number, v.target)];
    for c in &v.conditions {
        let mark = match c.ok {
            Some(true) => "ok",
            Some(false) => "missing",
            None => "can't be read",
        };
        let what = match c.kind {
            "open" => format!("open (it is {})", c.detail),
            "rule" if c.ok == Some(false) => format!("this project doesn't merge into {}: a person does", c.detail),
            "rule" => format!("the project's policy allows merging into {} on conditions", c.detail),
            "approvals" => format!("approvals (approved by: {})", if c.detail.is_empty() { "nobody yet" } else { &c.detail }),
            "comments" => format!("every thread answered and resolved ({} unresolved)", if c.detail.is_empty() { "?" } else { &c.detail }),
            "pipeline" => format!("pipeline green (it is {})", c.detail),
            "conflicts" => "no conflicts with the target".to_string(),
            "draft" => "not a draft".to_string(),
            "label" => format!("label «{}»", c.detail),
            other => other.to_string(),
        };
        let missing = if c.missing.is_empty() { String::new() } else { format!(" — waiting for {}", c.missing.join("; ")) };
        lines.push(format!("- [{mark}] {what}{missing}"));
    }
    lines.push(if v.ready { "Everything holds. You can't merge or approve yourself: if the project lets Hangar merge, ask with merge_request_merge; otherwise a person merges it.".into() } else { "Not everything holds yet. You can't merge or approve either way.".into() });
    lines.join("\n")
}

// ------------------------------------------------------------- app

use crate::db::DbConnection;
use std::collections::HashMap;
use std::sync::Mutex;
use tauri::{AppHandle, Manager, Runtime};

/// The last verdict of each card, for the desk and the screen without
/// reading the forge again: `(verdict, read_at)`.
static LAST: Mutex<Option<HashMap<String, (Verdict, String)>>> = Mutex::new(None);

pub fn remember(card_id: &str, verdict: &Verdict) {
    if let Ok(mut last) = LAST.lock() {
        last.get_or_insert_with(HashMap::new).insert(card_id.to_string(), (verdict.clone(), chrono::Utc::now().to_rfc3339()));
    }
}

pub fn last_verdict(card_id: &str) -> Option<(Verdict, String)> {
    LAST.lock().ok()?.as_ref()?.get(card_id).cloned()
}

fn project_repo(conn: &Connection, project_id: &str) -> Result<(std::path::PathBuf, crate::forges::RepoRef), String> {
    let path = conn
        .query_row("SELECT path FROM projects WHERE id = ?1", params![project_id], |r| r.get::<_, String>(0))
        .map(std::path::PathBuf::from)
        .map_err(|_| "the project has no folder".to_string())?;
    let repo = crate::forges::detect_repo(&path)?;
    Ok((path, repo))
}

/// Reads the card's open merge request and checks it. Read only.
pub fn verdict_for_card<R: Runtime>(app: &AppHandle<R>, card_id: &str) -> Result<Verdict, String> {
    let db = app.try_state::<DbConnection>().ok_or("no database")?;
    let (card, policy, repo) = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        let card = super::cards::get(&conn, card_id)?;
        let policy = load(&conn, &card.project_id);
        let (_, repo) = project_repo(&conn, &card.project_id)?;
        (card, policy, repo)
    };
    let number = match card.mr_number {
        Some(n) => n,
        None => crate::forges::merge::find_open(&repo, &card.branch)?.ok_or_else(|| format!("{} has no open merge request from {}", card.key, card.branch))?,
    };
    let mut facts = crate::forges::merge::merge_facts(&repo, number)?;
    // The threads Hangar follows count (spec 7), once a round has read them.
    if card.mr_number.is_some() {
        facts.pending_threads = Some(card.pending_threads as usize);
    }
    let rules = crate::forges::merge::branch_rules(&repo, std::slice::from_ref(&facts.target));
    let verdict = check(&policy, &facts, Some(&rules));
    remember(card_id, &verdict);
    Ok(verdict)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyView {
    pub policy: Policy,
    /// Hangar's fixed protected branches, shown and locked.
    pub fixed: Vec<String>,
    pub default_branch: Option<String>,
    /// The forge's protected branches, when they could be read.
    pub forge_protected: Option<Vec<String>>,
    /// The project stacks parts (spec 6 rules or a stacked card): only then
    /// is the stack update shown.
    pub stacks: bool,
}

/// Whether the project stacks parts: a dependency rule says «stack», or a
/// card started stacked. A project that never stacks sees nothing of spec 8.
pub fn stacks(conn: &Connection, project_id: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM dep_rules WHERE project_id = ?1 AND action = 'stack')
             OR EXISTS (SELECT 1 FROM agent_cards WHERE project_id = ?1 AND (stacked_on IS NOT NULL OR stack_base_sha IS NOT NULL))",
        params![project_id],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

#[tauri::command]
pub async fn get_integration_policy(app: AppHandle, project_id: String) -> Result<PolicyView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let db = app.try_state::<DbConnection>().ok_or("no database")?;
        let (policy, repo, stacks) = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            (load(&conn, &project_id), project_repo(&conn, &project_id).ok(), stacks(&conn, &project_id))
        };
        let (default_branch, forge_protected) = match &repo {
            Some((path, r)) => (crate::forges::default_branch(r, path), crate::forges::protected_branches(r)),
            None => (None, None),
        };
        Ok(PolicyView { policy, fixed: ALWAYS_PROTECTED.iter().map(|s| s.to_string()).collect(), default_branch, forge_protected, stacks })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Saves the policy when nothing keeps it from it; otherwise returns the
/// issues and saves nothing.
#[tauri::command]
pub fn save_integration_policy(db: tauri::State<DbConnection>, project_id: String, policy: Policy, default_branch: Option<String>) -> Result<Vec<Issue>, String> {
    let issues = validate(&policy, default_branch.as_deref());
    if issues.is_empty() {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        save(&conn, &project_id, &policy)?;
    }
    Ok(issues)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeComparison {
    pub issues: Vec<Issue>,
    pub warnings: Vec<Warning>,
    pub members: Option<Vec<String>>,
}

/// «Comprobar con la forja»: the policy on screen (saved or not) against
/// what the forge enforces. Reads only.
#[tauri::command]
pub async fn compare_integration_policy(app: AppHandle, project_id: String, policy: Policy) -> Result<ForgeComparison, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let db = app.try_state::<DbConnection>().ok_or("no database")?;
        let (path, repo) = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            project_repo(&conn, &project_id)?
        };
        let default_branch = crate::forges::default_branch(&repo, &path);
        let branches: Vec<String> = policy.targets.iter().map(|t| t.pattern.clone()).collect();
        let rules = crate::forges::merge::branch_rules(&repo, &branches);
        Ok(ForgeComparison { issues: validate(&policy, default_branch.as_deref()), warnings: compare(&policy, &rules), members: rules.members.clone() })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardVerdict {
    #[serde(flatten)]
    pub verdict: Verdict,
    /// Whether Hangar would merge it (spec 9); absent with the switch off.
    pub hangar: Option<super::merging::WouldMerge>,
    /// Hangar already merged it.
    pub merged_by_hangar: bool,
}

/// «¿Se podría fusionar?» for one card. Reads only.
#[tauri::command]
pub async fn merge_verdict(app: AppHandle, card_id: String) -> Result<CardVerdict, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let verdict = verdict_for_card(&app, &card_id)?;
        let db = app.try_state::<DbConnection>().ok_or("no database")?;
        let (policy, path, merged_by_hangar) = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            let card = super::cards::get(&conn, &card_id)?;
            (load(&conn, &card.project_id), project_repo(&conn, &card.project_id).ok(), super::merging::merged_by_hangar(&conn, &card_id))
        };
        let hangar = if policy.merging_enabled {
            let default_branch = path.as_ref().and_then(|(p, r)| crate::forges::default_branch(r, p));
            super::merging::would_merge(&policy, &verdict, default_branch.as_deref())
        } else {
            None
        };
        Ok(CardVerdict { verdict, hangar, merged_by_hangar })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tms() -> Policy {
        let strict = Conditions { approvals: true, comments: true, pipeline: true, no_conflicts: true, not_draft: false, labels: vec![] };
        Policy {
            protected: vec!["feat/*/base".into()],
            targets: vec![
                TargetRule { pattern: "feat/*/base".into(), merge: Merge::Conditions, conditions: Conditions { approvals: true, comments: true, ..Default::default() } },
                TargetRule { pattern: "dev".into(), merge: Merge::Conditions, conditions: strict.clone() },
                TargetRule { pattern: "main".into(), merge: Merge::Never, conditions: Conditions::default() },
            ],
            approvers: Approvers { users: vec!["ana".into(), "pm".into()], need: Need::AtLeast(1) },
            ..Policy::default()
        }
    }

    fn facts(target: &str) -> MergeFacts {
        MergeFacts { number: 3, url: "u".into(), state: "opened".into(), target: target.into(), approved_by: vec!["ana".into()], pipeline: Some("success".into()), conflicts: Some(false), unresolved_threads: Some(0), ..Default::default() }
    }

    #[test]
    fn the_default_merges_nothing() {
        let p = Policy::default();
        assert!(validate(&p, Some("main")).is_empty());
        let v = check(&p, &facts("dev"), None);
        assert!(!v.ready);
        assert_eq!(v.rule, None);
        assert_eq!(v.conditions.iter().find(|c| c.kind == "rule").unwrap().ok, Some(false));
        assert!(describe(&v).contains("this project doesn't merge into dev"));
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json["tags"], "never");
        assert_eq!(json["approvers"]["need"], "all");
        let back: Policy = serde_json::from_value(serde_json::json!({"approvers": {"users": ["a"], "need": {"atLeast": 1}}})).unwrap();
        assert_eq!(back.approvers.need, Need::AtLeast(1));
        assert_eq!(back.tags, Tags::Never);
    }

    #[test]
    fn rules_are_validated() {
        assert!(validate(&tms(), Some("prod")).is_empty());
        let mut p = tms();
        p.targets[1].conditions.approvals = false;
        assert_eq!(validate(&p, None), vec![issue("build_needs", "dev")], "dev publishes a build: approvers are mandatory");
        let mut p = tms();
        p.targets[0].conditions = Conditions::default();
        assert_eq!(validate(&p, None), vec![issue("no_conditions", "feat/*/base")]);
        let mut p = tms();
        p.approvers.users.clear();
        assert!(validate(&p, None).contains(&issue("no_approvers", "")));
        let mut p = tms();
        p.approvers.need = Need::AtLeast(3);
        assert_eq!(validate(&p, None), vec![issue("bad_count", "3")]);
        let mut p = tms();
        p.protected.push("bad pattern".into());
        p.targets.push(TargetRule { pattern: "dev".into(), merge: Merge::Never, conditions: Conditions::default() });
        assert_eq!(validate(&p, None), vec![issue("bad_pattern", "bad pattern"), issue("duplicate_target", "dev")]);
        // The default branch publishes a build too, and so does `*`.
        let only_pipeline = Conditions { pipeline: true, ..Default::default() };
        for (pattern, default) in [("prod", Some("prod")), ("*", None), ("release/*", None), ("release/1.2", None)] {
            let p = Policy { targets: vec![TargetRule { pattern: pattern.into(), merge: Merge::Conditions, conditions: only_pipeline.clone() }], ..Policy::default() };
            assert_eq!(validate(&p, default), vec![issue("build_needs", pattern)], "{pattern}");
        }
        let p = Policy { targets: vec![TargetRule { pattern: "feat/*/base".into(), merge: Merge::Conditions, conditions: only_pipeline }], ..Policy::default() };
        assert!(validate(&p, Some("prod")).is_empty(), "a feature base doesn't publish a build");
    }

    #[test]
    fn the_exact_target_wins_over_a_pattern() {
        let mut p = tms();
        p.targets.push(TargetRule { pattern: "feat/editor/base".into(), merge: Merge::Never, conditions: Conditions::default() });
        assert_eq!(target_rule(&p, "feat/editor/base").unwrap().merge, Merge::Never);
        assert_eq!(target_rule(&p, "feat/other/base").unwrap().pattern, "feat/*/base");
        assert!(target_rule(&p, "staging").is_none());
    }

    #[test]
    fn the_checker_marks_each_condition() {
        let p = tms();
        let v = check(&p, &facts("dev"), None);
        assert!(v.ready, "{v:?}");
        assert_eq!(v.conditions.iter().map(|c| c.kind).collect::<Vec<_>>(), vec!["open", "rule", "approvals", "comments", "pipeline", "conflicts"]);

        let mut f = facts("dev");
        f.approved_by.clear();
        f.pipeline = Some("running".into());
        f.unresolved_threads = Some(2);
        f.conflicts = None;
        let v = check(&p, &f, None);
        assert!(!v.ready);
        let by = |k: &str| v.conditions.iter().find(|c| c.kind == k).unwrap().clone();
        assert_eq!(by("approvals").ok, Some(false));
        assert_eq!(by("approvals").missing, vec!["1 of ana, pm".to_string()]);
        assert_eq!((by("pipeline").ok, by("pipeline").detail.as_str()), (Some(false), "running"));
        assert_eq!(by("comments").ok, Some(false));
        assert_eq!(by("conflicts").ok, None, "unknown is never green");

        let mut all = tms();
        all.approvers.need = Need::All;
        let v = check(&all, &facts("dev"), None);
        assert_eq!(v.conditions.iter().find(|c| c.kind == "approvals").unwrap().missing, vec!["pm".to_string()]);

        let mut f = facts("dev");
        f.unresolved_threads = None;
        f.pipeline = None;
        let v = check(&p, &f, None);
        assert_eq!(v.conditions.iter().find(|c| c.kind == "comments").unwrap().ok, None);
        assert_eq!(v.conditions.iter().find(|c| c.kind == "pipeline").unwrap().detail, "none");

        let v = check(&p, &facts("main"), None);
        assert_eq!(v.rule.as_deref(), Some("main"));
        assert!(!v.ready, "main is never");

        let mut labelled = tms();
        labelled.targets[1].conditions.labels = vec!["QA ok".into()];
        labelled.targets[1].conditions.not_draft = true;
        let mut f = facts("dev");
        f.draft = true;
        let v = check(&labelled, &f, None);
        assert_eq!(v.conditions.iter().filter(|c| c.ok == Some(false)).map(|c| c.kind).collect::<Vec<_>>(), vec!["draft", "label"]);
        f.draft = false;
        f.labels = vec!["qa OK".into()];
        assert!(check(&labelled, &f, None).ready);

        let mut merged = facts("dev");
        merged.state = "merged".into();
        assert!(!check(&p, &merged, None).ready);
    }

    #[test]
    fn a_cards_threads_count_for_the_comments() {
        let p = tms();
        let comments = |f: &MergeFacts, p: &Policy, forge: Option<&BranchRules>| check(p, f, forge).conditions.into_iter().find(|c| c.kind == "comments").unwrap();
        let mut f = facts("dev");
        f.pending_threads = Some(2);
        assert_eq!((comments(&f, &p, None).ok, comments(&f, &p, None).detail.as_str()), (Some(false), "2"));
        // Nothing pending, but answered threads left unresolved: the agent
        // resolves them (the default), so it isn't done yet.
        f.pending_threads = Some(0);
        f.unresolved_threads = Some(1);
        assert_eq!(comments(&f, &p, None).ok, Some(false));
        // When only the author resolves, answering is enough — unless the
        // forge demands resolved threads.
        let author = Policy { threads: Threads::AuthorResolves, ..tms() };
        assert_eq!(comments(&f, &author, None).ok, Some(true));
        let demands = BranchRules { threads_required: true, ..Default::default() };
        assert_eq!(comments(&f, &author, Some(&demands)).ok, Some(false));
    }

    #[test]
    fn the_stricter_of_forge_and_policy_counts() {
        let p = tms();
        let forge = BranchRules { required_approvals: vec![("dev".into(), 2)], pipeline_required: vec!["*".into()], threads_required: true, ..Default::default() };
        let v = check(&p, &facts("dev"), Some(&forge));
        let approvals = v.conditions.iter().find(|c| c.kind == "approvals").unwrap();
        assert_eq!(approvals.ok, Some(false));
        assert_eq!(approvals.missing, vec!["forge: 1 more".to_string()]);
        // A base without pipeline or comment conditions still gets them when
        // the forge asks.
        let v = check(&p, &facts("feat/x/base"), Some(&forge));
        assert!(v.conditions.iter().any(|c| c.kind == "pipeline"));
        let mut f = facts("dev");
        f.approvals_left = Some(1);
        f.approved_by = vec!["ana".into(), "bob".into()];
        let v = check(&p, &f, None);
        assert_eq!(v.conditions.iter().find(|c| c.kind == "approvals").unwrap().missing, vec!["forge: 1 more".to_string()]);
    }

    #[test]
    fn the_forge_is_compared() {
        let p = tms();
        let forge = BranchRules {
            protected: Some(vec!["prod".into(), "dev".into()]),
            required_approvals: vec![("dev".into(), 2)],
            pipeline_required: vec![],
            threads_required: true,
            methods: Some(vec!["ff".into()]),
            members: Some(vec!["ANA".into()]),
            notes: vec!["approval rules unreadable".into()],
        };
        let codes: Vec<(&str, String)> = compare(&p, &forge).into_iter().map(|w| (w.code, w.subject)).collect();
        assert_eq!(
            codes,
            vec![
                ("unreadable", String::new()),
                ("forge_more_approvals", "dev".into()),
                ("not_member", "pm".into()),
                ("method_not_allowed", "merge".into()),
                ("not_protected_on_forge", "feat/*/base".into()),
            ]
        );
        assert!(compare(&Policy::default(), &BranchRules::default()).is_empty());
    }

    #[test]
    fn a_policy_is_saved_and_loaded() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::INTEGRATION_POLICY_DDL).unwrap();
        assert_eq!(load(&conn, "p"), Policy::default());
        save(&conn, "p", &tms()).unwrap();
        assert_eq!(load(&conn, "p"), tms());
        assert_eq!(extra_protected(&conn, "p"), vec!["feat/*/base".to_string()]);
    }
}
