//! What a merge would need, read from the forge (spec 2), and the few writes
//! the agents' flow allows: pointing a merge request at another branch (spec
//! 8) and merging one (spec 9) — the latter only ever through
//! `agents::merging::attempt`. Nothing here approves or changes settings.
//!
//! Each forge answer is parsed by a pure function, so the shapes are tested
//! without a network; the `fetch_*` functions only run `glab api` / `gh`.

use super::{Forge, RepoRef};
use serde::Serialize;
use serde_json::Value;

/// One merge request as a merge would see it. `None` means "couldn't tell",
/// which the checker never takes as a pass.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeFacts {
    pub number: i64,
    pub url: String,
    /// `opened`, `merged` or `closed`.
    pub state: String,
    pub target: String,
    pub draft: bool,
    pub labels: Vec<String>,
    /// Usernames whose approval stands.
    pub approved_by: Vec<String>,
    /// What the forge itself still asks (GitLab's `approvals_left`).
    pub approvals_left: Option<i64>,
    /// `success`, `running`, `failed`, or `None` when no pipeline ran.
    pub pipeline: Option<String>,
    pub conflicts: Option<bool>,
    pub unresolved_threads: Option<usize>,
    /// Threads Hangar follows that wait for the agent's answer (spec 7);
    /// `None` outside a card.
    #[serde(default)]
    pub pending_threads: Option<usize>,
    /// The source branch and its head commit, as read: a merge (spec 9)
    /// carries the head so nothing pushed after the check gets merged.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub head_sha: Option<String>,
}

/// What the forge enforces on its own, for comparing with the policy.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchRules {
    pub protected: Option<Vec<String>>,
    /// `(branch or "*", approvals required)`.
    pub required_approvals: Vec<(String, i64)>,
    /// Branches (or `"*"`) where a green pipeline is required.
    pub pipeline_required: Vec<String>,
    /// Whether every thread must be resolved before merging.
    pub threads_required: bool,
    /// The merge methods the repo allows: `merge`, `squash`, `ff`.
    pub methods: Option<Vec<String>>,
    pub members: Option<Vec<String>>,
    /// What couldn't be read, in words.
    pub notes: Vec<String>,
}

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

// ---------------------------------------------------------------- GitLab

pub(crate) fn gitlab_pipeline(status: Option<&str>) -> Option<String> {
    Some(
        match status? {
            "success" => "success",
            "failed" | "canceled" => "failed",
            "skipped" | "manual" => "skipped",
            _ => "running",
        }
        .to_string(),
    )
}

pub(crate) fn parse_gitlab_facts(mr: &Value, approvals: Option<&Value>, discussions: Option<&Value>) -> MergeFacts {
    MergeFacts {
        number: mr.get("iid").and_then(Value::as_i64).unwrap_or_default(),
        url: s(mr, "web_url"),
        state: match s(mr, "state").as_str() {
            "merged" => "merged".into(),
            "closed" => "closed".into(),
            _ => "opened".into(),
        },
        target: s(mr, "target_branch"),
        draft: mr.get("draft").or_else(|| mr.get("work_in_progress")).and_then(Value::as_bool).unwrap_or(false),
        labels: mr.get("labels").and_then(Value::as_array).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
        approved_by: approvals
            .and_then(|a| a.get("approved_by"))
            .and_then(Value::as_array)
            .map(|l| l.iter().filter_map(|x| x.pointer("/user/username").and_then(Value::as_str).map(str::to_string)).collect())
            .unwrap_or_default(),
        approvals_left: approvals.and_then(|a| a.get("approvals_left")).and_then(Value::as_i64),
        pipeline: gitlab_pipeline(mr.pointer("/head_pipeline/status").or_else(|| mr.pointer("/pipeline/status")).and_then(Value::as_str)),
        conflicts: mr.get("has_conflicts").and_then(Value::as_bool),
        pending_threads: None,
        source: s(mr, "source_branch"),
        head_sha: mr.get("sha").and_then(Value::as_str).map(str::to_string),
        unresolved_threads: discussions.and_then(Value::as_array).map(|list| {
            list.iter()
                .filter(|d| d.get("notes").and_then(Value::as_array).is_some_and(|notes| notes.iter().any(|n| n.get("resolvable").and_then(Value::as_bool) == Some(true) && n.get("resolved").and_then(Value::as_bool) != Some(true))))
                .count()
        }),
    }
}

