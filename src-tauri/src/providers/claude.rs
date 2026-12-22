use super::Mode;

pub const BINARY: &str = "claude";

/// Absolute path to the `claude` binary (see `providers::resolve_binary`).
pub fn binary() -> String {
    super::resolve_binary(BINARY)
}

/// Args to launch the interactive subscription login (`claude auth login`).
/// Prints a sign-in URL, opens the browser, then prompts for the OAuth code
/// on stdin. Writes credentials into `CLAUDE_CONFIG_DIR` on success.
pub fn login_args() -> Vec<String> {
    vec!["auth".to_string(), "login".to_string(), "--claudeai".to_string()]
}

/// Args to query auth state as JSON (`claude auth status --json`) — respects
/// `CLAUDE_CONFIG_DIR`, so it reports the state of one isolated account.
pub fn auth_status_args() -> Vec<String> {
    vec!["auth".to_string(), "status".to_string(), "--json".to_string()]
}

/// Args to sign out of an account (`claude auth logout`), scoped to a config dir.
pub fn logout_args() -> Vec<String> {
    vec!["auth".to_string(), "logout".to_string()]
}

/// Maps Hangar's session mode to Claude Code CLI's `--permission-mode` values.
/// TODO: re-verify these exact flag names/values against the installed CLI
/// version — this is the "flags investigated during phase 2" item from the plan.
fn permission_mode_str(mode: Mode) -> &'static str {
    match mode {
        Mode::Plan => "plan",
        Mode::AskEdits => "default",
        Mode::AutoEdit => "acceptEdits",
        Mode::Yolo => "bypassPermissions",
    }
}

/// For interactive-PTY use (see process_manager::spawn) — not used by the
/// headless turn runner, which builds its own args via `build_turn_args`.
#[allow(dead_code)]
pub fn build_args(mode: Mode, prompt: Option<&str>) -> Vec<String> {
    let mut args = vec!["--permission-mode".to_string(), permission_mode_str(mode).to_string()];
    if let Some(p) = prompt {
        args.push(p.to_string());
    }
    args
}

pub struct TurnArgs<'a> {
    pub mode: Mode,
    pub prompt: &'a str,
    pub resume: Option<&'a str>,
    /// `--model` value — a CLI alias ("opus", "sonnet") or full model id
    /// ("claude-opus-4-8"), as returned by `list_provider_models`.
    pub model: &'a str,
    /// `--effort` value: one of low/medium/high/xhigh/max.
    pub effort: &'a str,
    /// `--name` — shows up in the CLI's own `/resume` picker and terminal
    /// title, separate from (but usually equal to) Hangar's own session name.
    pub name: &'a str,
    /// Set only for `Mode::AskEdits`/`Mode::AutoEdit` (the only modes that
    /// can still block on live approval in headless `-p` mode). When true,
    /// `build_turn_args` wires up Claude Code's own stdio control protocol
    /// (`--permission-prompt-tool stdio` + `--input-format stream-json`) —
    /// the same mechanism its Agent SDK's `canUseTool` and the VS Code
    /// extension use — instead of passing the prompt as a `-p` argument.
    /// Verified empirically against a real `claude` 2.1.212 install: a
    /// `control_request` JSON line appears on stdout for a blocked tool
    /// call, and Claude Code blocks on its own stdin (no timeout of its
    /// own) until a matching `control_response` line arrives there — see
    /// the plan this shipped with for the exact transcript. `false` for
    /// every other mode, which never blocks on approval in the first place.
    pub use_permission_prompt: bool,
    /// Path to the user's standing preferences (conversation and code
    /// language), or `None` when nothing is configured — in which case no flag
    /// is added at all rather than one pointing at an empty file.
    pub instructions: Option<&'a std::path::Path>,
    /// Path to the `--mcp-config` naming this scope's code graph, or `None`
    /// when there is no graph built or graphify isn't installed
    /// (`GRAPHIFY_TRD.md` §5.2). Additive: Hangar never passes
    /// `--strict-mcp-config`, which would suppress the user's own servers.
    pub mcp_config: Option<&'a std::path::Path>,
    /// A directory containing `.claude/skills/`, or `None` when this project
    /// has nothing selected.
    ///
    /// A headless turn used to get none, ever. That was a hole rather than a
    /// decision: an interactive terminal has had `--add-dir` since skills
    /// shipped, so the same project answered the same question differently
    /// depending on which surface asked it — and anything Hangar itself starts
    /// (a review, a generated diagram) ran without the user's skills without
    /// saying so.
    pub skills_dir: Option<&'a std::path::Path>,
}

