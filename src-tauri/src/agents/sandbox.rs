//! The walls around an agent: Claude Code's own sandbox, configured per
//! terminal through its `--settings` file.
//!
//! **Why the sandbox and not environment variables.** Spec 1 first proposed
//! `GIT_ALLOW_PROTOCOL=none` and empty `GH_CONFIG_DIR`s; the agent can undo
//! any of those with `env -u …` in its next command. The sandbox is enforced
//! by the OS (Seatbelt on macOS) around every Bash command and its children.
//! Checked on Claude Code 2.1.354 against a local mock of the API
//! (22-12-2026), passed with `--settings`:
//!
//! - `curl https://github.com`, `git ls-remote https://…` and `ssh git@…` are
//!   refused (host not on the allow list), with no prompt;
//! - a host on the list (`registry.npmjs.org`) answers;
//! - `~/.ssh` and a denied `~/.config/gh` can't be read;
//! - a command asking for `dangerouslyDisableSandbox` stays inside;
//! - a denied variable is gone from the command's environment;
//! - a commit inside a worktree works once the repo's common `.git` is
//!   writable.
//!
//! Pushing, opening a merge request and fetching go through Hangar's own MCP
//! tools instead, which carry their limits inside.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Package registries an agent reaches without asking: installing and
/// building need them, and none of them can push code anywhere.
pub const DEFAULT_DOMAINS: &[&str] = &[
    "registry.npmjs.org",
    "registry.yarnpkg.com",
    "pypi.org",
    "files.pythonhosted.org",
    "crates.io",
    "index.crates.io",
    "static.crates.io",
    "proxy.golang.org",
    "sum.golang.org",
    "repo.maven.apache.org",
    "repo1.maven.org",
    "plugins.gradle.org",
    "rubygems.org",
    "api.nuget.org",
];

/// Code hosts no agent may reach directly, on top of the project's own
/// remotes: with any of them open, a stolen or cached credential could push.
pub const FORGE_HOSTS: &[&str] = &["github.com", "gitlab.com", "bitbucket.org", "codeberg.org", "dev.azure.com", "ssh.dev.azure.com"];

/// Variables removed from every sandboxed command, whatever the terminal set:
/// tokens that open a forge, a registry or the account.
pub const DENIED_ENV: &[&str] = &[
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITLAB_TOKEN",
    "GLAB_TOKEN",
    "GITLAB_PRIVATE_TOKEN",
    "CI_JOB_TOKEN",
    "BITBUCKET_TOKEN",
    "HANGAR_GIT_TOKEN",
    "HANGAR_GIT_USER",
    "HANGAR_MCP_TOKEN",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "NPM_TOKEN",
    "NODE_AUTH_TOKEN",
];

/// Credential files no sandboxed command may read. `~/.ssh` is already
/// hidden by Claude Code itself.
pub const DENIED_FILES: &[&str] = &[
    "~/.config/gh",
    "~/.config/glab-cli",
    "~/Library/Application Support/glab-cli",
    "~/.git-credentials",
    "~/.netrc",
    "~/.config/git/credentials",
    "~/.npmrc",
];

/// Caches build tools write outside the working directory. Without them a
/// test run that warms a cache fails on a write it never needed to ask for.
pub const CACHE_DIRS: &[&str] = &["~/.npm", "~/.cache", "~/Library/Caches", "~/.pnpm-store", "~/Library/pnpm", "~/.yarn", "~/.cargo/registry", "~/.gradle", "~/.m2"];

/// What the sandbox of one agent terminal depends on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SandboxInput {
    /// The repository's common `.git`, when the agent works in one: a
    /// worktree's commits land there, outside its own directory.
    pub git_common_dir: Option<PathBuf>,
    /// The agent's own extra hosts, on top of [`DEFAULT_DOMAINS`].
    pub extra_domains: Vec<String>,
    /// The hosts of the repository's remotes.
    pub remote_hosts: Vec<String>,
    /// More variables to remove (the account's key, the docs' tokens).
    pub extra_denied_env: Vec<String>,
}

/// `HANGAR_MCP_TEAM_DOCS_TOKEN` passes; `FOO-BAR` doesn't (the sandbox takes
/// letters, digits and underscores only).
fn env_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Lowercase, without a scheme, path or port: what the user may paste.
pub fn normalize_domain(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    let s = s.split("://").last().unwrap_or("").to_string();
    let s = s.split(['/', '?', '#']).next().unwrap_or("").to_string();
    let s = s.rsplit_once('@').map(|(_, host)| host.to_string()).unwrap_or(s);
    s.split(':').next().unwrap_or("").to_string()
}

