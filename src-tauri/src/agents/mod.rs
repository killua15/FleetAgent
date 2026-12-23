//! The user's own agents: a named profile — fixed account, model, role,
//! skills — that opens a Claude Code terminal in any directory.
//!
//! An agent is *global*, unlike the tree-canvas `agent_nodes` (which belong to
//! one project): the same "Reviewer" is meant to open in TMS today and in some
//! random folder tomorrow. That is why it gets its own table rather than a
//! nullable `project_id` on the old one.
//!
//! **The role rides `--append-system-prompt-file`, never `--agent`.** Checked on
//! Claude Code 2.1.354 against a local mock of the API (spec 0, 22-12-2026):
//! `--agent` *replaces* Claude Code's system prompt (225 characters instead of
//! 7,319), throwing away every working instruction the CLI ships with, while
//! the appended file survives with or without it.

pub mod activity;
pub mod board;
pub mod cards;
pub mod deps;
pub mod policy;
pub mod cascade;
pub mod merging;
pub mod remote;
pub mod heartbeat;
pub mod desk;
pub mod autonomy;
pub mod channel;
pub mod chief;
pub mod questions;
pub mod check;
pub mod cli;
pub mod commands;
pub mod docs;
pub mod git_tools;
pub mod inbox;
pub mod ipc;
pub mod mcp;
pub mod memory;
pub mod recall;
pub mod routing;
pub mod sandbox;
pub mod toolbox;
pub mod workplace;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// One agent profile, as the UI and the CLI see it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Agent {
    pub id: String,
    /// What the console types: `hangar agent <slug>`. Lowercase, digits and
    /// hyphens, unique.
    pub slug: String,
    pub name: String,
    /// A CSS color, used for the chip on every terminal the agent opens.
    pub color: String,
    /// `None` once the account it used was deleted: the profile stays, but it
    /// refuses to open until it gets another one.
    pub account_id: Option<String>,
    /// Passed as `--model` when set; the account's default otherwise.
    pub model: Option<String>,
    /// Passed as `--effort` when set.
    pub effort: Option<String>,
    /// The text that defines it. Empty is allowed: then it is only a shortcut
    /// for "this account, this model".
    pub role_prompt: String,
    /// Skill names from Hangar's library, added to the project's own.
    pub skills: Vec<String>,
    /// Usual directories — only a shortcut in the pickers, never a limit.
    pub dirs: Vec<String>,
    /// How many cards it may run at once. Stored now, used by the board.
    pub max_parallel: i64,
    /// Hosts its commands may reach besides the package registries
    /// (`sandbox::DEFAULT_DOMAINS`). Never a code host.
    #[serde(default)]
    pub domains: Vec<String>,
    /// Its sessions start with `--remote-control`, to follow and answer them
    /// from the Claude app (spec 5). Off unless the user turns it on.
    #[serde(default)]
    pub remote_control: bool,
    /// Minutes between heartbeat rounds over its merge requests (spec 7); 0
    /// is off. No model runs in a round.
    #[serde(default = "default_heartbeat")]
    pub heartbeat_minutes: i64,
    pub created_at: String,
    pub updated_at: String,
    /// `worker`, or `chief` (spec 12): the one that proposes how the work is
    /// split among the others, and has no cards of its own.
    #[serde(default = "default_kind")]
    pub kind: String,
    /// The agents a chief sees; `None` is all of them.
    #[serde(default)]
    pub sees: Option<Vec<String>>,
    /// The Hangar projects (repos) it works on; `None` is not said. The chief
    /// splits work only within them, and a chief's own list narrows its
    /// backlog.
    #[serde(default)]
    pub projects: Option<Vec<String>>,
    /// The docs sources it reads; `None` is whatever each project offers.
    #[serde(default)]
    pub docs: Option<Vec<String>>,
    /// Hangar's tool blocks it gets (`toolbox`): block id → `read` or
    /// `propose`. A block not here is off.
    #[serde(default)]
    pub tools: std::collections::BTreeMap<String, String>,
    /// Spec 14: the work it takes and the events it listens to.
    #[serde(default)]
    pub accepts: Accepts,
}