pub(crate) fn parse_gitlab_rules(project: &Value, protected: Option<&Value>, approval_rules: Option<&Value>, members: Option<&Value>) -> BranchRules {
    let mut notes = Vec::new();
    let squash = s(project, "squash_option");
    let mut methods = vec![if s(project, "merge_method") == "ff" { "ff".to_string() } else { "merge".to_string() }];
    if squash != "never" {
        methods.push("squash".into());
    }
    let required_approvals = match approval_rules.and_then(Value::as_array) {
        Some(rules) => rules
            .iter()
            .flat_map(|r| {
                let n = r.get("approvals_required").and_then(Value::as_i64).unwrap_or(0);
                let branches: Vec<String> = r.get("protected_branches").and_then(Value::as_array).map(|b| b.iter().map(|x| s(x, "name")).collect()).unwrap_or_default();
                let branches = if branches.is_empty() { vec!["*".to_string()] } else { branches };
                branches.into_iter().map(move |b| (b, n))
            })
            .filter(|(_, n)| *n > 0)
            .collect(),
        None => {
            notes.push("the project's approval rules can't be read (they may not exist on this GitLab plan): only each merge request's own approvals count".into());
            Vec::new()
        }
    };
    BranchRules {
        protected: protected.and_then(Value::as_array).map(|l| l.iter().map(|b| s(b, "name")).collect()),
        required_approvals,
        pipeline_required: if project.get("only_allow_merge_if_pipeline_succeeds").and_then(Value::as_bool) == Some(true) { vec!["*".into()] } else { Vec::new() },
        threads_required: project.get("only_allow_merge_if_all_discussions_are_resolved").and_then(Value::as_bool) == Some(true),
        methods: Some(methods),
        members: members.and_then(Value::as_array).map(|l| l.iter().map(|m| s(m, "username")).collect()),
        notes,
    }
}

fn glab_json(repo: &RepoRef, endpoint: &str) -> Result<Value, String> {
    let output = super::gitlab::glab_output_for(&repo.host, &["api", endpoint])?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("glab api {endpoint}: {e}"))
}

fn gitlab_project(repo: &RepoRef) -> String {
    format!("projects/{}", repo.path().replace('/', "%2F"))
}

// ---------------------------------------------------------------- GitHub

pub(crate) fn github_pipeline(rollup: &Value) -> Option<String> {
    let items = rollup.as_array().filter(|a| !a.is_empty())?;
    let mut running = false;
    for item in items {
        let verdict = item.get("conclusion").and_then(Value::as_str).filter(|c| !c.is_empty()).or_else(|| item.get("state").and_then(Value::as_str)).unwrap_or("");
        let done = item.get("status").and_then(Value::as_str).map(|st| st == "COMPLETED").unwrap_or(!matches!(verdict, "PENDING" | "EXPECTED" | ""));
        match verdict {
            "FAILURE" | "ERROR" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => return Some("failed".into()),
            _ if !done => running = true,
            _ => {}
        }
    }
    Some(if running { "running" } else { "success" }.into())
}

