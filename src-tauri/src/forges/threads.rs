//! A merge request's threads (spec 7): read them, reply in one, resolve one.
//!
//! Reading is pure parsing over what `glab api` / `gh` return, tested without
//! a network. Writing is only ever a reply in a thread of a card's own merge
//! request and, when the project's policy says so, resolving it — nothing
//! approves, merges, closes or edits anyone's note.
//!
//! [`ThreadForge`] is what the heartbeat talks to, so it can run against a
//! simulated forge in tests.

use super::{Forge, RepoRef};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: String,
    pub author: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    /// `diff` (on a line), `general` (on the merge request) or `review` (the
    /// body of a review).
    pub kind: &'static str,
    pub path: Option<String>,
    pub line: Option<i64>,
    pub resolvable: bool,
    pub resolved: bool,
    /// Oldest first.
    pub notes: Vec<Note>,
}

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn id_of(v: &Value) -> String {
    match v.get("id") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// GitLab's `merge_requests/:iid/discussions`. System notes are left out.
pub(crate) fn parse_gitlab(discussions: &Value) -> Vec<Thread> {
    let mut out = Vec::new();
    for d in discussions.as_array().into_iter().flatten() {
        let raw: Vec<&Value> = d.get("notes").and_then(Value::as_array).map(|n| n.iter().filter(|n| n.get("system").and_then(Value::as_bool) != Some(true)).collect()).unwrap_or_default();
        if raw.is_empty() {
            continue;
        }
        let resolvable_notes: Vec<&&Value> = raw.iter().filter(|n| n.get("resolvable").and_then(Value::as_bool) == Some(true)).collect();
        let first = raw[0];
        let path = first.pointer("/position/new_path").or_else(|| first.pointer("/position/old_path")).and_then(Value::as_str).map(str::to_string);
        out.push(Thread {
            id: id_of(d),
            kind: if path.is_some() { "diff" } else { "general" },
            line: first.pointer("/position/new_line").and_then(Value::as_i64).or_else(|| first.pointer("/position/old_line").and_then(Value::as_i64)),
            path,
            resolvable: !resolvable_notes.is_empty(),
            resolved: !resolvable_notes.is_empty() && resolvable_notes.iter().all(|n| n.get("resolved").and_then(Value::as_bool) == Some(true)),
            notes: raw.iter().map(|n| Note { id: id_of(n), author: n.pointer("/author/username").and_then(Value::as_str).unwrap_or("unknown").to_string(), body: s(n, "body"), created_at: s(n, "created_at") }).collect(),
        });
    }
    out
}

fn gh_note(n: &Value, at: &str) -> Note {
    Note { id: id_of(n), author: n.pointer("/author/login").and_then(Value::as_str).unwrap_or("unknown").to_string(), body: s(n, "body"), created_at: s(n, at) }
}

/// GitHub's pull request by GraphQL ([`GITHUB_QUERY`]): review threads, the
/// general comments and the bodies of reviews, each its own thread.
pub(crate) fn parse_github(data: &Value) -> Vec<Thread> {
    let Some(pr) = data.pointer("/data/repository/pullRequest") else { return Vec::new() };
    let mut out = Vec::new();
    for t in pr.pointer("/reviewThreads/nodes").and_then(Value::as_array).into_iter().flatten() {
        let notes: Vec<Note> = t.pointer("/comments/nodes").and_then(Value::as_array).into_iter().flatten().map(|n| gh_note(n, "createdAt")).collect();
        let Some(first) = t.pointer("/comments/nodes/0") else { continue };
        out.push(Thread {
            id: id_of(t),
            kind: "diff",
            path: first.get("path").and_then(Value::as_str).map(str::to_string),
            line: first.get("line").and_then(Value::as_i64).or_else(|| first.get("originalLine").and_then(Value::as_i64)),
            resolvable: true,
            resolved: t.get("isResolved").and_then(Value::as_bool).unwrap_or(false),
            notes,
        });
    }
    for c in pr.pointer("/comments/nodes").and_then(Value::as_array).into_iter().flatten() {
        out.push(Thread { id: id_of(c), kind: "general", path: None, line: None, resolvable: false, resolved: false, notes: vec![gh_note(c, "createdAt")] });
    }
    for r in pr.pointer("/reviews/nodes").and_then(Value::as_array).into_iter().flatten() {
        if s(r, "body").trim().is_empty() {
            continue;
        }
        out.push(Thread { id: id_of(r), kind: "review", path: None, line: None, resolvable: false, resolved: false, notes: vec![gh_note(r, "submittedAt")] });
    }
    out
}

pub(crate) const GITHUB_QUERY: &str = "query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){pullRequest(number:$number){\
reviewThreads(first:100){nodes{id isResolved comments(first:50){nodes{id body createdAt path line originalLine author{login}}}}}\
comments(last:100){nodes{id body createdAt author{login}}}\
reviews(last:50){nodes{id body state submittedAt author{login}}}}}}";

/// What the heartbeat and `mr_reply` need from a forge.
pub trait ThreadForge {
    fn threads(&self, number: i64) -> Result<Vec<Thread>, String>;
    /// Replies in a thread; returns the new note's id.
    fn reply(&self, number: i64, thread: &Thread, body: &str) -> Result<String, String>;
    fn resolve(&self, number: i64, thread: &Thread) -> Result<(), String>;
    /// The web address of a commit, for the reply's link.
    fn commit_url(&self, sha: &str) -> String;
}

/// The real forge, through `glab` / `gh` and the account Hangar is logged in
/// with.
pub struct Live(pub RepoRef);

fn gitlab_project(repo: &RepoRef) -> String {
    format!("projects/{}", repo.path().replace('/', "%2F"))
}

fn run(output: Result<std::process::Output, String>) -> Result<Value, String> {
    let output = output?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    if output.stdout.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())
}

