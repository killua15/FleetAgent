//! GitHub issues as tasks, through the `gh` CLI.
//!
//! No credential of its own: `gh` is already installed and already logged in —
//! it's what the PR inbox runs on — so this source costs the user nothing to
//! set up. The trade is that every project speaks as whichever account `gh` is
//! logged into; a repo belonging to a second account needs the per-project
//! `GH_TOKEN` that `git_identity` already stores and that `gh_output` doesn't
//! pass yet.

use super::{Task, TaskSourceLink};
use crate::forges::github::{available_and_authed as gh_available_and_authed, gh_output};
use std::path::Path;

/// How many issues to ask for. A board with more than this open *and assigned
/// to one person* is not a list anyone picks from — and the panel is a picker,
/// not an inbox.
const LIMIT: &str = "50";

pub fn check_available() -> Result<(), String> {
    gh_available_and_authed()
}

/// Everything assigned to you across every repo you can see.
///
/// The board is chosen by *account* now, not by project — so at that point
/// there is no repo to ask about. `gh search issues` is the only call that
/// answers without one, and it's the same login either way.
pub fn fetch_everywhere(source_id: &str) -> Result<Vec<Task>, String> {
    let output = gh_output(
        None,
        &["search", "issues", "--assignee=@me", "--state=open", "--limit", LIMIT, "--json", "number,title,body,url,state,repository"],
    )?;
    if !output.status.success() {
        return Err(format!("gh search issues failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    parse_issues(&String::from_utf8_lossy(&output.stdout), source_id, "")
}

pub fn fetch(link: &TaskSourceLink, project_path: &Path) -> Result<Vec<Task>, String> {
    // The link's scope wins when it's set (a repo whose issues live somewhere
    // other than the code, which is common for monorepo satellites); otherwise
    // the project's own remote, which is right almost always and needs no
    // configuration at all.
    let repo = match link.scope_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(scope) => scope.to_string(),
        None => crate::forges::detect_repo(project_path)?.path(),
    };

    let output = gh_output(
        Some(project_path),
        &["issue", "list", "--repo", &repo, "--assignee", "@me", "--state", "open", "--limit", LIMIT, "--json", "number,title,body,url,state"],
    )?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        // A 404 here is almost never a missing repo — it's `gh` logged in as an
        // account that can't see it, and GitHub hides what you may not read
        // rather than admitting it exists. Saying so beats "not found".
        if stderr.contains("Could not resolve") || stderr.contains("404") {
            return Err(format!("{repo} isn't visible to the account `gh` is logged in as — check `gh auth status`"));
        }
        return Err(format!("gh issue list failed: {stderr}"));
    }

    let raw = String::from_utf8_lossy(&output.stdout);
    parse_issues(&raw, &link.source_id, &repo)
}

/// Opens an issue in `repo`, assigned to whoever `gh` is logged in as, and
/// returns its number and url.
pub fn create_issue(repo: &str, title: &str, body: &str) -> Result<(String, String), String> {
    gh_available_and_authed()?;
    let output = gh_output(None, &["issue", "create", "--repo", repo, "--title", title, "--body", body, "--assignee", "@me"])?;
    if !output.status.success() {
        return Err(format!("gh issue create failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let url = String::from_utf8_lossy(&output.stdout).lines().rev().find(|l| l.starts_with("http")).unwrap_or("").trim().to_string();
    let number = url.rsplit('/').next().filter(|n| n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty()).ok_or("gh created the issue but didn't print its url")?.to_string();
    Ok((number, url))
}

/// Split out from `fetch` so the shape `gh` returns can be tested without a
/// network, a repo or a login.
pub(crate) fn parse_issues(raw: &str, source_id: &str, repo: &str) -> Result<Vec<Task>, String> {
    let parsed: Vec<serde_json::Value> = serde_json::from_str(raw.trim()).map_err(|e| format!("could not read what gh returned: {e}"))?;
    Ok(parsed
        .into_iter()
        .filter_map(|issue| {
            let number = issue.get("number")?.as_i64()?;
            Some(Task {
                external_id: number.to_string(),
                key: number.to_string(),
                title: issue.get("title").and_then(|t| t.as_str()).unwrap_or("untitled").to_string(),
                description: issue.get("body").and_then(|b| b.as_str()).unwrap_or("").to_string(),
                url: issue.get("url").and_then(|u| u.as_str()).unwrap_or("").to_string(),
                status: issue.get("state").and_then(|s| s.as_str()).map(|s| s.to_lowercase()),
                status_kind: Some("open".to_string()),
                // GitHub has no branch convention of its own — the one in the
                // issue sidebar is generated by GitHub's own UI, not stored on
                // the issue — so the template decides.
                branch_hint: None,
                source_id: source_id.to_string(),
                source_kind: "github".to_string(),
                // From the search result when it's there (a board of every
                // repo), else the repo we asked about.
                container: issue
                    .get("repository")
                    .and_then(|r| r.get("nameWithOwner"))
                    .and_then(|n| n.as_str())
                    .map(str::to_string)
                    .or_else(|| Some(repo.to_string()).filter(|r| !r.is_empty())),
                suggested_branch: String::new(),
                parent: None,
                depends_on: Vec::new(),
                order: None,
                tags: Vec::new(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issues_become_tasks() {
        let raw = r#"[
          {"number": 128, "title": "Fix the login redirect", "body": "It loops.", "url": "https://github.com/o/r/issues/128", "state": "OPEN"}
        ]"#;
        let tasks = parse_issues(raw, "src1", "o/r").unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].key, "128");
        assert_eq!(tasks[0].description, "It loops.");
        assert_eq!(tasks[0].status.as_deref(), Some("open"));
    }

    /// An issue opened with no description is completely ordinary, and a
    /// `null` body must not drop the row or panic.
    #[test]
    fn an_issue_without_a_body_still_becomes_a_task() {
        let raw = r#"[{"number": 7, "title": "Bump deps", "body": null, "url": "https://github.com/o/r/issues/7", "state": "OPEN"}]"#;
        let tasks = parse_issues(raw, "src1", "o/r").unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].description, "");
    }

    /// `gh search issues` carries the repo on each row — which is the only
    /// thing that tells two identically-named issues apart when the board spans
    /// every repo you can see.
    #[test]
    fn a_search_result_keeps_the_repo_it_came_from() {
        let raw = r#"[{"number": 4, "title": "Flaky test", "body": "", "url": "u", "state": "open", "repository": {"nameWithOwner": "wfo/api"}}]"#;
        let tasks = parse_issues(raw, "src1", "").unwrap();
        assert_eq!(tasks[0].container.as_deref(), Some("wfo/api"));
    }

    /// No issues assigned to you is the normal state most days, and it must
    /// read as an empty list rather than an error.
    #[test]
    fn no_issues_is_not_an_error() {
        assert!(parse_issues("[]", "src1", "o/r").unwrap().is_empty());
    }
}