/// Spec 14, «qué trabajo acepta»: an Agent Card of sorts. The triage reads
/// `tags` and `about`; `events` wake it without anyone asking.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Accepts {
    /// Tracker tags (or list or type names) of the tasks it takes: `prd`, `dev`, `bug`…
    pub tags: Vec<String>,
    /// In a sentence, what it does — for the chief to route what no tag says.
    pub about: String,
    /// The events it listens to (`routing::EVENT_KINDS`).
    pub events: Vec<String>,
}

impl Accepts {
    /// Tags lowercased and trimmed, without repeats; known events only.
    pub fn clean(mut self) -> Accepts {
        let mut tags: Vec<String> = self.tags.iter().map(|t| t.trim().trim_start_matches('#').to_lowercase()).filter(|t| !t.is_empty()).collect();
        tags.dedup();
        self.tags = tags;
        self.about = self.about.trim().to_string();
        self.events.retain(|e| routing::EVENT_KINDS.iter().any(|(k, _)| k == e));
        self.events.dedup();
        self
    }
}

impl Agent {
    pub fn is_chief(&self) -> bool {
        self.kind == KIND_CHIEF
    }
}

/// What the editor sends: an `Agent` without the fields the store owns.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInput {
    /// `None` creates, `Some` updates that row.
    pub id: Option<String>,
    pub slug: String,
    pub name: String,
    pub color: String,
    pub account_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub role_prompt: String,
    pub skills: Vec<String>,
    pub dirs: Vec<String>,
    pub max_parallel: i64,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub remote_control: bool,
    #[serde(default = "default_heartbeat")]
    pub heartbeat_minutes: i64,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub sees: Option<Vec<String>>,
    #[serde(default)]
    pub projects: Option<Vec<String>>,
    #[serde(default)]
    pub docs: Option<Vec<String>>,
    #[serde(default)]
    pub tools: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub accepts: Accepts,
}

pub fn default_heartbeat() -> i64 {
    10
}

pub const KIND_WORKER: &str = "worker";
pub const KIND_CHIEF: &str = "chief";

pub fn default_kind() -> String {
    KIND_WORKER.to_string()
}

/// The heartbeat intervals offered: off, 5, 10 or 30 minutes.
pub const HEARTBEATS: &[i64] = &[0, 5, 10, 30];

/// The longest slug accepted. Long enough for `dev-tms-backend-review`, short
/// enough to type.
const SLUG_MAX: usize = 40;

/// Whether `slug` is something a console can take as one bare word.
pub fn valid_slug(slug: &str) -> bool {
    let mut chars = slug.chars();
    let Some(first) = chars.next() else { return false };
    slug.len() <= SLUG_MAX
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !slug.ends_with('-')
}

/// Model and effort values are typed into a shell command line; anything but
/// a plain token is refused rather than quoted, so the command the user sees
/// stays readable.
fn plain_token(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '[' | ']'))
}

fn clean(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Checks and normalises an input before it is written.
pub fn validate(input: &AgentInput) -> Result<(), String> {
    if input.name.trim().is_empty() {
        return Err("the agent needs a name".to_string());
    }
    if !valid_slug(&input.slug) {
        return Err(format!(
            "'{}' can't be typed as a console name: use lowercase letters, digits and hyphens (up to {SLUG_MAX})",
            input.slug
        ));
    }
    for (label, value) in [("model", &input.model), ("effort", &input.effort)] {
        if let Some(v) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            if !plain_token(v) {
                return Err(format!("the {label} '{v}' is not a plain value"));
            }
        }
    }
    if !(1..=10).contains(&input.max_parallel) {
        return Err("parallel cards must be between 1 and 10".to_string());
    }
    if !HEARTBEATS.contains(&input.heartbeat_minutes) {
        return Err("the heartbeat is off, 5, 10 or 30 minutes".to_string());
    }
    if input.kind != KIND_WORKER && input.kind != KIND_CHIEF {
        return Err(format!("an agent is a worker or a chief, not '{}'", input.kind));
    }
    if input.kind == KIND_CHIEF && input.id.is_some() && input.sees.as_ref().is_some_and(|s| s.iter().any(|a| Some(a) == input.id.as_ref())) {
        return Err("a chief doesn't see itself".to_string());
    }
    // The project's own remotes are checked again at every launch; here only
    // the public code hosts are known.
    sandbox::validate_domains(&input.domains, &[])?;
    Ok(())
}