pub(crate) fn parse_github_facts(pr: &Value, threads: Option<&Value>) -> MergeFacts {
    // The latest review of each person is what stands.
    let mut latest: Vec<(String, String)> = Vec::new();
    for r in pr.get("reviews").and_then(Value::as_array).cloned().unwrap_or_default() {
        let who = r.pointer("/author/login").and_then(Value::as_str).unwrap_or_default().to_string();
        let state = s(&r, "state");
        if who.is_empty() || state == "COMMENTED" || state == "PENDING" {
            continue;
        }
        latest.retain(|(w, _)| w != &who);
        latest.push((who, state));
    }
    MergeFacts {
        number: pr.get("number").and_then(Value::as_i64).unwrap_or_default(),
        url: s(pr, "url"),
        state: match s(pr, "state").as_str() {
            "MERGED" => "merged".into(),
            "CLOSED" => "closed".into(),
            _ => "opened".into(),
        },
        target: s(pr, "baseRefName"),
        draft: pr.get("isDraft").and_then(Value::as_bool).unwrap_or(false),
        labels: pr.get("labels").and_then(Value::as_array).map(|l| l.iter().map(|x| s(x, "name")).collect()).unwrap_or_default(),
        approved_by: latest.into_iter().filter(|(_, st)| st == "APPROVED").map(|(w, _)| w).collect(),
        approvals_left: None,
        pipeline: github_pipeline(pr.get("statusCheckRollup").unwrap_or(&Value::Null)),
        conflicts: match s(pr, "mergeable").as_str() {
            "CONFLICTING" => Some(true),
            "MERGEABLE" => Some(false),
            _ => None,
        },
        pending_threads: None,
        source: s(pr, "headRefName"),
        head_sha: pr.get("headRefOid").and_then(Value::as_str).map(str::to_string),
        unresolved_threads: threads
            .and_then(|t| t.pointer("/data/repository/pullRequest/reviewThreads/nodes"))
            .and_then(Value::as_array)
            .map(|nodes| nodes.iter().filter(|n| n.get("isResolved").and_then(Value::as_bool) == Some(false)).count()),
    }
}

/// One branch's protection: `Ok(None)` when it isn't protected.
pub(crate) fn parse_github_protection(protection: &Value) -> (Option<i64>, bool) {
    let reviews = protection.pointer("/required_pull_request_reviews/required_approving_review_count").and_then(Value::as_i64);
    let checks = protection.get("required_status_checks").is_some_and(|c| !c.is_null());
    (reviews, checks)
}

pub(crate) fn github_methods(repo_json: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for (key, name) in [("allow_merge_commit", "merge"), ("allow_squash_merge", "squash"), ("allow_rebase_merge", "ff")] {
        if repo_json.get(key).and_then(Value::as_bool).unwrap_or(false) {
            out.push(name.to_string());
        }
    }
    out
}

fn gh_json(args: &[&str]) -> Result<Value, String> {
    let output = super::github::gh_output(None, args)?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("gh: {e}"))
}

// ---------------------------------------------------------------- writing

/// Points merge request `number` at `branch` (spec 8: the part below it was
/// merged). The only thing it changes is the target: nothing is approved,
/// merged or closed.
pub fn retarget(repo: &RepoRef, number: i64, branch: &str) -> Result<(), String> {
    let output = match repo.forge {
        Forge::Gitlab => super::gitlab::glab_output_for(&repo.host, &["api", "--method", "PUT", &format!("{}/merge_requests/{number}", gitlab_project(repo)), "-f", &format!("target_branch={branch}")])?,
        Forge::Github => super::github::gh_output(None, &["api", "--hostname", &repo.host, "--method", "PATCH", &format!("repos/{}/pulls/{number}", repo.path()), "-f", &format!("base={branch}")])?,
    };
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(())
}

/// Merges merge request `number` with the head the check read (spec 9): the
/// forge refuses if anything was pushed since. Called only by
/// `agents::merging::attempt`, after the policy was checked on fresh facts.
pub fn merge_now(repo: &RepoRef, number: i64, head_sha: &str, method: &str, delete_branch: bool, source: &str) -> Result<(), String> {
    let output = match repo.forge {
        Forge::Gitlab => {
            let squash = if method == "squash" { "squash=true" } else { "squash=false" };
            let remove = if delete_branch { "should_remove_source_branch=true" } else { "should_remove_source_branch=false" };
            super::gitlab::glab_output_for(&repo.host, &["api", "--method", "PUT", &format!("{}/merge_requests/{number}/merge", gitlab_project(repo)), "-f", &format!("sha={head_sha}"), "-f", squash, "-f", remove])?
        }
        Forge::Github => {
            let method = match method {
                "squash" => "squash",
                "ff" => "rebase",
                _ => "merge",
            };
            super::github::gh_output(None, &["api", "--hostname", &repo.host, "--method", "PUT", &format!("repos/{}/pulls/{number}/merge", repo.path()), "-f", &format!("sha={head_sha}"), "-f", &format!("merge_method={method}")])?
        }
    };
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    // GitLab removes the source branch itself; GitHub needs a second call.
    if delete_branch && repo.forge == Forge::Github && !source.is_empty() {
        let _ = super::github::gh_output(None, &["api", "--hostname", &repo.host, "--method", "DELETE", &format!("repos/{}/git/refs/heads/{source}", repo.path())]);
    }
    Ok(())
}

