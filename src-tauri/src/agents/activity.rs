//! What each agent is doing, for the accordion on the Agents screen: its open
//! sessions, their state, what they are doing now, what they spent and what
//! they did last.
//!
//! **Nothing here asks a model anything.** State and the "now" line come from
//! the terminal (`terminal-state` and the title Claude Code sets); tokens,
//! context and recent actions from the transcript the CLI already writes.
//! Status summaries made by a model cost quota on every refresh — looking at
//! this panel must be free.

use crate::terminals::{TargetKind, TerminalState};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Manager, Runtime};

/// How many recent actions a session keeps for the third level.
const RECENT_ACTIONS: usize = 8;
/// The longest a quoted command or question gets before it is cut.
const DETAIL_MAX: usize = 160;

/// One thing the agent did, from a `tool_use` in its transcript.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    pub at: Option<String>,
    /// `read`, `edit`, `run`, `search`, `web`, `agent` or `other` — the UI
    /// words them.
    pub kind: String,
    pub tool: String,
    pub detail: String,
}

/// What the transcript says about one session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TranscriptFacts {
    /// New tokens this session produced or sent: input, output and cache
    /// writes. Cache *reads* are left out — they are the same context read
    /// again each turn and would make every number look enormous.
    pub tokens: i64,
    /// The last turn's whole prompt (input + cache read + cache write): how
    /// full the context window is.
    pub context_tokens: i64,
    pub model: Option<String>,
    pub started_at: Option<String>,
    pub recent: VecDeque<Action>,
    /// The last thing the agent said, for "it is asking you…".
    pub last_text: Option<String>,
}

/// Incremental reader state per transcript: a `.jsonl` only grows, so each
/// refresh reads the new bytes only.
#[derive(Default)]
struct Tail {
    offset: u64,
    partial: String,
    seen: HashSet<String>,
    facts: TranscriptFacts,
}

static TAILS: Mutex<BTreeMap<PathBuf, Tail>> = Mutex::new(BTreeMap::new());

fn cut(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= DETAIL_MAX {
        one_line
    } else {
        format!("{}…", one_line.chars().take(DETAIL_MAX).collect::<String>())
    }
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string())
}

/// One `tool_use` item as an action.
pub fn describe(item: &Value, at: Option<String>) -> Action {
    let tool = item.get("name").and_then(Value::as_str).unwrap_or("").to_string();
    let input = item.get("input").cloned().unwrap_or(Value::Null);
    let field = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_string);
    let (kind, detail) = match tool.as_str() {
        "Read" | "NotebookRead" => ("read", field("file_path").map(|p| file_name(&p)).unwrap_or_default()),
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => ("edit", field("file_path").or_else(|| field("notebook_path")).map(|p| file_name(&p)).unwrap_or_default()),
        // Claude Code writes a one-line description for each command; it reads
        // better than a heredoc cut at 160 characters.
        "Bash" => ("run", field("description").or_else(|| field("command")).map(|c| cut(&c)).unwrap_or_default()),
        "Grep" | "Glob" | "LSP" => ("search", field("pattern").or_else(|| field("query")).map(|p| cut(&p)).unwrap_or_default()),
        "WebFetch" | "WebSearch" => ("web", field("url").or_else(|| field("query")).map(|p| cut(&p)).unwrap_or_default()),
        "Agent" | "Task" => ("agent", field("description").map(|d| cut(&d)).unwrap_or_default()),
        _ => ("other", String::new()),
    };
    Action { at, kind: kind.to_string(), tool, detail }
}

fn usage_number(usage: &Value, key: &str) -> i64 {
    usage.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// Folds complete transcript lines into `facts`. Pure, so it is tested on
/// text rather than on files.
pub fn fold_lines(text: &str, seen: &mut HashSet<String>, facts: &mut TranscriptFacts) {
    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else { continue };
        let at = entry.get("timestamp").and_then(Value::as_str).map(str::to_string);
        if facts.started_at.is_none() {
            facts.started_at = at.clone();
        }
        if entry.get("type").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(message) = entry.get("message") else { continue };
        if let Some(model) = message.get("model").and_then(Value::as_str) {
            facts.model = Some(model.to_string());
        }
        // One message is written as several lines, one per content block, each
        // repeating its usage: count it once.
        let id = message.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        if let Some(usage) = message.get("usage") {
            if id.is_empty() || seen.insert(id.clone()) {
                let input = usage_number(usage, "input_tokens");
                let output = usage_number(usage, "output_tokens");
                let read = usage_number(usage, "cache_read_input_tokens");
                let write = usage_number(usage, "cache_creation_input_tokens");
                facts.tokens += input + output + write;
                facts.context_tokens = input + read + write;
            }
        }
        for item in message.get("content").and_then(Value::as_array).into_iter().flatten() {
            match item.get("type").and_then(Value::as_str) {
                Some("tool_use") => {
                    facts.recent.push_back(describe(item, at.clone()));
                    while facts.recent.len() > RECENT_ACTIONS {
                        facts.recent.pop_front();
                    }
                }
                Some("text") => {
                    if let Some(text) = item.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
                        facts.last_text = Some(cut(text.trim().lines().last().unwrap_or(text)));
                    }
                }
                _ => {}
            }
        }
    }
}