fn row_to_agent(row: &rusqlite::Row) -> rusqlite::Result<Agent> {
    let skills: String = row.get(8)?;
    let dirs: String = row.get(9)?;
    Ok(Agent {
        id: row.get(0)?,
        slug: row.get(1)?,
        name: row.get(2)?,
        color: row.get(3)?,
        account_id: row.get(4)?,
        model: row.get(5)?,
        effort: row.get(6)?,
        role_prompt: row.get(7)?,
        skills: serde_json::from_str(&skills).unwrap_or_default(),
        dirs: serde_json::from_str(&dirs).unwrap_or_default(),
        max_parallel: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
        domains: serde_json::from_str(&row.get::<_, String>(13)?).unwrap_or_default(),
        remote_control: row.get(14)?,
        heartbeat_minutes: row.get(15)?,
        kind: row.get(16)?,
        sees: row.get::<_, Option<String>>(17)?.and_then(|s| serde_json::from_str(&s).ok()),
        projects: row.get::<_, Option<String>>(18)?.and_then(|s| serde_json::from_str(&s).ok()),
        docs: row.get::<_, Option<String>>(19)?.and_then(|s| serde_json::from_str(&s).ok()),
        tools: serde_json::from_str(&row.get::<_, String>(20)?).unwrap_or_default(),
        accepts: serde_json::from_str(&row.get::<_, String>(21)?).unwrap_or_default(),
    })
}

const COLUMNS: &str = "id, slug, name, color, account_id, model, effort, role_prompt, skills_json, dirs_json, max_parallel, created_at, updated_at, domains_json, remote_control, heartbeat_minutes, kind, sees_json, projects_json, docs_json, tools_json, accepts_json";

pub fn list(conn: &Connection) -> Result<Vec<Agent>, String> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM agents ORDER BY name COLLATE NOCASE")).map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], row_to_agent).map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

pub fn get(conn: &Connection, id: &str) -> Result<Agent, String> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM agents WHERE id = ?1"), params![id], row_to_agent)
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("no agent with id {id}"))
}

pub fn by_slug(conn: &Connection, slug: &str) -> Result<Option<Agent>, String> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM agents WHERE slug = ?1"), params![slug], row_to_agent)
        .optional()
        .map_err(|e| e.to_string())
}