impl Live {
    fn glab(&self, args: &[&str]) -> Result<Value, String> {
        run(super::gitlab::glab_output_for(&self.0.host, args))
    }
    fn gh(&self, args: &[&str]) -> Result<Value, String> {
        run(super::github::gh_output(None, args))
    }
    fn owner_name(&self) -> (String, String) {
        self.0.path().split_once('/').map(|(o, n)| (o.to_string(), n.to_string())).unwrap_or_default()
    }
}

impl ThreadForge for Live {
    fn threads(&self, number: i64) -> Result<Vec<Thread>, String> {
        match self.0.forge {
            Forge::Gitlab => Ok(parse_gitlab(&self.glab(&["api", &format!("{}/merge_requests/{number}/discussions?per_page=100", gitlab_project(&self.0))])?)),
            Forge::Github => {
                let (owner, name) = self.owner_name();
                let data = self.gh(&["api", "--hostname", &self.0.host, "graphql", "-f", &format!("query={GITHUB_QUERY}"), "-F", &format!("owner={owner}"), "-F", &format!("name={name}"), "-F", &format!("number={number}")])?;
                Ok(parse_github(&data))
            }
        }
    }

    fn reply(&self, number: i64, thread: &Thread, body: &str) -> Result<String, String> {
        match self.0.forge {
            Forge::Gitlab => {
                let note = self.glab(&["api", "--method", "POST", &format!("{}/merge_requests/{number}/discussions/{}/notes", gitlab_project(&self.0), thread.id), "-f", &format!("body={body}")])?;
                Ok(id_of(&note))
            }
            Forge::Github if thread.kind == "diff" => {
                let q = "mutation($thread:ID!,$body:String!){addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId:$thread,body:$body}){comment{id}}}";
                let out = self.gh(&["api", "--hostname", &self.0.host, "graphql", "-f", &format!("query={q}"), "-f", &format!("thread={}", thread.id), "-f", &format!("body={body}")])?;
                Ok(out.pointer("/data/addPullRequestReviewThreadReply/comment/id").and_then(Value::as_str).unwrap_or_default().to_string())
            }
            Forge::Github => {
                // A general comment or a review has no thread to answer in: a new
                // comment that quotes it.
                let quoted = thread.notes.last().map(|n| format!("> {}\n\n", n.body.lines().next().unwrap_or_default())).unwrap_or_default();
                let out = self.gh(&["api", "--hostname", &self.0.host, &format!("repos/{}/issues/{number}/comments", self.0.path()), "-f", &format!("body={quoted}{body}")])?;
                Ok(s(&out, "node_id"))
            }
        }
    }