/// Args for one headless turn: `claude -p "<prompt>" --output-format
/// stream-json`, optionally continuing a prior conversation via `--resume`.
/// When `use_permission_prompt` is set, the prompt moves off the command
/// line and onto stdin instead (see `turn_runner::spawn_turn`), since
/// `--input-format stream-json` expects the initial message there.
pub fn build_turn_args(args: TurnArgs) -> Vec<String> {
    let mut out = vec!["-p".to_string()];
    if !args.use_permission_prompt {
        out.push(args.prompt.to_string());
    }
    out.push("--output-format".to_string());
    out.push("stream-json".to_string());
    out.push("--verbose".to_string());
    out.push("--permission-mode".to_string());
    out.push(permission_mode_str(args.mode).to_string());
    if args.use_permission_prompt {
        out.push("--permission-prompt-tool".to_string());
        out.push("stdio".to_string());
        out.push("--input-format".to_string());
        out.push("stream-json".to_string());
    }
    if !args.model.trim().is_empty() {
        out.push("--model".to_string());
        out.push(args.model.to_string());
    }
    if !args.effort.trim().is_empty() {
        out.push("--effort".to_string());
        out.push(args.effort.to_string());
    }
    if !args.name.trim().is_empty() {
        out.push("--name".to_string());
        out.push(args.name.to_string());
    }
    if let Some(r) = args.resume {
        out.push("--resume".to_string());
        out.push(r.to_string());
    }
    // Always "claude" here — this builder is Claude Code's own — but routed
    // through `instruction_args` anyway so the flag is named in exactly one
    // place for every caller and provider.
    if let Some(path) = args.instructions {
        // The inline form is empty because this builder is Claude Code's own,
        // and Claude Code takes the file. Only Codex needs the flattened text,
        // and Codex has no headless turn runner.
        out.extend(super::instruction_args("claude", &path.to_string_lossy(), ""));
    }
    // Same routing, same reason: the flag is named in one place. `None` means
    // no flag at all — never one pointing at a graph that isn't there.
    if let Some(config) = args.mcp_config {
        out.extend(super::mcp_config_args("claude", &config.to_string_lossy()));
    }
    // Same routing again: `skills_args` is the one place that knows the flag,
    // shared with the interactive terminal so the two cannot drift.
    if let Some(dir) = args.skills_dir {
        out.extend(super::skills_args("claude", &dir.to_string_lossy()));
    }
    out
}

/// Isolates a Claude Code login to this account's own config dir, so two
/// accounts on this provider don't share/clobber the same login session.
/// `api_key` is set for "key"-billed accounts (fetched from the OS keychain
/// by the caller) and left `None` for subscription accounts, which rely on
/// the CLI login stored under `config_dir`.
pub fn env_for_account(config_dir: &str, api_key: Option<&str>) -> Vec<(String, String)> {
    let mut env = vec![("CLAUDE_CONFIG_DIR".to_string(), config_dir.to_string())];
    if let Some(key) = api_key {
        env.push(("ANTHROPIC_API_KEY".to_string(), key.to_string()));
    }
    env
}

/// The families, in the order the picker shows them.
const FAMILIES: [&str; 4] = ["opus", "sonnet", "haiku", "fable"];

/// Pinned versions Claude Code accepts for `--model`, newest first per family
/// (platform.claude.com/docs/en/models/overview, 2026-12-22). Not the whole
/// truth for long: what Claude Code actually answers with is added from the
/// usage log (`claude_catalog`'s `seen`), so a new model shows up after its
/// first turn without waiting for a Hangar release.
const PINNED: &[&str] = &["claude-opus-5-6", "claude-opus-5-5", "claude-sonnet-5-6", "claude-sonnet-5-5", "claude-haiku-5-5", "claude-fable-5-2", "claude-fable-5-1"];

/// `claude-opus-5-6` → `("opus", [5, 6])`; a trailing date (`-20250929`) is
/// not part of the version. `None` for anything else.
pub fn parse_model_id(id: &str) -> Option<(&str, Vec<u32>)> {
    let rest = id.strip_prefix("claude-")?;
    let mut parts = rest.split('-');
    let family = parts.next()?;
    if !FAMILIES.contains(&family) {
        return None;
    }
    let version: Vec<u32> = parts.filter(|p| p.len() < 8).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    (!version.is_empty()).then_some((family, version))
}