/// Creates or updates one agent.
pub fn save(conn: &Connection, input: AgentInput) -> Result<Agent, String> {
    validate(&input)?;
    if let Some(other) = by_slug(conn, &input.slug)? {
        if Some(&other.id) != input.id.as_ref() {
            return Err(format!("another agent ('{}') is already called '{}' in the console", other.name, input.slug));
        }
    }
    let now = chrono::Utc::now().to_rfc3339();
    let skills = serde_json::to_string(&input.skills).map_err(|e| e.to_string())?;
    let dirs = serde_json::to_string(&input.dirs).map_err(|e| e.to_string())?;
    let domains = serde_json::to_string(&sandbox::validate_domains(&input.domains, &[])?).map_err(|e| e.to_string())?;
    let (model, effort) = (clean(input.model), clean(input.effort));
    let account_id = clean(input.account_id);
    // One chief per user (spec 12). It has no cards: no heartbeat over them.
    let chief = input.kind == KIND_CHIEF;
    if chief {
        if let Some(other) = list(conn)?.into_iter().find(|a| a.is_chief() && Some(&a.id) != input.id.as_ref()) {
            return Err(format!("'{}' is already your chief: there's one", other.name));
        }
    } else if let Some(id) = &input.id {
        if cards_of_chief_guard(conn, id)? {
            // A chief becoming a worker keeps nothing of the chief: its
            // undecided proposals go stale.
            let _ = conn.execute("UPDATE chief_proposals SET state = 'stale', note = 'no longer a chief' WHERE chief_id = ?1 AND state = 'proposed'", params![id]);
        }
    }
    let heartbeat = if chief { 0 } else { input.heartbeat_minutes };
    let sees = if chief { input.sees.as_ref().map(|s| serde_json::to_string(s)).transpose().map_err(|e| e.to_string())? } else { None };
    let listed = |l: &Option<Vec<String>>| -> Result<Option<String>, String> {
        l.as_ref().filter(|l| !l.is_empty()).map(serde_json::to_string).transpose().map_err(|e| e.to_string())
    };
    let (projects, docs) = (listed(&input.projects)?, listed(&input.docs)?);
    let tools = serde_json::to_string(&toolbox::clean_levels(&input.tools)).map_err(|e| e.to_string())?;
    let accepts = serde_json::to_string(&input.accepts.clone().clean()).map_err(|e| e.to_string())?;
    let id = match input.id {
        Some(id) => {
            let changed = conn
                .execute(
                    "UPDATE agents SET slug = ?2, name = ?3, color = ?4, account_id = ?5, model = ?6, effort = ?7, role_prompt = ?8,
                     skills_json = ?9, dirs_json = ?10, max_parallel = ?11, updated_at = ?12, domains_json = ?13, remote_control = ?14, heartbeat_minutes = ?15, kind = ?16, sees_json = ?17, projects_json = ?18, docs_json = ?19, tools_json = ?20, accepts_json = ?21 WHERE id = ?1",
                    params![id, input.slug, input.name.trim(), input.color, account_id, model, effort, input.role_prompt, skills, dirs, input.max_parallel, now, domains, input.remote_control, heartbeat, input.kind, sees, projects, docs, tools, accepts],
                )
                .map_err(|e| e.to_string())?;
            if changed == 0 {
                return Err(format!("no agent with id {id}"));
            }
            id
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            conn.execute(
                &format!("INSERT INTO agents ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)"),
                params![id, input.slug, input.name.trim(), input.color, account_id, model, effort, input.role_prompt, skills, dirs, input.max_parallel, now, domains, input.remote_control, heartbeat, input.kind, sees, projects, docs, tools, accepts],
            )
            .map_err(|e| e.to_string())?;
            id
        }
    };
    get(conn, &id)
}

/// Whether the agent `id` is a chief now (and so may have proposals).
fn cards_of_chief_guard(conn: &Connection, id: &str) -> Result<bool, String> {
    Ok(get(conn, id).map(|a| a.is_chief()).unwrap_or(false))
}

pub fn delete(conn: &Connection, id: &str) -> Result<(), String> {
    conn.execute("DELETE FROM agents WHERE id = ?1", params![id]).map_err(|e| e.to_string())?;
    Ok(())
}

/// What a terminal needs to know about the agent it runs, resolved once at
/// open time.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentLaunch {
    pub agent: Agent,
    /// Plan mode: the agent reads and proposes, and edits nothing. The default
    /// whenever the caller doesn't say otherwise.
    pub read_only: bool,
    /// The board card it works (`cards`), when opened from one.
    pub card: Option<CardTag>,
    /// The project whose desk this is (`desk`, spec 5): hands out and follows
    /// the cards, and edits nothing.
    pub desk: Option<String>,
    /// Spec 11: a card sent here by its main machine. Its memory comes ready
    /// made and nothing about it is read from this machine's database.
    pub remote: Option<RemoteLaunch>,
}

/// What the main machine sends with a card that runs here (spec 11).
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteLaunch {
    pub link: mcp::MainLink,
    /// The memory the main machine composed (`recall::compose`).
    pub memory: String,
}