    fn resolve(&self, number: i64, thread: &Thread) -> Result<(), String> {
        match self.0.forge {
            Forge::Gitlab => self.glab(&["api", "--method", "PUT", &format!("{}/merge_requests/{number}/discussions/{}", gitlab_project(&self.0), thread.id), "-f", "resolved=true"]).map(|_| ()),
            Forge::Github => {
                let q = "mutation($thread:ID!){resolveReviewThread(input:{threadId:$thread}){thread{isResolved}}}";
                self.gh(&["api", "--hostname", &self.0.host, "graphql", "-f", &format!("query={q}"), "-f", &format!("thread={}", thread.id)]).map(|_| ())
            }
        }
    }

    fn commit_url(&self, sha: &str) -> String {
        match self.0.forge {
            Forge::Gitlab => format!("https://{}/{}/-/commit/{sha}", self.0.host, self.0.path()),
            Forge::Github => format!("https://{}/{}/commit/{sha}", self.0.host, self.0.path()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gitlab_discussions_become_threads() {
        let d = json!([
            {"id": "d1", "individual_note": false, "notes": [
                {"id": 11, "body": "rename this", "author": {"username": "ana"}, "created_at": "2026-12-22T10:00:00Z", "resolvable": true, "resolved": false, "position": {"new_path": "src/a.rs", "new_line": 12}},
                {"id": 12, "body": "done", "author": {"username": "dsalinas"}, "created_at": "2026-12-22T10:05:00Z", "resolvable": true, "resolved": false}
            ]},
            {"id": "d2", "individual_note": true, "notes": [{"id": 21, "body": "LGTM, one thing", "author": {"username": "pm"}, "created_at": "2026-12-22T11:00:00Z", "resolvable": false}]},
            {"id": "d3", "notes": [{"id": 31, "body": "added 1 commit", "system": true}]},
            {"id": "d4", "notes": [{"id": 41, "body": "x", "author": {"username": "ana"}, "resolvable": true, "resolved": true, "position": {"old_path": "b.rs", "old_line": 3}}]}
        ]);
        let t = parse_gitlab(&d);
        assert_eq!(t.len(), 3, "the system note is no thread");
        assert_eq!((t[0].kind, t[0].path.as_deref(), t[0].line, t[0].resolvable, t[0].resolved), ("diff", Some("src/a.rs"), Some(12), true, false));
        assert_eq!(t[0].notes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["11", "12"]);
        assert_eq!((t[1].kind, t[1].resolvable), ("general", false));
        assert_eq!((t[2].path.as_deref(), t[2].line, t[2].resolved), (Some("b.rs"), Some(3), true));
    }

    #[test]
    fn github_threads_comments_and_reviews_are_read() {
        let data = json!({"data": {"repository": {"pullRequest": {
            "reviewThreads": {"nodes": [{"id": "T1", "isResolved": false, "comments": {"nodes": [
                {"id": "C1", "body": "why?", "createdAt": "2026-12-22T10:00:00Z", "path": "a.ts", "line": null, "originalLine": 7, "author": {"login": "ana"}}
            ]}}]},
            "comments": {"nodes": [{"id": "IC1", "body": "please add a test", "createdAt": "2026-12-22T10:01:00Z", "author": {"login": "pm"}}]},
            "reviews": {"nodes": [
                {"id": "R1", "body": "", "state": "APPROVED", "submittedAt": "2026-12-22T10:02:00Z", "author": {"login": "pm"}},
                {"id": "R2", "body": "approved, but rename x", "state": "APPROVED", "submittedAt": "2026-12-22T10:03:00Z", "author": {"login": "ana"}}
            ]}
        }}}});
        let t = parse_github(&data);
        assert_eq!(t.iter().map(|t| (t.id.as_str(), t.kind)).collect::<Vec<_>>(), vec![("T1", "diff"), ("IC1", "general"), ("R2", "review")]);
        assert_eq!((t[0].line, t[0].resolvable), (Some(7), true));
        assert_eq!(t[2].notes[0].created_at, "2026-12-22T10:03:00Z", "a review dates from its submission");
    }
}