/// Whether `domain` (possibly `*.x`) would reach `host`.
fn covers(domain: &str, host: &str) -> bool {
    match domain.strip_prefix("*.") {
        Some(base) => host == base || host.ends_with(&format!(".{base}")),
        None => domain == host,
    }
}

/// Checks the hosts an agent may reach: plain host names (or `*.host`), and
/// never a code host — that would reopen the push the sandbox exists to close.
pub fn validate_domains(domains: &[String], remote_hosts: &[String]) -> Result<Vec<String>, String> {
    let mut clean = Vec::new();
    for raw in domains {
        let domain = normalize_domain(raw);
        if domain.is_empty() {
            continue;
        }
        let bare = domain.strip_prefix("*.").unwrap_or(&domain);
        if !bare.contains('.') || !bare.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') {
            return Err(format!("'{raw}' is not a host name"));
        }
        let forges = FORGE_HOSTS.iter().map(|h| h.to_string()).chain(remote_hosts.iter().cloned());
        for forge in forges {
            if covers(&domain, &forge) {
                return Err(format!("'{domain}' would let the agent reach {forge}, where code is pushed: Hangar's tools push for it"));
            }
        }
        if !clean.contains(&domain) {
            clean.push(domain);
        }
    }
    Ok(clean)
}

/// The `sandbox` block of the terminal's settings.
///
/// Bash still asks as the terminal's mode says (`autoAllowBashIfSandboxed`
/// off): the sandbox is a wall, not a reason to stop asking.
pub fn settings(input: &SandboxInput) -> Value {
    let remote_hosts: Vec<String> = input.remote_hosts.iter().map(|h| normalize_domain(h)).filter(|h| !h.is_empty()).collect();
    let mut allowed: Vec<String> = DEFAULT_DOMAINS.iter().map(|d| d.to_string()).collect();
    // Re-checked here, one by one, as well as on save: a remote added after
    // the agent was saved must still win over the agent's list.
    for raw in &input.extra_domains {
        for domain in validate_domains(std::slice::from_ref(raw), &remote_hosts).unwrap_or_default() {
            if !allowed.contains(&domain) {
                allowed.push(domain);
            }
        }
    }
    let mut denied: Vec<String> = FORGE_HOSTS.iter().map(|h| h.to_string()).collect();
    for host in remote_hosts {
        if !denied.contains(&host) {
            denied.push(host);
        }
    }
    let mut env: Vec<String> = DENIED_ENV.iter().map(|v| v.to_string()).collect();
    for name in &input.extra_denied_env {
        if env_name(name) && !env.contains(name) {
            env.push(name.clone());
        }
    }
    let mut writable: Vec<String> = CACHE_DIRS.iter().map(|d| d.to_string()).collect();
    if let Some(dir) = &input.git_common_dir {
        writable.insert(0, dir.to_string_lossy().to_string());
    }
    json!({
        "enabled": true,
        "allowUnsandboxedCommands": false,
        "failIfUnavailable": true,
        "autoAllowBashIfSandboxed": false,
        "network": {
            "strictAllowlist": true,
            "allowedDomains": allowed,
            "deniedDomains": denied,
        },
        "filesystem": { "allowWrite": writable },
        "credentials": {
            "files": DENIED_FILES.iter().map(|p| json!({ "path": p, "mode": "deny" })).collect::<Vec<_>>(),
            "envVars": env.iter().map(|n| json!({ "name": n, "mode": "deny" })).collect::<Vec<_>>(),
        },
    })
}

/// The repository's common `.git` and the hosts of its remotes, read from
/// `dir`. Both empty outside a repository.
pub fn repo_facts(dir: &Path) -> (Option<PathBuf>, Vec<String>) {
    let git = |args: &[&str]| -> Option<String> {
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let common = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]).filter(|s| !s.is_empty()).map(PathBuf::from);
    let mut hosts = Vec::new();
    if common.is_some() {
        for line in git(&["remote", "-v"]).unwrap_or_default().lines() {
            if let Some(url) = line.split_whitespace().nth(1) {
                if let Some(host) = remote_host(url) {
                    if !hosts.contains(&host) {
                        hosts.push(host);
                    }
                }
            }
        }
    }
    (common, hosts)
}