fn capitalized(family: &str) -> String {
    let mut c = family.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// What a person reads for a model id: `claude-opus-5-6` → «Opus 5.6».
/// An alias or an unknown id comes back as it is.
pub fn label_for(id: &str) -> String {
    match parse_model_id(id) {
        Some((family, version)) => format!("{} {}", capitalized(family), version.iter().map(u32::to_string).collect::<Vec<_>>().join(".")),
        None => id.to_string(),
    }
}

/// The picker's list for a Claude account: each alias first, saying which
/// version it is today («Opus · la última (5.6)»), then every pinned version,
/// newest first. `seen` are model ids Claude Code really answered with (the
/// usage log); one Hangar doesn't know joins the list, and moves «la última»
/// when it is newer.
pub fn claude_catalog(seen: &[String]) -> Vec<crate::models::ModelOption> {
    let mut known: Vec<(String, Vec<u32>, String)> = Vec::new();
    for id in PINNED.iter().map(|s| s.to_string()).chain(seen.iter().cloned()) {
        if known.iter().any(|(k, _, _)| *k == id) {
            continue;
        }
        if let Some((family, version)) = parse_model_id(&id) {
            // A dated id of a version already listed adds nothing.
            if known.iter().any(|(_, v, f)| *f == family && *v == version) {
                continue;
            }
            known.push((id.clone(), version, family.to_string()));
        }
    }
    let mut out = Vec::new();
    let mut pinned = Vec::new();
    for family in FAMILIES {
        let mut versions: Vec<&(String, Vec<u32>, String)> = known.iter().filter(|(_, _, f)| f == family).collect();
        versions.sort_by(|a, b| b.1.cmp(&a.1));
        let latest = versions.first().map(|(id, _, _)| label_for(id).split_once(' ').map(|(_, v)| v.to_string()).unwrap_or_default());
        let label = match latest {
            Some(v) => format!("{} · la última ({v})", capitalized(family)),
            None => capitalized(family),
        };
        out.push(crate::models::ModelOption { id: family.to_string(), label });
        pinned.extend(versions.into_iter().map(|(id, _, _)| crate::models::ModelOption { id: id.clone(), label: label_for(id) }));
    }
    out.extend(pinned);
    out
}

/// The catalog with nothing seen yet.
pub fn known_model_aliases() -> Vec<crate::models::ModelOption> {
    claude_catalog(&[])
}

const EXHAUSTION_MARKERS: &[&str] = &[
    "usage limit reached",
    "rate limit",
    "rate_limit_error",
    "please try again later",
];

pub fn is_exhaustion_signal(line: &str) -> bool {
    let lower = line.to_lowercase();
    EXHAUSTION_MARKERS.iter().any(|marker| lower.contains(marker))
}

#[cfg(test)]
mod skills_in_headless_tests {
    use super::*;

    fn args_with(skills: Option<&std::path::Path>) -> Vec<String> {
        build_turn_args(TurnArgs {
            mode: Mode::Plan,
            prompt: "dibuja esto",
            resume: None,
            model: "",
            effort: "high",
            name: "t",
            use_permission_prompt: false,
            instructions: None,
            mcp_config: None,
            skills_dir: skills,
        })
    }

    /// Un turno headless no recibía ninguna skill, nunca. No era una decisión:
    /// la terminal interactiva lleva `--add-dir` desde que existen, así que el
    /// mismo proyecto contestaba distinto según qué superficie preguntara.
    #[test]
    fn a_headless_turn_gets_the_project_skills_too() {
        let with = args_with(Some(std::path::Path::new("/tmp/hangar/projects/p1")));
        let at = with.iter().position(|a| a == "--add-dir").expect("la bandera tiene que estar");
        assert_eq!(with[at + 1], "/tmp/hangar/projects/p1", "y con el directorio detrás: {with:?}");

        let without = args_with(None);
        assert!(!without.iter().any(|a| a == "--add-dir"), "sin skills marcadas no se pasa nada: {without:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_turn_args_includes_model_effort_and_name_flags() {
        let args = build_turn_args(TurnArgs {
            mode: Mode::AutoEdit,
            prompt: "hello",
            resume: None,
            model: "opus",
            effort: "high",
            name: "fix-billing-rounding",
            use_permission_prompt: false,
            instructions: None,
            mcp_config: None,
            skills_dir: None,
        });
        assert_eq!(
            args,
            vec![
                "-p", "hello", "--output-format", "stream-json", "--verbose", "--permission-mode", "acceptEdits",
                "--model", "opus", "--effort", "high", "--name", "fix-billing-rounding",
            ]
        );
    }

    #[test]
    fn build_turn_args_includes_resume_when_continuing() {
        let args = build_turn_args(TurnArgs {
            mode: Mode::Plan,
            prompt: "continue",
            resume: Some("session-123"),
            model: "sonnet",
            effort: "medium",
            name: "",
            use_permission_prompt: false,
            instructions: None,
            mcp_config: None,
            skills_dir: None,
        });
        assert_eq!(args.last().cloned(), Some("session-123".to_string()));
        assert_eq!(args[args.len() - 2], "--resume");
        // Empty name must be omitted rather than passing `--name ""`.
        assert!(!args.contains(&"--name".to_string()));
    }

    #[test]
    fn build_turn_args_omits_stdio_flags_when_permission_prompt_not_needed() {
        let args = build_turn_args(TurnArgs {
            mode: Mode::AskEdits,
            prompt: "hi",
            resume: None,
            model: "",
            effort: "",
            name: "",
            use_permission_prompt: false,
            instructions: None,
            mcp_config: None,
            skills_dir: None,
        });
        assert!(args.contains(&"hi".to_string()), "prompt must be a positional arg when not using the stdio protocol");
        assert!(!args.contains(&"--permission-prompt-tool".to_string()));
        assert!(!args.contains(&"--input-format".to_string()));
    }

    #[test]
    fn build_turn_args_uses_stdio_control_protocol_and_moves_prompt_off_the_command_line() {
        let args = build_turn_args(TurnArgs {
            mode: Mode::AskEdits,
            prompt: "hi",
            resume: None,
            model: "",
            effort: "",
            name: "",
            use_permission_prompt: true,
            instructions: None,
            mcp_config: None,
            skills_dir: None,
        });
        // The prompt must NOT appear as a `-p` positional arg — it goes over
        // stdin instead (see turn_runner::spawn_turn).
        assert!(!args.contains(&"hi".to_string()));
        assert!(args.contains(&"-p".to_string()));
        let tool_index = args.iter().position(|a| a == "--permission-prompt-tool").expect("must include --permission-prompt-tool");
        assert_eq!(args[tool_index + 1], "stdio");
        let format_index = args.iter().position(|a| a == "--input-format").expect("must include --input-format");
        assert_eq!(args[format_index + 1], "stream-json");
    }

    #[test]
    fn the_catalog_says_which_version_each_alias_is_and_lists_pinned_ones() {
        let list = claude_catalog(&[]);
        assert_eq!(list[0].id, "opus");
        assert_eq!(list[0].label, "Opus · la última (5.6)");
        assert_eq!(list[1].label, "Sonnet · la última (5.6)");
        assert_eq!(list[2].label, "Haiku · la última (5.5)");
        assert_eq!(list[3].label, "Fable · la última (5.2)");
        let opus: Vec<(&str, &str)> = list.iter().filter(|m| m.id.starts_with("claude-opus")).map(|m| (m.id.as_str(), m.label.as_str())).collect();
        assert_eq!(opus, vec![("claude-opus-5-6", "Opus 5.6"), ("claude-opus-5-5", "Opus 5.5")]);
    }

    #[test]
    fn a_model_seen_in_use_joins_the_list_and_moves_the_latest() {
        let seen = vec!["claude-opus-5-7".to_string(), "claude-opus-5-6".to_string(), "claude-sonnet-5-6-20261201".to_string(), "gpt-5".to_string()];
        let list = claude_catalog(&seen);
        assert_eq!(list[0].label, "Opus · la última (5.7)");
        let ids: Vec<&str> = list.iter().map(|m| m.id.as_str()).collect();
        assert!(ids.contains(&"claude-opus-5-7"));
        assert_eq!(ids.iter().filter(|i| i.starts_with("claude-opus-5-6")).count(), 1, "no duplicates");
        assert!(!ids.contains(&"claude-sonnet-5-6-20261201"), "a dated id of a listed version adds nothing");
        assert!(!ids.contains(&"gpt-5"));
    }

    #[test]
    fn labels_read_like_the_product_names() {
        assert_eq!(label_for("claude-opus-5-6"), "Opus 5.6");
        assert_eq!(label_for("claude-sonnet-5"), "Sonnet 5");
        assert_eq!(label_for("claude-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(label_for("opus"), "opus");
        assert_eq!(label_for("gpt-5-codex"), "gpt-5-codex");
    }

    #[test]
    fn known_model_aliases_are_valid_cli_aliases() {
        let aliases = known_model_aliases();
        let ids: Vec<_> = aliases.iter().map(|m| m.id.as_str()).collect();
        assert!(ids.contains(&"opus"));
        assert!(ids.contains(&"sonnet"));
    }
}