/// A comment on the merge request's conversation (spec 9: who merged it and
/// why).
pub fn comment(repo: &RepoRef, number: i64, body: &str) -> Result<(), String> {
    let output = match repo.forge {
        Forge::Gitlab => super::gitlab::glab_output_for(&repo.host, &["api", "--method", "POST", &format!("{}/merge_requests/{number}/notes", gitlab_project(repo)), "-f", &format!("body={body}")])?,
        Forge::Github => super::github::gh_output(None, &["api", "--hostname", &repo.host, &format!("repos/{}/issues/{number}/comments", repo.path()), "-f", &format!("body={body}")])?,
    };
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(())
}

// ---------------------------------------------------------------- reading

/// The open merge request whose source is `branch`, if any.
pub fn find_open(repo: &RepoRef, branch: &str) -> Result<Option<i64>, String> {
    match repo.forge {
        Forge::Gitlab => {
            let list = glab_json(repo, &format!("{}/merge_requests?state=opened&source_branch={}", gitlab_project(repo), urlencode(branch)))?;
            Ok(list.as_array().and_then(|l| l.first()).and_then(|m| m.get("iid")).and_then(Value::as_i64))
        }
        Forge::Github => {
            let list = gh_json(&["pr", "list", "--repo", &repo.path(), "--head", branch, "--state", "open", "--json", "number"])?;
            Ok(list.as_array().and_then(|l| l.first()).and_then(|m| m.get("number")).and_then(Value::as_i64))
        }
    }
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn merge_facts(repo: &RepoRef, number: i64) -> Result<MergeFacts, String> {
    match repo.forge {
        Forge::Gitlab => {
            let base = format!("{}/merge_requests/{number}", gitlab_project(repo));
            let mr = glab_json(repo, &base)?;
            let approvals = glab_json(repo, &format!("{base}/approvals")).ok();
            let discussions = glab_json(repo, &format!("{base}/discussions?per_page=100")).ok();
            Ok(parse_gitlab_facts(&mr, approvals.as_ref(), discussions.as_ref()))
        }
        Forge::Github => {
            let pr = gh_json(&["pr", "view", &number.to_string(), "--repo", &repo.path(), "--json", "number,url,state,baseRefName,headRefName,headRefOid,isDraft,labels,reviews,statusCheckRollup,mergeable"],
            )?;
            let (owner, name) = repo.path().split_once('/').map(|(o, n)| (o.to_string(), n.to_string())).unwrap_or_default();
            let query = format!("query{{repository(owner:\"{owner}\",name:\"{name}\"){{pullRequest(number:{number}){{reviewThreads(first:100){{nodes{{isResolved}}}}}}}}}}");
            let threads = gh_json(&["api", "--hostname", &repo.host, "graphql", "-f", &format!("query={query}")]).ok();
            Ok(parse_github_facts(&pr, threads.as_ref()))
        }
    }
}

/// The forge's own rules for these branches (names; patterns are skipped
/// on GitHub, which protects branch by branch).
pub fn branch_rules(repo: &RepoRef, branches: &[String]) -> BranchRules {
    match repo.forge {
        Forge::Gitlab => {
            let project_path = gitlab_project(repo);
            let project = match glab_json(repo, &project_path) {
                Ok(p) => p,
                Err(e) => return BranchRules { notes: vec![format!("the project can't be read: {e}")], ..Default::default() },
            };
            let protected = glab_json(repo, &format!("{project_path}/protected_branches?per_page=100")).ok();
            let rules = glab_json(repo, &format!("{project_path}/approval_rules")).ok();
            let members = glab_json(repo, &format!("{project_path}/members/all?per_page=100")).ok();
            let mut out = parse_gitlab_rules(&project, protected.as_ref(), rules.as_ref(), members.as_ref());
            if members.is_none() {
                out.notes.push("the project's members can't be read".into());
            }
            out
        }
        Forge::Github => {
            let mut out = BranchRules { protected: super::github::protected_branches(repo), ..Default::default() };
            match gh_json(&["api", "--hostname", &repo.host, &format!("repos/{}", repo.path())]) {
                Ok(r) => out.methods = Some(github_methods(&r)),
                Err(e) => out.notes.push(format!("the repository's merge settings can't be read: {e}")),
            }
            for branch in branches.iter().filter(|b| !b.contains('*')) {
                match gh_json(&["api", "--hostname", &repo.host, &format!("repos/{}/branches/{}/protection", repo.path(), branch)]) {
                    Ok(p) => {
                        let (reviews, checks) = parse_github_protection(&p);
                        if let Some(n) = reviews.filter(|n| *n > 0) {
                            out.required_approvals.push((branch.clone(), n));
                        }
                        if checks {
                            out.pipeline_required.push(branch.clone());
                        }
                    }
                    Err(e) if e.contains("Branch not protected") || e.contains("404") => {}
                    Err(e) => out.notes.push(format!("the protection of {branch} can't be read: {e}")),
                }
            }
            match gh_json(&["api", "--hostname", &repo.host, &format!("repos/{}/collaborators?per_page=100", repo.path())]) {
                Ok(list) => out.members = list.as_array().map(|l| l.iter().map(|m| s(m, "login")).collect()),
                Err(e) => out.notes.push(format!("the collaborators can't be read: {e}")),
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A real, read-only read: `HANGAR_TEST_REPO_URL` (a clone URL) and
    /// `HANGAR_TEST_MR` (its number). Run with `--ignored`.
    #[test]
    #[ignore]
    fn reads_a_real_merge_request() {
        let url = std::env::var("HANGAR_TEST_REPO_URL").expect("HANGAR_TEST_REPO_URL");
        let number: i64 = std::env::var("HANGAR_TEST_MR").expect("HANGAR_TEST_MR").parse().unwrap();
        let repo = crate::forges::parse_repo_from_url(&url).expect("a GitHub or GitLab URL");
        let facts = merge_facts(&repo, number).expect("merge facts");
        eprintln!("{facts:#?}");
        let rules = branch_rules(&repo, std::slice::from_ref(&facts.target));
        eprintln!("{rules:#?}");
        assert_eq!(facts.number, number);
        assert!(!facts.target.is_empty());
        let verdict = crate::agents::policy::check(&crate::agents::policy::Policy::default(), &facts, Some(&rules));
        eprintln!("{}", crate::agents::policy::describe(&verdict));
        assert!(!verdict.ready, "the default policy merges nothing");
    }

    #[test]
    fn gitlab_merge_requests_are_read() {
        let mr = json!({"iid": 7, "web_url": "u", "state": "opened", "target_branch": "dev", "draft": false, "labels": ["QA ok"], "has_conflicts": false, "head_pipeline": {"status": "running"}});
        let approvals = json!({"approved": true, "approvals_left": 1, "approved_by": [{"user": {"username": "ana"}}]});
        let discussions = json!([
            {"notes": [{"resolvable": true, "resolved": false}, {"resolvable": true, "resolved": false}]},
            {"notes": [{"resolvable": true, "resolved": true}]},
            {"notes": [{"resolvable": false, "system": true}]}
        ]);
        let f = parse_gitlab_facts(&mr, Some(&approvals), Some(&discussions));
        assert_eq!(f.number, 7);
        assert_eq!(f.target, "dev");
        assert_eq!(f.labels, vec!["QA ok".to_string()]);
        assert_eq!(f.approved_by, vec!["ana".to_string()]);
        assert_eq!(f.approvals_left, Some(1));
        assert_eq!(f.pipeline.as_deref(), Some("running"));
        assert_eq!(f.conflicts, Some(false));
        assert_eq!(f.unresolved_threads, Some(1));
        let bare = parse_gitlab_facts(&json!({"iid": 1, "state": "merged"}), None, None);
        assert_eq!((bare.state.as_str(), bare.pipeline, bare.unresolved_threads, bare.conflicts), ("merged", None, None, None));
    }

    /// A merge carries the head it was checked against (spec 9), so both
    /// forges must give it back, and the source branch with it.
    #[test]
    fn the_head_and_source_are_read_for_a_safe_merge() {
        let gl = parse_gitlab_facts(&json!({"iid": 3, "state": "opened", "source_branch": "feat/CU-1/a", "sha": "abc123"}), None, None);
        assert_eq!((gl.source.as_str(), gl.head_sha.as_deref()), ("feat/CU-1/a", Some("abc123")));
        let gh = parse_github_facts(&json!({"number": 4, "state": "OPEN", "headRefName": "feat/x", "headRefOid": "def456"}), None);
        assert_eq!((gh.source.as_str(), gh.head_sha.as_deref()), ("feat/x", Some("def456")));
        let unknown = parse_gitlab_facts(&json!({"iid": 5, "state": "opened"}), None, None);
        assert_eq!(unknown.head_sha, None, "no head, nothing to pin a merge to");
    }

    #[test]
    fn gitlab_project_rules_are_read() {
        let project = json!({"merge_method": "ff", "squash_option": "never", "only_allow_merge_if_pipeline_succeeds": true, "only_allow_merge_if_all_discussions_are_resolved": true});
        let rules = json!([{"approvals_required": 2, "protected_branches": [{"name": "dev"}]}, {"approvals_required": 1, "protected_branches": []}, {"approvals_required": 0}]);
        let r = parse_gitlab_rules(&project, Some(&json!([{"name": "prod"}])), Some(&rules), Some(&json!([{"username": "ana"}])));
        assert_eq!(r.methods, Some(vec!["ff".to_string()]));
        assert_eq!(r.required_approvals, vec![("dev".to_string(), 2), ("*".to_string(), 1)]);
        assert_eq!(r.pipeline_required, vec!["*".to_string()]);
        assert!(r.threads_required);
        assert_eq!(r.protected, Some(vec!["prod".to_string()]));
        assert_eq!(r.members, Some(vec!["ana".to_string()]));
        let free = parse_gitlab_rules(&json!({"merge_method": "merge", "squash_option": "default_off"}), None, None, None);
        assert_eq!(free.methods, Some(vec!["merge".to_string(), "squash".to_string()]));
        assert_eq!(free.notes.len(), 1, "approval rules that can't be read are said, not assumed");
    }

    #[test]
    fn github_pull_requests_are_read() {
        let pr = json!({
            "number": 54, "url": "u", "state": "OPEN", "baseRefName": "main", "isDraft": true, "labels": [{"name": "QA ok"}], "mergeable": "CONFLICTING",
            "reviews": [
                {"author": {"login": "ana"}, "state": "APPROVED"},
                {"author": {"login": "bob"}, "state": "APPROVED"},
                {"author": {"login": "bob"}, "state": "CHANGES_REQUESTED"},
                {"author": {"login": "cid"}, "state": "COMMENTED"}
            ],
            "statusCheckRollup": [{"status": "COMPLETED", "conclusion": "SUCCESS"}, {"status": "IN_PROGRESS", "conclusion": ""}]
        });
        let threads = json!({"data": {"repository": {"pullRequest": {"reviewThreads": {"nodes": [{"isResolved": false}, {"isResolved": true}]}}}}});
        let f = parse_github_facts(&pr, Some(&threads));
        assert_eq!(f.approved_by, vec!["ana".to_string()], "bob's last word was a change request");
        assert!(f.draft);
        assert_eq!(f.conflicts, Some(true));
        assert_eq!(f.pipeline.as_deref(), Some("running"));
        assert_eq!(f.unresolved_threads, Some(1));
        assert_eq!(github_pipeline(&json!([{"status": "COMPLETED", "conclusion": "FAILURE"}, {"status": "IN_PROGRESS"}])).as_deref(), Some("failed"));
        assert_eq!(github_pipeline(&json!([{"state": "SUCCESS"}])).as_deref(), Some("success"));
        assert_eq!(github_pipeline(&json!([])), None);
        assert_eq!(parse_github_protection(&json!({"required_pull_request_reviews": {"required_approving_review_count": 2}, "required_status_checks": {"contexts": []}})), (Some(2), true));
        assert_eq!(github_methods(&json!({"allow_merge_commit": true, "allow_squash_merge": false, "allow_rebase_merge": true})), vec!["merge".to_string(), "ff".to_string()]);
    }
}