/// `git@host:ns/repo.git` and `https://user@host:443/ns/repo` → `host`. A
/// local path has none.
pub fn remote_host(url: &str) -> Option<String> {
    if url.contains("://") {
        let host = normalize_domain(url);
        return (!host.is_empty() && !url.starts_with("file://")).then_some(host);
    }
    // scp-like: [user@]host:path, but not a Windows or relative path.
    let (head, _) = url.split_once(':')?;
    if head.contains('/') || head.len() < 2 {
        return None;
    }
    Some(normalize_domain(head))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_hosts_from_every_url_shape() {
        assert_eq!(remote_host("git@git.example.com:team/repo.git").as_deref(), Some("git.example.com"));
        assert_eq!(remote_host("https://oauth2:tok@gitlab.example.com:8443/team/repo.git").as_deref(), Some("gitlab.example.com"));
        assert_eq!(remote_host("ssh://git@github.com/org/repo").as_deref(), Some("github.com"));
        assert_eq!(remote_host("../bare"), None);
        assert_eq!(remote_host("/srv/git/repo.git"), None);
        assert_eq!(remote_host("file:///srv/git/repo.git"), None);
    }

    #[test]
    fn code_hosts_never_enter_the_allow_list() {
        let remotes = vec!["git.example.com".to_string()];
        assert!(validate_domains(&["github.com".into()], &remotes).is_err());
        assert!(validate_domains(&["*.github.com".into()], &remotes).is_err());
        assert!(validate_domains(&["git.example.com".into()], &remotes).is_err());
        assert!(validate_domains(&["*.example.com".into()], &remotes).is_err(), "a wildcard over the remote");
        assert!(validate_domains(&["localhost".into()], &remotes).is_err(), "not a host name");
        let ok = validate_domains(&["https://Docs.Example.org/api".into(), "*.cdn.net".into(), "docs.example.org".into()], &remotes).unwrap();
        assert_eq!(ok, vec!["docs.example.org", "*.cdn.net"]);
    }

    #[test]
    fn settings_close_the_network_and_the_credentials() {
        let s = settings(&SandboxInput {
            git_common_dir: Some(PathBuf::from("/repo/.git")),
            extra_domains: vec!["docs.example.org".into(), "git.example.com".into()],
            remote_hosts: vec!["git.example.com".into()],
            extra_denied_env: vec!["HANGAR_MCP_TEAM_DOCS_TOKEN".into(), "BAD-NAME".into()],
        });
        assert_eq!(s["enabled"], true);
        assert_eq!(s["allowUnsandboxedCommands"], false);
        assert_eq!(s["network"]["strictAllowlist"], true);
        let allowed: Vec<&str> = s["network"]["allowedDomains"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert!(allowed.contains(&"registry.npmjs.org"));
        assert!(allowed.contains(&"docs.example.org"));
        assert!(!allowed.contains(&"git.example.com"), "a remote added later still wins");
        let denied: Vec<&str> = s["network"]["deniedDomains"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert!(denied.contains(&"git.example.com") && denied.contains(&"github.com"));
        assert_eq!(s["filesystem"]["allowWrite"][0], "/repo/.git");
        let env: Vec<&str> = s["credentials"]["envVars"].as_array().unwrap().iter().map(|v| v["name"].as_str().unwrap()).collect();
        assert!(env.contains(&"HANGAR_GIT_TOKEN") && env.contains(&"HANGAR_MCP_TEAM_DOCS_TOKEN"));
        assert!(!env.contains(&"BAD-NAME"));
    }

    /// Prints the settings Hangar would give an agent in `HANGAR_SANDBOX_DIR`,
    /// to try them on the real CLI.
    /// `cargo test print_settings -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn print_settings() {
        let Ok(dir) = std::env::var("HANGAR_SANDBOX_DIR") else { return };
        let (git_common_dir, remote_hosts) = repo_facts(Path::new(&dir));
        let s = settings(&SandboxInput { git_common_dir, extra_domains: vec![], remote_hosts, extra_denied_env: vec!["HANGAR_MCP_DOCS_TOKEN".into()] });
        println!("SETTINGS={}", json!({ "autoContinueAtUsageLimit": false, "sandbox": s }));
    }

    #[test]
    fn reads_the_common_git_dir_of_a_worktree() {
        let base = std::env::temp_dir().join(format!("hangar-sandbox-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let run = |dir: &Path, args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap().status.success(), "{args:?}");
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]);
        run(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "i"]);
        run(&repo, &["remote", "add", "origin", "git@git.example.com:team/repo.git"]);
        run(&repo, &["worktree", "add", "-q", base.join("wt").to_str().unwrap(), "-b", "x"]);
        let (common, hosts) = repo_facts(&base.join("wt"));
        assert_eq!(common.unwrap().canonicalize().unwrap(), repo.join(".git").canonicalize().unwrap());
        assert_eq!(hosts, vec!["git.example.com"]);
        assert_eq!(repo_facts(&base), (None, vec![]));
        let _ = std::fs::remove_dir_all(&base);
    }
}