/// Reads what is new in one transcript and returns the running facts.
fn transcript_facts(path: &Path) -> TranscriptFacts {
    let Ok(mut tails) = TAILS.lock() else { return TranscriptFacts::default() };
    let tail = tails.entry(path.to_path_buf()).or_default();
    let Ok(mut file) = std::fs::File::open(path) else { return tail.facts.clone() };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    // Replaced (a transfer between accounts does that): start over.
    if len < tail.offset {
        *tail = Tail::default();
    }
    if len > tail.offset && file.seek(SeekFrom::Start(tail.offset)).is_ok() {
        let mut fresh = String::new();
        if file.read_to_string(&mut fresh).is_ok() {
            tail.offset = len;
            let text = std::mem::take(&mut tail.partial) + &fresh;
            // The last line may still be half-written: keep it for next time.
            let (complete, rest) = match text.rfind('\n') {
                Some(i) => (&text[..=i], &text[i + 1..]),
                None => ("", text.as_str()),
            };
            tail.partial = rest.to_string();
            let complete = complete.to_string();
            let Tail { seen, facts, .. } = tail;
            fold_lines(&complete, seen, facts);
        }
    }
    tail.facts.clone()
}

/// The context window a session works with, for the "context used" share.
///
/// The transcript names the model without saying which window it runs with
/// (`claude-opus-5-5`, not `opus[1m]`), so a prompt already past 200k tokens
/// is the evidence: it can only be the 1M window.
pub fn context_window(model: Option<&str>, context_tokens: i64) -> i64 {
    match model {
        Some(m) if m.contains("[1m]") => 1_000_000,
        _ if context_tokens > 200_000 => 1_000_000,
        _ => 200_000,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionActivity {
    pub terminal_id: String,
    pub title: String,
    pub cwd: String,
    /// `worktree`, `project` or `directory`: where it works.
    pub place: String,
    pub read_only: bool,
    pub state: TerminalState,
    /// What Claude Code says it is doing (the terminal title).
    pub now: Option<String>,
    pub started_at: Option<String>,
    pub tokens: i64,
    pub context_tokens: i64,
    pub context_pct: f64,
    pub recent: Vec<Action>,
    /// When it waits on you: the last thing it said.
    pub question: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentActivity {
    pub agent_id: String,
    pub sessions: Vec<SessionActivity>,
}

/// Every agent with its open sessions; agents with none come back empty, so
/// the panel can show them as idle.
pub fn snapshot<R: Runtime>(app: &AppHandle<R>) -> Result<Vec<AgentActivity>, String> {
    let (agents, config_dirs) = {
        let db = app.state::<crate::db::DbConnection>();
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        let agents = super::list(&conn)?;
        let mut dirs: BTreeMap<String, String> = BTreeMap::new();
        let mut stmt = conn.prepare("SELECT id, config_dir_path FROM accounts").map_err(|e| e.to_string())?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(|e| e.to_string())?.flatten() {
            dirs.insert(row.0, row.1);
        }
        (agents, dirs)
    };
    let terminals = crate::terminals::agent_terminal_snapshots(app);
    Ok(agents
        .into_iter()
        .map(|agent| {
            let mut sessions: Vec<SessionActivity> = terminals
                .iter()
                .filter(|(info, _, _)| info.agent.as_ref().is_some_and(|a| a.id == agent.id))
                .map(|(info, state, title)| {
                    let facts = match (info.account_id.as_ref().and_then(|id| config_dirs.get(id)), info.session_uuid.as_deref()) {
                        (Some(dir), Some(uuid)) => crate::handoff::find_transcript(dir, uuid).map(|p| transcript_facts(&p)).unwrap_or_default(),
                        _ => TranscriptFacts::default(),
                    };
                    let window = context_window(agent.model.as_deref().or(facts.model.as_deref()), facts.context_tokens);
                    SessionActivity {
                        terminal_id: info.id.clone(),
                        title: info.display_name.clone().unwrap_or_else(|| info.title.clone()),
                        cwd: info.cwd.clone(),
                        place: match info.kind {
                            TargetKind::Session => "worktree",
                            TargetKind::Project => "project",
                            TargetKind::Directory => "directory",
                        }
                        .to_string(),
                        read_only: info.agent.as_ref().is_some_and(|a| a.read_only),
                        state: *state,
                        now: title.clone(),
                        started_at: facts.started_at.clone(),
                        tokens: facts.tokens,
                        context_tokens: facts.context_tokens,
                        context_pct: (facts.context_tokens as f64 / window as f64 * 100.0).min(100.0),
                        recent: facts.recent.iter().rev().cloned().collect(),
                        question: (*state == TerminalState::Waiting).then(|| facts.last_text.clone()).flatten(),
                    }
                })
                .collect();
            // Whoever waits on you first, then whoever works.
            let rank = |s: &SessionActivity| match s.state {
                TerminalState::Waiting => 0,
                TerminalState::Working => 1,
                TerminalState::Idle => 2,
                TerminalState::Exited => 3,
            };
            sessions.sort_by_key(rank);
            AgentActivity { agent_id: agent.id, sessions }
        })
        .collect())
}

#[tauri::command]
pub async fn agents_activity<R: Runtime>(app: AppHandle<R>) -> Result<Vec<AgentActivity>, String> {
    crate::blocking::run_blocking(move || snapshot(&app)).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRANSCRIPT: &str = r#"{"type":"user","timestamp":"2026-12-22T10:00:00Z","message":{"role":"user","content":"hola"}}
{"type":"assistant","timestamp":"2026-12-22T10:00:05Z","message":{"id":"m1","model":"claude-sonnet-5-6","usage":{"input_tokens":10,"output_tokens":20,"cache_read_input_tokens":1000,"cache_creation_input_tokens":300},"content":[{"type":"text","text":"Voy a mirar el servicio."}]}}
{"type":"assistant","timestamp":"2026-12-22T10:00:05Z","message":{"id":"m1","model":"claude-sonnet-5-6","usage":{"input_tokens":10,"output_tokens":20,"cache_read_input_tokens":1000,"cache_creation_input_tokens":300},"content":[{"type":"tool_use","name":"Read","input":{"file_path":"/repo/src/route.service.ts"}}]}}
{"type":"assistant","timestamp":"2026-12-22T10:01:00Z","message":{"id":"m2","usage":{"input_tokens":5,"output_tokens":7,"cache_read_input_tokens":1300,"cache_creation_input_tokens":50},"content":[{"type":"tool_use","name":"Bash","input":{"command":"pnpm test route"}},{"type":"text","text":"¿El servicio nuevo va en api/ o en core/?"}]}}
"#;

    #[test]
    fn folds_tokens_once_per_message_and_keeps_actions() {
        let mut seen = HashSet::new();
        let mut facts = TranscriptFacts::default();
        fold_lines(TRANSCRIPT, &mut seen, &mut facts);
        // m1 counted once (10+20+300), then m2 (5+7+50).
        assert_eq!(facts.tokens, 330 + 62);
        assert_eq!(facts.context_tokens, 5 + 1300 + 50);
        assert_eq!(facts.started_at.as_deref(), Some("2026-12-22T10:00:00Z"));
        assert_eq!(facts.model.as_deref(), Some("claude-sonnet-5-6"));
        let kinds: Vec<_> = facts.recent.iter().map(|a| (a.kind.as_str(), a.detail.as_str())).collect();
        assert_eq!(kinds, vec![("read", "route.service.ts"), ("run", "pnpm test route")]);
        assert_eq!(facts.last_text.as_deref(), Some("¿El servicio nuevo va en api/ o en core/?"));
    }

    #[test]
    fn reads_only_new_bytes_and_waits_for_whole_lines() {
        let dir = std::env::temp_dir().join(format!("hangar-activity-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.jsonl");
        let (first, second) = TRANSCRIPT.split_at(TRANSCRIPT.find("{\"type\":\"assistant\",\"timestamp\":\"2026-12-22T10:01:00Z\"").unwrap() + 30);
        std::fs::write(&path, first).unwrap();
        let partial = transcript_facts(&path);
        assert_eq!(partial.tokens, 330, "the half-written line waits");
        std::fs::write(&path, format!("{first}{second}")).unwrap();
        assert_eq!(transcript_facts(&path).tokens, 392);
    }

    /// Reads a real transcript named by `HANGAR_TRANSCRIPT` and prints what the
    /// panel would show. `cargo test real_transcript -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_transcript() {
        let Ok(path) = std::env::var("HANGAR_TRANSCRIPT") else { return };
        let facts = transcript_facts(Path::new(&path));
        println!("tokens {} · context {} ({:.0} %) · model {:?} · since {:?}", facts.tokens, facts.context_tokens, facts.context_tokens as f64 / context_window(facts.model.as_deref(), facts.context_tokens) as f64 * 100.0, facts.model, facts.started_at);
        for a in &facts.recent {
            println!("  {:?} {} {} {}", a.at, a.kind, a.tool, a.detail);
        }
        println!("last text: {:?}", facts.last_text);
    }

    #[test]
    fn describes_tools_and_cuts_long_commands() {
        let long = format!(r#"{{"name":"Bash","input":{{"command":"{}"}}}}"#, "x".repeat(400));
        let action = describe(&serde_json::from_str(&long).unwrap(), None);
        assert_eq!(action.kind, "run");
        assert!(action.detail.chars().count() <= DETAIL_MAX + 1);
        let other = describe(&serde_json::json!({"name": "TodoWrite", "input": {}}), None);
        assert_eq!(other.kind, "other");
        assert_eq!(context_window(Some("opus[1m]"), 10), 1_000_000);
        assert_eq!(context_window(Some("claude-opus-5-5"), 359_780), 1_000_000);
        assert_eq!(context_window(Some("claude-sonnet-5-6"), 50_000), 200_000);
        let described = describe(&serde_json::json!({"name": "Bash", "input": {"command": "cargo test", "description": "Run the tests"}}), None);
        assert_eq!(described.detail, "Run the tests");
    }
}
