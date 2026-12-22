//! Fetching and pushing for an agent. The agent's own `git` can't reach the
//! remote (its sandbox has no route there and no credential), so Hangar does it
//! — with the project's credential, outside the sandbox — and only within
//! these limits:
//!
//! - never a protected branch: a fixed list, the repo's default branch and
//!   whatever the forge reports as protected;
//! - never a branch that already exists on the remote unless an agent of
//!   Hangar pushed it first (it may be a teammate's);
//! - never `--force`: the refspec has no `+`, so a non-fast-forward is refused
//!   by git itself.

use crate::commands::pull_requests::git_capture_with_env;
use std::path::Path;

/// Branches no agent pushes to, whatever the forge says. `*` matches within
/// one path segment and below (`release/*` covers `release/1.2`).
pub const ALWAYS_PROTECTED: &[&str] = &["main", "master", "dev", "develop", "staging", "production", "release/*", "hotfix/*"];

/// `release/*` against `release/1.2`; a plain name must match exactly.
pub fn matches_pattern(pattern: &str, branch: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == branch,
        Some((prefix, suffix)) => branch.len() >= prefix.len() + suffix.len() && branch.starts_with(prefix) && branch.ends_with(suffix),
    }
}

/// Whether `branch` may be pushed, as a pure decision.
///
/// `owned`: an agent of Hangar pushed it before. `on_remote`: it already
/// exists there.
pub fn check_push(branch: &str, default_branch: Option<&str>, forge_protected: &[String], on_remote: bool, owned: bool) -> Result<(), String> {
    if Some(branch) == default_branch {
        return Err(format!("'{branch}' is the repository's default branch: agents never push to it"));
    }
    if let Some(pattern) = ALWAYS_PROTECTED.iter().map(|p| p.to_string()).chain(forge_protected.iter().cloned()).find(|p| matches_pattern(p, branch)) {
        return Err(format!("'{branch}' is protected ({pattern}): agents never push to it, it is only reached through a merge request"));
    }
    if on_remote && !owned {
        return Err(format!("'{branch}' already exists on the remote and no Hangar agent pushed it: it may be someone else's, so it is left alone"));
    }
    Ok(())
}

/// The branch checked out in `cwd`. A detached HEAD has none.
pub fn current_branch(cwd: &Path) -> Result<String, String> {
    let name = git_capture_with_env(cwd, &["rev-parse", "--abbrev-ref", "HEAD"], &[])?;
    if name == "HEAD" || name.is_empty() {
        return Err("no branch is checked out (detached HEAD): create one with `git switch -c <name>` first".to_string());
    }
    Ok(name)
}

/// A name git accepts as a branch, and nothing a refspec could bend: no `+`
/// (force), no `:` (another destination), no leading `-` (an option).
pub fn valid_branch(cwd: &Path, name: &str) -> Result<(), String> {
    if name.is_empty() || name.starts_with('-') || name.starts_with('+') || name.contains(':') || name.contains(' ') {
        return Err(format!("'{name}' is not a branch name an agent may push"));
    }
    git_capture_with_env(cwd, &["check-ref-format", "--branch", name], &[]).map(|_| ()).map_err(|_| format!("'{name}' is not a valid branch name"))
}

/// The remote's URL for `origin`.
pub fn origin_url(cwd: &Path) -> Result<String, String> {
    git_capture_with_env(cwd, &["remote", "get-url", "origin"], &[]).map_err(|_| "this repository has no 'origin' remote".to_string())
}

/// What identifies the remote repository across clones and worktrees:
/// `host/namespace/name` for a forge, the URL itself otherwise.
pub fn repo_key(origin: &str) -> String {
    match crate::forges::parse_repo_from_url(origin) {
        Some(repo) => format!("{}/{}", repo.host, repo.path()).to_ascii_lowercase(),
        None => origin.trim().trim_end_matches('/').trim_end_matches(".git").to_string(),
    }
}

/// Whether `branch` exists on `origin`.
pub fn on_remote(cwd: &Path, branch: &str, env: &[(String, String)]) -> Result<bool, String> {
    let out = git_capture_with_env(cwd, &["ls-remote", "--heads", "origin", &format!("refs/heads/{branch}")], env)?;
    Ok(!out.trim().is_empty())
}

/// What a push did.
#[derive(Debug, Clone, PartialEq)]
pub struct Pushed {
    pub branch: String,
    /// It did not exist on the remote before.
    pub created: bool,
}

/// Pushes `branch` from `cwd` to `origin` after [`check_push`].
pub fn push(
    cwd: &Path,
    branch: &str,
    env: &[(String, String)],
    default_branch: Option<&str>,
    forge_protected: &[String],
    owned: bool,
) -> Result<Pushed, String> {
    valid_branch(cwd, branch)?;
    let exists = on_remote(cwd, branch, env)?;
    check_push(branch, default_branch, forge_protected, exists, owned)?;
    // No `+` in the refspec and no `--force*`: git refuses a rewrite.
    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
    git_capture_with_env(cwd, &["push", "--set-upstream", "origin", &refspec], env).map_err(|e| {
        if e.contains("non-fast-forward") || e.contains("[rejected]") || e.contains("fetch first") {
            format!("the remote has commits this branch doesn't: fetch with git_fetch and integrate them (merge or rebase locally), then push again. Agents never force-push. ({e})")
        } else {
            e
        }
    })?;
    Ok(Pushed { branch: branch.to_string(), created: !exists })
}