/// The card a terminal works: its id, and the task key the chip shows.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CardTag {
    pub id: String,
    pub key: String,
}

/// What every agent is told about the walls it runs in (spec 1).
pub const AGENT_RULES: &str = "Your shell commands run in a sandbox: they reach package registries only, never the git remote, and no forge credential is available. So:

- Fetch, push and open merge requests with the `hangar` MCP tools: `git_fetch`, `git_push`, `open_merge_request`. Plain `git push`, `glab` and `gh` won't work; don't try to get around it.
- `git_push` refuses protected branches (the default branch, main, dev, release/*…), branches someone else pushed, and anything that needs a force push. Work on a branch of your own.
- Nothing lets you approve, and you never merge by yourself: people review and merge. Working a board card, you may ask Hangar to merge your own merge request where the project allows it.
- Once your merge request is open, `merge_check` tells what it still needs by the project's policy (approvals, threads, pipeline…). It only reads.
- When review comments arrive, Hangar tells you. Fix them, run the tests, push with `git_push`, then answer each thread with `mr_reply`, passing the commit. If a comment is a question for the user, or a decision that isn't yours, ask the user instead of guessing. Your task stays in review meanwhile: don't move it.
";

/// What an agent working a board card is told on top (spec 4).
pub const CARD_RULES: &str = "## Your card

You were given a task from the project's board. Its brief is in `.hangar/task-<key>.md` in your worktree.

- Start with a plan and wait for the user's yes.
- Move your task with `task_status`: `in_progress` when you start editing, `paused` when you're stuck or waiting for an answer from the user, `in_progress` again when you resume. When you open the merge request with `open_merge_request`, Hangar moves it to in review for you.
- Only your own task moves, and only along those steps. Never touch another task, its parent, or anything else in the tracker.
- If Hangar tells you your task was moved outside Hangar and isn't in progress, stop working on it.
- When you need a decision from the user, ask it with `AskUserQuestion` rather than leaving a question at the end of your turn: Hangar delivers it to the user and moves your task to paused while you wait, and back when they answer. Don't move it yourself for that.
- When `merge_check` is all ok and no thread waits for you, you may ask Hangar to merge with `merge_request_merge`. Hangar decides: it merges only where the project allows it, and otherwise says what is missing — then don't insist; wait for what's missing or tell the user.
";

/// What an agent's desk is told (spec 5).
pub const DESK_RULES: &str = "## Your desk

This session is your desk for this project: where the user hands you work and asks how it goes. You don't program here: you can't edit files, push or move tasks. Each task you work runs in its own card session, with its own worktree and branch.

- `board` lists the tasks assigned to the user in this project; `cards` lists your cards, with their state, queue place, tracker status, pending question and last message.
- `give_cards` turns tasks into your cards (they queue by your \"in parallel\" limit and start in plan mode); `tell_card` writes to a card's session as if the user had; `pause_card` and `resume_card` stop and resume one.
- Questions a card asks go to the user, who answers them: tell the user about them, never answer them yourself.
- When asked how something goes, answer from `cards` (state and last message) instead of guessing.
- Tasks often depend on others. Before giving several, look at `dependencies`; when one needs another first (it uses its table, its endpoint…), say so with `propose_dependency`. Only the user approves an agent's dependency, with ✅/❌ (the chat or Hangar) — never take a «yes» in this conversation as an approval; the tracker's own arrows are already approved. A card that waits on one starts by itself when its dependency allows it, stacked on its branch or from the base.
";

/// The chip a terminal carries: enough to draw it and to find the profile.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentBadge {
    pub id: String,
    pub name: String,
    pub color: String,
    pub read_only: bool,
    pub card: Option<CardTag>,
    /// A desk's terminal (spec 5).
    pub desk: bool,
    /// The chief's session (spec 12). Not reopened on restart: its panel
    /// reopens it with its conversation.
    #[serde(default)]
    pub chief: bool,
    /// Spec 11: a card of another machine's agent. Not reopened on restart
    /// (its agent isn't in this database, and it must never come back
    /// without its walls); its main machine resumes it.
    #[serde(default)]
    pub remote: bool,
}

impl AgentLaunch {
    pub fn badge(&self) -> AgentBadge {
        AgentBadge {
            id: self.agent.id.clone(),
            name: self.agent.name.clone(),
            color: self.agent.color.clone(),
            read_only: self.read_only,
            card: self.card.clone(),
            desk: self.desk.is_some(),
            chief: self.agent.is_chief(),
            remote: self.remote.is_some(),
        }
    }

    /// The account it runs under, or why it can't open.
    pub fn account_id(&self) -> Result<String, String> {
        self.agent
            .account_id
            .clone()
            .ok_or_else(|| format!("'{}' has no account any more — choose one in its profile before opening it", self.agent.name))
    }

    /// The extra Claude Code flags: model, effort and the session's name.
    pub fn cli_args(&self, place: &str) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(model) = &self.agent.model {
            args.extend(["--model".to_string(), model.clone()]);
        }
        if let Some(effort) = &self.agent.effort {
            args.extend(["--effort".to_string(), effort.clone()]);
        }
        // «Dev TMS · CU-102», «Dev TMS · Desk»: how it reads in `/resume` and
        // in the Claude app.
        let place = match (&self.card, &self.desk) {
            (Some(card), _) => card.key.clone(),
            (None, Some(_)) => "Desk".to_string(),
            _ if self.agent.is_chief() => "Jefe".to_string(),
            _ => place.to_string(),
        };
        let name = format!("{} · {place}", self.agent.name);
        args.extend(["--name".to_string(), name.clone()]);
        if self.agent.remote_control {
            args.extend(["--remote-control".to_string(), name]);
        }
        // Only the servers Hangar hands it: the account's own connectors
        // (ClickUp, the forge, the wiki…) could write where the agent must not.
        args.push("--strict-mcp-config".to_string());
        args
    }

    /// The agent's section of the system prompt: how its walls work, then
    /// its role when it has one. Always present: without the first part the
    /// agent spends turns finding out why `git push` fails.
    pub fn role_section(&self) -> Option<String> {
        // The chief works no code: the walls of git don't concern it.
        let walls = if self.agent.is_chief() { "Your shell commands run in a sandbox, and you can't edit files." } else { AGENT_RULES };
        let mut text = format!("# You are a Hangar agent: {}\n\n{walls}", self.agent.name);
        let role = self.agent.role_prompt.trim();
        if !role.is_empty() {
            text.push_str(&format!("\n## Your role\n\nYou are the user's agent \"{}\". {role}\n", self.agent.name));
        }
        if self.card.is_some() {
            text.push_str(&format!("\n{CARD_RULES}"));
        }
        if self.desk.is_some() {
            text.push_str(&format!("\n{DESK_RULES}"));
        }
        if self.agent.is_chief() {
            text.push_str(&format!("\n{}", chief::CHIEF_RULES));
        }
        if let Some(tools) = toolbox::rules(&self.agent) {
            text.push_str(&format!("\n{tools}"));
        }
        Some(text)
    }
}

#[cfg(test)]
pub(crate) use tests::input as tests_input;

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE accounts (id TEXT PRIMARY KEY); INSERT INTO accounts VALUES ('acc1');").unwrap();
        conn.execute_batch(crate::db::AGENTS_DDL).unwrap();
        conn
    }

    pub(crate) fn input(slug: &str) -> AgentInput {
        AgentInput {
            id: None,
            slug: slug.to_string(),
            name: "Dev TMS".to_string(),
            color: "#2dd4bf".to_string(),
            account_id: Some("acc1".to_string()),
            model: Some("opus".to_string()),
            effort: None,
            role_prompt: "Implement tasks.".to_string(),
            skills: vec!["archify".to_string()],
            dirs: vec![],
            max_parallel: 3,
            domains: vec![],
            remote_control: false,
            heartbeat_minutes: 10,
            kind: default_kind(),
            sees: None,
            projects: None,
            docs: None,
            tools: Default::default(),
            accepts: Default::default(),
        }
    }

    #[test]
    fn slugs_are_console_words() {
        assert!(valid_slug("dev-tms"));
        assert!(valid_slug("r2"));
        assert!(!valid_slug(""));
        assert!(!valid_slug("-dev"));
        assert!(!valid_slug("dev-"));
        assert!(!valid_slug("Dev"));
        assert!(!valid_slug("dev tms"));
        assert!(!valid_slug(&"a".repeat(41)));
    }

    #[test]
    fn saves_updates_and_keeps_slugs_unique() {
        let conn = conn();
        let a = save(&conn, input("dev-tms")).unwrap();
        assert_eq!(a.skills, vec!["archify"]);
        assert!(save(&conn, input("dev-tms")).unwrap_err().contains("already called"));
        let mut edit = input("dev-tms");
        edit.id = Some(a.id.clone());
        edit.name = "Dev".to_string();
        assert_eq!(save(&conn, edit).unwrap().name, "Dev");
        assert_eq!(by_slug(&conn, "dev-tms").unwrap().unwrap().id, a.id);
        delete(&conn, &a.id).unwrap();
        assert!(list(&conn).unwrap().is_empty());
    }

    #[test]
    fn refuses_values_that_would_break_the_command_line() {
        let conn = conn();
        let mut bad = input("x");
        bad.model = Some("opus; rm -rf ~".to_string());
        assert!(save(&conn, bad).is_err());
        let mut parallel = input("y");
        parallel.max_parallel = 0;
        assert!(save(&conn, parallel).is_err());
    }

    #[test]
    fn launch_flags_and_role() {
        let conn = conn();
        let agent = save(&conn, input("dev-tms")).unwrap();
        let launch = AgentLaunch { agent, read_only: true, card: None, desk: None, remote: None };
        assert_eq!(launch.cli_args("tms-server"), vec!["--model", "opus", "--name", "Dev TMS · tms-server", "--strict-mcp-config"]);
        let section = launch.role_section().unwrap();
        assert!(section.contains("Implement tasks.") && section.contains("git_push"));
        let mut no_role = launch.clone();
        no_role.agent.role_prompt = "  ".to_string();
        let rules_only = no_role.role_section().unwrap();
        assert!(rules_only.contains("git_push") && !rules_only.contains("Your role"));
        let mut orphan = launch;
        orphan.agent.account_id = None;
        assert!(orphan.account_id().unwrap_err().contains("no account"));
    }

    /// Spec 10: with Remote Control on, a card and a desk show in the Claude
    /// app as «<agent> · <task>» and «<agent> · Desk». The question hook is in
    /// the terminal's settings either way (`mcp::hooks` takes only the port),
    /// so the two live in the same session.
    #[test]
    fn remote_control_names_cards_and_desks_and_keeps_the_question_hook() {
        let conn = conn();
        let mut agent = save(&conn, input("dev-tms")).unwrap();
        agent.remote_control = true;
        let card = AgentLaunch { agent: agent.clone(), read_only: true, card: Some(CardTag { id: "c1".into(), key: "CU-102".into() }), desk: None, remote: None };
        let args = card.cli_args("tms-server");
        let at = args.iter().position(|a| a == "--remote-control").expect("remote control on");
        assert_eq!(args[at + 1], "Dev TMS · CU-102");
        assert!(args.windows(2).any(|w| w[0] == "--name" && w[1] == "Dev TMS · CU-102"));
        let desk = AgentLaunch { agent, read_only: true, card: None, desk: Some("p1".into()), remote: None };
        let args = desk.cli_args("tms-server");
        assert_eq!(args[args.iter().position(|a| a == "--remote-control").unwrap() + 1], "Dev TMS · Desk");
        let hooks = mcp::hooks(4242);
        assert_eq!(hooks["PreToolUse"][0]["matcher"], "AskUserQuestion");
    }
}