/// `git fetch origin [branch]`, returning git's summary.
pub fn fetch(cwd: &Path, branch: Option<&str>, env: &[(String, String)]) -> Result<String, String> {
    let mut args = vec!["fetch", "--prune", "origin"];
    if let Some(b) = branch {
        valid_branch(cwd, b)?;
        args.push(b);
    }
    git_capture_with_env(cwd, &args, env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_the_project_protects_is_only_reached_by_merge_request() {
        // `git_push` adds the project's policy (spec 2) to the forge's list.
        let protected = vec!["feat/*/base".to_string()];
        let err = check_push("feat/editor/base", Some("main"), &protected, true, true).unwrap_err();
        assert!(err.contains("feat/*/base") && err.contains("merge request"), "{err}");
        assert!(check_push("feat/editor/CU-1-model", Some("main"), &protected, false, false).is_ok());
    }
    use std::path::PathBuf;

    #[test]
    fn patterns_and_decisions() {
        assert!(matches_pattern("release/*", "release/1.2"));
        assert!(!matches_pattern("release/*", "feat/release"));
        assert!(matches_pattern("main", "main"));
        assert!(!matches_pattern("main", "main2"));
        assert!(check_push("feat/x", Some("trunk"), &[], false, false).is_ok());
        assert!(check_push("trunk", Some("trunk"), &[], false, true).unwrap_err().contains("default branch"));
        assert!(check_push("dev", None, &[], false, true).unwrap_err().contains("protected"));
        assert!(check_push("qa/1", None, &["qa/*".into()], false, true).unwrap_err().contains("qa/*"));
        assert!(check_push("feat/x", None, &[], true, false).unwrap_err().contains("someone else"));
        assert!(check_push("feat/x", None, &[], true, true).is_ok());
    }

    #[test]
    fn repo_keys_are_stable_across_url_shapes() {
        assert_eq!(repo_key("git@github.com:Org/Repo.git"), repo_key("https://github.com/org/repo"));
        assert_eq!(repo_key("/srv/bare.git"), "/srv/bare");
    }

    struct Repos {
        base: PathBuf,
        work: PathBuf,
        other: PathBuf,
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn repos() -> Repos {
        let base = std::env::temp_dir().join(format!("hangar-gittools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        git(&base, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
        git(&base, &["clone", "-q", base.join("remote.git").to_str().unwrap(), "work"]);
        let work = base.join("work");
        git(&work, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git(&work, &["push", "-q", "origin", "main"]);
        git(&base, &["clone", "-q", base.join("remote.git").to_str().unwrap(), "other"]);
        Repos { other: base.join("other"), work, base }
    }

    #[test]
    fn pushes_its_own_branch_and_nothing_else() {
        let r = repos();
        git(&r.work, &["switch", "-q", "-c", "agent/fix-1"]);
        git(&r.work, &["commit", "-q", "--allow-empty", "-m", "work"]);
        let pushed = push(&r.work, "agent/fix-1", &[], Some("main"), &[], false).unwrap();
        assert!(pushed.created);
        assert_eq!(git(&r.base.join("remote.git"), &["rev-parse", "agent/fix-1"]), git(&r.work, &["rev-parse", "HEAD"]));

        // Once it's there, only an owner pushes it again.
        assert!(push(&r.work, "agent/fix-1", &[], Some("main"), &[], false).unwrap_err().contains("someone else"));
        git(&r.work, &["commit", "-q", "--allow-empty", "-m", "more"]);
        assert!(!push(&r.work, "agent/fix-1", &[], Some("main"), &[], true).unwrap().created);

        // Never the default branch, never a refspec trick.
        git(&r.work, &["switch", "-q", "main"]);
        assert!(push(&r.work, "main", &[], Some("main"), &[], true).is_err());
        assert!(push(&r.work, "+agent/fix-1", &[], Some("main"), &[], true).is_err());
        assert!(push(&r.work, "agent/fix-1:main", &[], Some("main"), &[], true).is_err());

        // A teammate's commit on the remote: refused, never overwritten.
        git(&r.other, &["fetch", "-q", "origin"]);
        git(&r.other, &["switch", "-q", "agent/fix-1"]);
        git(&r.other, &["commit", "-q", "--allow-empty", "-m", "teammate"]);
        git(&r.other, &["push", "-q", "origin", "agent/fix-1"]);
        git(&r.work, &["switch", "-q", "agent/fix-1"]);
        git(&r.work, &["commit", "-q", "--amend", "--allow-empty", "-m", "rewritten"]);
        let err = push(&r.work, "agent/fix-1", &[], Some("main"), &[], true).unwrap_err();
        assert!(err.contains("never force-push"), "{err}");
        assert!(git(&r.base.join("remote.git"), &["log", "-1", "--format=%s", "agent/fix-1"]).contains("teammate"));

        assert!(fetch(&r.work, None, &[]).is_ok());
        assert_eq!(current_branch(&r.work).unwrap(), "agent/fix-1");
        let _ = std::fs::remove_dir_all(&r.base);
    }
}
