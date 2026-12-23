//! Hangar's own MCP server for agents: the few things an agent may do outside
//! its sandbox, each with its limit inside.
//!
//! - `git_fetch`: fetch from `origin`.
//! - `git_push`: push one of its branches (`git_tools`): never a protected
//!   one, never someone else's, never force.
//! - `open_merge_request`: open a merge or pull request for a branch it
//!   pushed. **There is no tool to merge or approve.**
//! - `remember` / `forget_note`: the agent's own notes (`super::memory`).
//! - `propose_decision`: a decision for the documentation, shown to the user
//!   in the notifications. Nothing is written to the documentation.
//! - `memory_status`: whether a document it loaded changed (`super::recall`).
//! - `docs_<source>_<tool>`: the reading tools of the project's docs servers,
//!   forwarded with a token that stays in Hangar (`super::docs`).
//!
//! It runs inside Hangar, over HTTP on `127.0.0.1` with a port picked at
//! start. Every agent terminal gets a token of its own in `HANGAR_MCP_TOKEN`;
//! its `--mcp-config` names the variable in the `Authorization` header (the
//! `${VAR}` expansion `crate::agent_mcp` already relies on), and the token says
//! which agent, terminal and directory a call belongs to. The variable is
//! removed from the agent's commands by its sandbox, and the sandbox has no
//! route to localhost either: only Claude Code itself can call.
//!
//! Plain JSON-RPC over HTTP POST (MCP's streamable HTTP transport, answering
//! with `application/json`, never a stream): `initialize`, `tools/list`,
//! `tools/call`, `ping`.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// The name the agent sees the server under: its tools are `mcp__hangar__*`.
pub const SERVER_NAME: &str = "hangar";

/// Claude Code permission rules for all of Hangar's own tools (its server
/// and the channel). Each tool keeps to the agent's profile by itself.
pub fn own_tools() -> Vec<String> {
    vec![format!("mcp__{SERVER_NAME}"), format!("mcp__{}", super::channel::NAME)]
}
/// The variable carrying a terminal's token.
pub const TOKEN_ENV: &str = "HANGAR_MCP_TOKEN";
/// The largest request accepted. Tool arguments are a title and a body.
const MAX_BODY: usize = 1024 * 1024;
const PROTOCOL_VERSION: &str = "2025-06-18";

/// What one token may act on.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Grant {
    pub agent_id: String,
    pub agent_name: String,
    pub terminal_id: String,
    pub cwd: PathBuf,
    pub project_id: Option<String>,
    /// The board card the terminal works (`super::cards`): `task_status` and
    /// the move to "in review" act on its task only.
    pub card_id: Option<String>,
    /// The project whose desk this terminal is (`super::desk`): it gets the
    /// desk tools and none of the git or tracker ones.
    pub desk: Option<String>,
    /// The chief's session (spec 12): its own tools and memory, nothing of
    /// cards, git, the forge or the desk.
    pub chief: bool,
    /// Spec 11, on the main machine: Hangar acts here for a card that runs on
    /// this other machine of the account (`super::remote`).
    pub for_machine: Option<String>,
    /// Spec 11, on the other machine: the main machine this terminal answers
    /// to, and the rules it sent. Only the git tools run here; everything else
    /// is asked of the main machine.
    pub main: Option<MainLink>,
}

/// The main machine a terminal on another machine answers to (spec 11).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MainLink {
    pub peer: String,
    /// The card's id on the main machine.
    pub card_id: Option<String>,
    /// The branches it may never push to, as the main machine knows them.
    pub protected: Vec<String>,
    pub default_branch: Option<String>,
    /// Pushed by a Hangar agent before, as the main machine knows it.
    pub owned: Vec<String>,
    /// The documentation tools' definitions; their calls go to the main
    /// machine, which has the tokens.
    pub docs: Vec<Value>,
}

/// The running server: its port and the live tokens.
pub struct HangarMcp {
    pub port: u16,
    grants: Mutex<HashMap<String, Grant>>,
    /// The docs tools last listed for each terminal, to forward its calls.
    docs: Mutex<HashMap<String, Vec<super::docs::DocTool>>>,
    /// When the prompt hook last checked each terminal's documents.
    notice_checked: Mutex<HashMap<String, std::time::Instant>>,
}

impl HangarMcp {
    fn grant_for(&self, token: &str) -> Option<Grant> {
        self.grants.lock().ok()?.get(token).cloned()
    }
}

/// Starts the server and manages it. A failure to bind is a log line: agents
/// then open without Hangar's tools (and can't push), not a broken app.
pub fn start<R: Runtime>(app: &AppHandle<R>) {
    let listener = match TcpListener::bind(("127.0.0.1", 0)) {
        Ok(l) => l,
        Err(e) => {
            log::error!("agents mcp: could not bind a local port — {e}");
            return;
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    app.manage(HangarMcp { port, grants: Mutex::new(HashMap::new()), docs: Mutex::new(HashMap::new()), notice_checked: Mutex::new(HashMap::new()) });
    log::info!("agents mcp: listening on 127.0.0.1:{port}");
    let app = app.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let app = app.clone();
            std::thread::spawn(move || {
                if let Err(e) = serve_connection(&app, stream) {
                    log::debug!("agents mcp: connection ended — {e}");
                }
            });
        }
    });
}

/// Mints a token for one terminal. `None` when the server isn't running.
pub fn grant<R: Runtime>(app: &AppHandle<R>, grant: Grant) -> Option<(String, u16)> {
    let server = app.try_state::<HangarMcp>()?;
    let token = format!("hmcp_{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    server.grants.lock().ok()?.insert(token.clone(), grant);
    Some((token, server.port))
}

/// Drops every token of a terminal that closed.
pub fn revoke_terminal<R: Runtime>(app: &AppHandle<R>, terminal_id: &str) {
    if let Some(server) = app.try_state::<HangarMcp>() {
        if let Ok(mut grants) = server.grants.lock() {
            grants.retain(|_, g| g.terminal_id != terminal_id);
        }
        if let Ok(mut docs) = server.docs.lock() {
            docs.remove(terminal_id);
        }
        if let Ok(mut checked) = server.notice_checked.lock() {
            checked.remove(terminal_id);
        }
    }
    super::channel::forget(terminal_id);
    let _ = with_conn(app, |c| {
        super::recall::forget_terminal(c, terminal_id);
        Ok(())
    });
}

/// The `--mcp-config` entry for the server.
pub fn config_entry(port: u16) -> Value {
    json!({
        "type": "http",
        "url": format!("http://127.0.0.1:{port}/mcp"),
        "headers": { "Authorization": format!("Bearer ${{{TOKEN_ENV}}}") },
    })
}

/// `base` (another `--mcp-config` file's JSON, or nothing) without the
/// servers named in `drop` and with Hangar's added. The docs servers are
/// dropped: the agent reaches them through Hangar, read-only.
pub fn merged_config(base: Option<&str>, port: u16, drop: &[String]) -> String {
    let mut doc: Value = base.and_then(|b| serde_json::from_str(b).ok()).unwrap_or_else(|| json!({ "mcpServers": {} }));
    if !doc.get("mcpServers").is_some_and(Value::is_object) {
        doc["mcpServers"] = json!({});
    }
    if let Some(servers) = doc["mcpServers"].as_object_mut() {
        for name in drop {
            servers.remove(name);
        }
    }
    doc["mcpServers"][SERVER_NAME] = config_entry(port);
    serde_json::to_string_pretty(&doc).unwrap_or_default()
}

/// The tools, as `tools/list` returns them.
pub fn tools() -> Value {
    json!([
        {
            "name": "git_fetch",
            "description": "Fetch from the repository's 'origin' remote. Your own `git fetch` can't reach the remote from your sandbox: use this instead.",
            "inputSchema": {
                "type": "object",
                "properties": { "branch": { "type": "string", "description": "Only this branch. Omit to fetch everything." } },
                "additionalProperties": false
            },
            "annotations": { "title": "Fetch from origin", "readOnlyHint": true, "openWorldHint": true }
        },
        {
            "name": "git_push",
            "description": "Push one of your branches to 'origin' (your own `git push` can't reach it). Commit first. Refused for protected branches (the default branch, main, dev, release/*…, and those the forge protects), for a branch that exists on the remote but wasn't pushed by a Hangar agent, and whenever it would need a force push: fetch and integrate instead.",
            "inputSchema": {
                "type": "object",
                "properties": { "branch": { "type": "string", "description": "The branch to push. Omit for the current branch." } },
                "additionalProperties": false
            },
            "annotations": { "title": "Push a branch", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true }
        },
        {
            "name": "open_merge_request",
            "description": "Open a merge request (GitLab) or pull request (GitHub) for the current branch, which you must have pushed with git_push. Uses the repository's template when you give no body. You cannot merge or approve: people do.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "body": { "type": "string", "description": "Markdown description. Omit to use the repository's template." },
                    "base": { "type": "string", "description": "Target branch. Omit for your card's own target (the card it is stacked on, or the base it was given), else the repository's default branch." }
                },
                "required": ["title"],
                "additionalProperties": false
            },
            "annotations": { "title": "Open a merge request", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true }
        },
        {
            "name": "merge_check",
            "description": "What your card's open merge request still needs before it could be merged, by the project's policy and the forge's own rules: approvals, threads, pipeline, conflicts, draft, labels. Read only. You can never merge or approve.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "title": "What the merge request still needs", "readOnlyHint": true, "openWorldHint": true }
        },
        {
            "name": "mr_threads",
            "description": "The threads of your card's open merge request, each with its id, where it is, who wrote last and whether it is pending (waiting for your answer), answered or resolved. Read only.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "title": "Merge request threads", "readOnlyHint": true, "openWorldHint": true }
        },
        {
            "name": "mr_reply",
            "description": "Answer one thread of your card's own merge request, after fixing and pushing: say what you did and pass the commit. Hangar adds a mark saying an agent wrote it and a link to the commit (it must be on your pushed branch), and resolves the thread when the project's policy says the agent does. It can't approve, merge, close or edit anything.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "thread": { "type": "string", "description": "The thread id, from mr_threads or the message that woke you." },
                    "body": { "type": "string", "description": "What you did, in a few lines (up to 4000 characters)." },
                    "commit": { "type": "string", "description": "The commit that fixes it, already pushed with git_push." }
                },
                "required": ["thread", "body"],
                "additionalProperties": false
            },
            "annotations": { "title": "Answer a thread", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true }
        },
        {
            "name": "remember",
            "description": "Save a short working note you'll need again: how to run something, a gotcha, a preference the user stated. It comes back in your instructions next time. Never use it to record something that contradicts the team's documentation, or a decision: propose those with propose_decision.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "The note, up to 1000 characters." },
                    "scope": { "type": "string", "enum": ["project", "general"], "description": "'project' (default): only in this project. 'general': everywhere." }
                },
                "required": ["text"],
                "additionalProperties": false
            },
            "annotations": { "title": "Save a note", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false }
        },
        {
            "name": "forget_note",
            "description": "Delete one of your notes, by the id shown in brackets in your memory (the first characters are enough).",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"],
                "additionalProperties": false
            },
            "annotations": { "title": "Forget a note", "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false }
        },
        {
            "name": "propose_decision",
            "description": "Propose a decision that should be recorded in the team's documentation. It is shown to the user with the text ready to paste; the user decides. Nothing is written to the documentation, and until it is there the decision does not exist for you.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "The decision, written as it should read in the documentation." },
                    "where": { "type": "string", "description": "Where it would go: the document and section." }
                },
                "required": ["text"],
                "additionalProperties": false
            },
            "annotations": { "title": "Propose a decision", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false }
        },
        {
            "name": "memory_status",
            "description": "Whether any document loaded into your memory at start changed since. Call it before starting a new piece of work.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "title": "Memory status", "readOnlyHint": true, "openWorldHint": true }
        }
    ])
}

/// `task_status`, listed only for a terminal that works a board card.
pub fn task_status_tool() -> Value {
    json!({
        "name": "task_status",
        "description": "Move the task of your board card in the project's tracker. Only these steps: to do → in_progress (when you start editing), in_progress → paused (stuck, or waiting for the user), in_review → paused, paused → in_progress. Hangar moves it to in review itself when you open the merge request. Refused for any other task, a parent task, or a task someone moved outside Hangar.",
        "inputSchema": {
            "type": "object",
            "properties": { "status": { "type": "string", "enum": ["in_progress", "paused", "in_review"] } },
            "required": ["status"],
            "additionalProperties": false
        },
        "annotations": { "title": "Move your task", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true }
    })
}

/// Card terminals only (spec 9): asks Hangar to merge the card's own merge
/// request. Hangar checks everything again and merges only when the project
/// allows it; the agent never merges by itself.
pub fn merge_request_merge_tool() -> Value {
    json!({
        "name": "merge_request_merge",
        "description": "Ask Hangar to merge your card's own merge request. Hangar reads it again and merges only if the project lets Hangar merge, the target's rule is «on conditions», the target doesn't publish a build and every condition holds; the merge is pinned to the head commit it read. Otherwise it says what is missing and nothing changes. Ask only when merge_check is all ok and no thread waits for you; if it answers that something is missing, don't insist. No arguments: always your own merge request.",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "annotations": { "title": "Ask Hangar to merge", "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true }
    })
}

/// One JSON-RPC message → its answer, or `None` for a notification. `tools`
/// is what this caller may see; the work is `call`, which returns the tool's
/// `result` or an error text — so the protocol is tested without git or a
/// database.
pub fn handle_rpc(req: &Value, tools: &Value, call: &mut dyn FnMut(&str, &Value) -> Result<Value, String>) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let id = id?; // notifications carry no id and get no answer
    let result = match method {
        "initialize" => {
            let version = req.pointer("/params/protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
                "instructions": "Hangar's tools for this agent. Your sandbox has no route to the remote: fetch, push and open merge requests through these tools. Nothing here merges or approves."
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools })),
        "tools/call" => {
            let name = req.pointer("/params/name").and_then(Value::as_str).unwrap_or("");
            let args = req.pointer("/params/arguments").cloned().unwrap_or_else(|| json!({}));
            if !tools.as_array().is_some_and(|t| t.iter().any(|tool| tool["name"] == name)) {
                Err((-32602, format!("unknown tool '{name}'")))
            } else {
                Ok(match call(name, &args) {
                    Ok(result) => result,
                    Err(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": true }),
                })
            }
        }
        _ => Err((-32601, format!("method '{method}' not found"))),
    };
    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    })
}

/// A parsed HTTP request: just what this server reads.
#[derive(Debug, Default, PartialEq)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub bearer: Option<String>,
    pub body: Vec<u8>,
}

/// Reads one request off a stream.
pub fn read_request(stream: &mut impl Read) -> Result<HttpRequest, String> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| e.to_string())?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let (mut length, mut bearer) = (0usize, None);
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).map_err(|e| e.to_string())? == 0 {
            break;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
            if name == "content-length" {
                length = value.parse().map_err(|_| "bad content-length".to_string())?;
            } else if name == "authorization" {
                bearer = value.strip_prefix("Bearer ").map(|t| t.trim().to_string());
            }
        }
    }
    if length > MAX_BODY {
        return Err("request too large".to_string());
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).map_err(|e| e.to_string())?;
    Ok(HttpRequest { method, path, bearer, body })
}

fn respond(stream: &mut TcpStream, status: &str, body: Option<&Value>) -> Result<(), String> {
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let content_type = if body.is_some() { "Content-Type: application/json\r\n" } else { "" };
    let head = format!("HTTP/1.1 {status}\r\n{content_type}Content-Length: {}\r\nConnection: close\r\n\r\n", payload.len());
    stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(payload.as_bytes())).map_err(|e| e.to_string())
}

fn serve_connection<R: Runtime>(app: &AppHandle<R>, mut stream: TcpStream) -> Result<(), String> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(30))).ok();
    let request = read_request(&mut stream)?;
    let path = request.path.split('?').next().unwrap_or_default().to_string();
    if !matches!(path.as_str(), "/mcp" | "/memory-notice" | "/ask" | "/asked" | "/turn-end" | "/permission" | "/channel/wait" | "/channel/reply" | "/channel/permission") {
        return respond(&mut stream, "404 Not Found", None);
    }
    if request.method != "POST" {
        // No server-to-client stream: everything is answered in the POST.
        return respond(&mut stream, "405 Method Not Allowed", None);
    }
    let server = app.try_state::<HangarMcp>().ok_or("server not managed")?;
    let Some(grant) = request.bearer.as_deref().and_then(|t| server.grant_for(t)) else {
        return respond(&mut stream, "401 Unauthorized", Some(&json!({ "error": "unknown or expired token: reopen the agent from Hangar" })));
    };
    // A card from another machine (spec 11): its hooks are its main
    // machine's business.
    if let (Some(link), true) = (grant.main.as_ref(), path != "/mcp") {
        let input: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        return match super::remote::hook_on_main(app, link, &path, &input) {
            super::remote::HookAnswer::Json(Some(output)) => respond(&mut stream, "200 OK", Some(&output)),
            super::remote::HookAnswer::Json(None) => respond(&mut stream, "200 OK", None),
            super::remote::HookAnswer::Text(text) => {
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", text.len());
                stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(text.as_bytes())).map_err(|e| e.to_string())
            }
        };
    }
    // Spec 14: the terminal's channel (`super::channel`).
    if path.starts_with("/channel/") {
        let input: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        if path == "/channel/wait" {
            stream.set_write_timeout(Some(std::time::Duration::from_secs(10))).ok();
        }
        let answer = super::channel::handle(app, &grant, &path, &input).unwrap_or(Value::Null);
        return respond(&mut stream, "200 OK", Some(&answer));
    }
    // The hooks of spec 5 (`hooks`): the body is the hook's own input.
    if matches!(path.as_str(), "/ask" | "/asked" | "/turn-end" | "/permission") {
        let input: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        return match path.as_str() {
            // Waits for the user's ✅/❌ (up to `channel::PERMISSION_WAIT`).
            "/permission" => match super::channel::permission_hook(app, &grant, &input, super::channel::PERMISSION_WAIT) {
                Some(output) => respond(&mut stream, "200 OK", Some(&output)),
                None => respond(&mut stream, "200 OK", None),
            },
            // Waits for the user's answer (up to `questions::WAIT`).
            "/ask" => match super::questions::ask(app, &grant, &input) {
                Some(output) => respond(&mut stream, "200 OK", Some(&output)),
                None => respond(&mut stream, "200 OK", None),
            },
            "/asked" => {
                super::questions::asked(app, &grant, &input);
                respond(&mut stream, "200 OK", None)
            }
            _ => {
                turn_ended(app, &grant, &input);
                respond(&mut stream, "200 OK", None)
            }
        };
    }
    if path == "/memory-notice" {
        let text = memory_notice(app, &server, &grant);
        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", text.len());
        return stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(text.as_bytes())).map_err(|e| e.to_string());
    }
    let message: Value = match serde_json::from_slice(&request.body) {
        Ok(v) => v,
        Err(e) => return respond(&mut stream, "400 Bad Request", Some(&json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } }))),
    };
    // The docs tools are asked of their servers only when the tool list is
    // wanted; a call reuses the last list.
    let messages: Vec<&Value> = match &message {
        Value::Array(batch) => batch.iter().collect(),
        single => vec![single],
    };
    let wants_list = messages.iter().any(|m| m.get("method").and_then(Value::as_str) == Some("tools/list"));
    // From another machine (spec 11) the docs are the main machine's: their
    // definitions came with the card, their calls go back there.
    let docs = if grant.main.is_some() { Vec::new() } else { docs_for(app, &server, &grant, wants_list) };
    let mut tools = listed_tools(&grant);
    if let Some(list) = tools.as_array_mut() {
        list.extend(docs.iter().map(|d| d.def.clone()));
        // Hangar's own features (spec 13): all listed, the profile decides
        // on each call, so turning a block on needs no new session.
        if grant.main.is_none() {
            list.extend(super::toolbox::all_defs());
        }
        if let Some(link) = &grant.main {
            list.extend(link.docs.iter().cloned());
        }
    }
    let mut call = |name: &str, args: &Value| match docs.iter().find(|d| d.exposed == name) {
        None if grant.main.is_some() && name.starts_with(super::remote::DOCS_PREFIX) => {
            let link = grant.main.as_ref().expect("checked");
            super::remote::call_main(app, link, name, json!({ "arguments": args })).map(|v| v.get("result").cloned().unwrap_or(Value::Null))
        }
        Some(doc) => {
            log::info!("agents mcp: {} reads {} through {name}", grant.agent_name, doc.url);
            crate::knowledge_sources::mcp::call_tool(&doc.url, doc.token.as_deref(), &doc.tool, args)
        }
        None => call_tool(app, &grant, name, args).map(|text| json!({ "content": [{ "type": "text", "text": text }], "isError": false })),
    };
    let answer = match &message {
        Value::Array(batch) => {
            let answers: Vec<Value> = batch.iter().filter_map(|m| handle_rpc(m, &tools, &mut call)).collect();
            (!answers.is_empty()).then_some(Value::Array(answers))
        }
        single => handle_rpc(single, &tools, &mut call),
    };
    match answer {
        Some(answer) => respond(&mut stream, "200 OK", Some(&answer)),
        None => respond(&mut stream, "202 Accepted", None),
    }
}

/// The tools a terminal sees, by what it is: a card, a desk, the chief.
/// The documentation servers' come on top.
pub(crate) fn listed_tools(grant: &Grant) -> Value {
    let mut tools = tools();
    if let Some(list) = tools.as_array_mut() {
        if grant.card_id.is_some() {
            list.push(task_status_tool());
            list.push(merge_request_merge_tool());
        }
        if grant.desk.is_some() {
            list.retain(|t| !t.get("name").and_then(Value::as_str).is_some_and(|n| super::desk::DENIED.contains(&n)));
            list.extend(super::desk::tool_defs());
        }
        if grant.chief {
            list.retain(|t| t.get("name").and_then(Value::as_str).is_some_and(|n| super::chief::KEEPS.contains(&n)));
            list.extend(super::chief::tool_defs());
        }
    }
    tools
}

/// The reading tools of the project's docs servers, listed again when
/// `refresh` (or never listed for this terminal).
fn docs_for<R: Runtime>(app: &AppHandle<R>, server: &HangarMcp, grant: &Grant, refresh: bool) -> Vec<super::docs::DocTool> {
    let cached = server.docs.lock().ok().and_then(|d| d.get(&grant.terminal_id).cloned());
    if let (false, Some(cached)) = (refresh, cached) {
        return cached;
    }
    let servers = match with_conn(app, |c| Ok(docs_servers_for(c, grant))) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let (tools, notes) = super::docs::read_tools(&servers, crate::knowledge_sources::mcp::list_tools);
    for note in notes {
        log::warn!("agents mcp: docs source left out for {} — {note}", grant.agent_name);
    }
    if let Ok(mut docs) = server.docs.lock() {
        docs.insert(grant.terminal_id.clone(), tools.clone());
    }
    tools
}

/// The docs servers a terminal reads: the ones its agent's profile chose, or
/// else its project's — and for the chief, which has no project, those of the
/// projects it splits work in.
pub(crate) fn docs_servers_for(conn: &Connection, grant: &Grant) -> Vec<crate::knowledge_sources::AgentServer> {
    let agent = super::get(conn, &grant.agent_id).ok();
    let chosen = agent.as_ref().and_then(|a| a.docs.clone()).filter(|d| !d.is_empty());
    let projects: Vec<String> = match (&grant.project_id, &agent) {
        (Some(p), _) => vec![p.clone()],
        (None, Some(a)) if grant.chief => super::chief::chief_projects(conn, a).unwrap_or_default().into_iter().map(|p| p.0).collect(),
        _ => Vec::new(),
    };
    if chosen.is_none() && projects.is_empty() && !grant.chief {
        return Vec::new();
    }
    crate::knowledge_sources::docs_servers(conn, chosen.as_deref(), &projects)
}

/// Spec 11: a documentation tool called by a card on another machine, served
/// here with this machine's tokens (they never travel). Its MCP result as is.
pub(crate) fn call_docs_tool<R: Runtime>(app: &AppHandle<R>, grant: &Grant, exposed: &str, args: &Value) -> Result<Value, String> {
    let server = app.try_state::<HangarMcp>().ok_or("the agents server isn't running on the main machine")?;
    let docs = docs_for(app, &server, grant, false);
    let doc = docs.iter().find(|d| d.exposed == exposed).ok_or_else(|| format!("unknown tool '{exposed}'"))?;
    log::info!("agents mcp: {} reads {} through {exposed} (from another machine)", grant.agent_name, doc.url);
    crate::knowledge_sources::mcp::call_tool(&doc.url, doc.token.as_deref(), &doc.tool, args)
}

/// Spec 11: the definitions of the documentation tools a card may use, for a
/// card that runs on another machine (the definitions travel, the tokens
/// don't).
pub(crate) fn docs_defs<R: Runtime>(app: &AppHandle<R>, grant: &Grant) -> Vec<Value> {
    let Some(server) = app.try_state::<HangarMcp>() else { return Vec::new() };
    docs_for(app, &server, grant, true).into_iter().map(|d| d.def).collect()
}

fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// The project's git credential for Hangar's own git calls, or nothing (the
/// machine's) outside a project.
fn git_env<R: Runtime>(app: &AppHandle<R>, grant: &Grant) -> Vec<(String, String)> {
    grant.project_id.as_deref().map(|id| crate::git_identity::git_env_for_project(app, id)).unwrap_or_default()
}

fn with_conn<R: Runtime, T>(app: &AppHandle<R>, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let db = app.state::<crate::db::DbConnection>();
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    f(&conn)
}

/// The full id of `sha` when it is on the pushed `branch` (its
/// `origin/<branch>` as the last `git_push` left it).
fn pushed_commit(cwd: &Path, sha: &str, branch: &str) -> Result<String, String> {
    if !(4..=40).contains(&sha.len()) || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("'{sha}' is not a commit id"));
    }
    let full = crate::commands::pull_requests::git_capture(cwd, &["rev-parse", "--verify", "--quiet", &format!("{sha}^{{commit}}")]).map_err(|_| format!("there is no commit {sha} here"))?;
    crate::commands::pull_requests::git_capture(cwd, &["merge-base", "--is-ancestor", &full, &format!("refs/remotes/origin/{branch}")])
        .map_err(|_| format!("{sha} isn't on origin/{branch}: push it with git_push first"))?;
    Ok(full)
}

/// Whether a Hangar agent pushed `branch` of the repo before.
pub fn owned(conn: &Connection, repo_key: &str, branch: &str) -> Result<bool, String> {
    conn.query_row("SELECT 1 FROM agent_branches WHERE repo_key = ?1 AND branch = ?2", params![repo_key, branch], |_| Ok(()))
        .optional()
        .map(|r| r.is_some())
        .map_err(|e| e.to_string())
}

/// Records a push.
pub fn record_push(conn: &Connection, repo_key: &str, branch: &str, agent_id: &str) -> Result<(), String> {
    let now = chrono::Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO agent_branches (repo_key, branch, agent_id, first_pushed_at, last_pushed_at) VALUES (?1, ?2, ?3, ?4, ?4)
         ON CONFLICT(repo_key, branch) DO UPDATE SET last_pushed_at = excluded.last_pushed_at",
        params![repo_key, branch, agent_id, now],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// The repository's merge/pull request template, if it has one.
pub fn template(cwd: &Path) -> Option<String> {
    let root = crate::commands::pull_requests::git_capture(cwd, &["rev-parse", "--show-toplevel"]).ok().map(PathBuf::from)?;
    let candidates = [
        ".gitlab/merge_request_templates/Default.md",
        ".gitlab/merge_request_templates/default.md",
        ".github/pull_request_template.md",
        ".github/PULL_REQUEST_TEMPLATE.md",
        "docs/pull_request_template.md",
        "pull_request_template.md",
    ];
    candidates.iter().find_map(|c| std::fs::read_to_string(root.join(c)).ok()).filter(|t| !t.trim().is_empty())
}

pub(crate) fn call_tool<R: Runtime>(app: &AppHandle<R>, grant: &Grant, name: &str, args: &Value) -> Result<String, String> {
    use super::git_tools;
    let cwd = grant.cwd.as_path();
    log::info!("agents mcp: {} ({}) calls {name}", grant.agent_name, grant.terminal_id);
    // Hangar's tool blocks: the profile decides, whatever the terminal is.
    if grant.main.is_none() {
        if let Some(result) = super::toolbox::call(app, grant, name, args) {
            return result;
        }
    }
    if grant.chief {
        if let Some(result) = super::chief::call(app, grant, name, args) {
            return result;
        }
        if !super::chief::KEEPS.contains(&name) {
            return Err(format!("`{name}` isn't the chief's: the chief proposes the split and the cards do the work"));
        }
    } else if super::chief::TOOLS.contains(&name) {
        return Err(format!("`{name}` is the chief's"));
    }
    if grant.desk.is_some() {
        if super::desk::DENIED.contains(&name) {
            return Err(format!("`{name}` isn't available at the desk: the desk hands out and follows cards, and each card works in its own session"));
        }
        if let Some(result) = super::desk::call(app, grant, name, args) {
            return result;
        }
    } else if super::desk::TOOLS.contains(&name) {
        return Err(format!("`{name}` is a desk tool: open the agent's desk for this project"));
    }
    // A card from another machine (spec 11): only git runs here, with this
    // machine's worktree and credential; the rest is its main machine's.
    if let Some(link) = &grant.main {
        if !matches!(name, "git_fetch" | "git_push") {
            let answer = super::remote::call_main(app, link, name, json!({ "arguments": args }))?;
            return Ok(answer.get("text").and_then(Value::as_str).unwrap_or_default().to_string());
        }
    }
    match name {
        "git_fetch" => {
            let out = git_tools::fetch(cwd, arg(args, "branch"), &git_env(app, grant))?;
            Ok(if out.trim().is_empty() { "Fetched: already up to date.".to_string() } else { format!("Fetched.\n{out}") })
        }
        "git_push" => {
            let branch = match arg(args, "branch") {
                Some(b) => b.to_string(),
                None => git_tools::current_branch(cwd)?,
            };
            let origin = git_tools::origin_url(cwd)?;
            let key = git_tools::repo_key(&origin);
            let repo = crate::forges::parse_repo_from_url(&origin);
            let default_branch = repo
                .as_ref()
                .and_then(|r| crate::forges::default_branch(r, cwd))
                .unwrap_or_else(|| crate::commands::pull_requests::detect_default_branch(cwd));
            let mut protected = repo.as_ref().and_then(crate::forges::protected_branches).unwrap_or_default();
            // The project's own protected branches (spec 2), such as `feat/*/base`.
            if let Some(project) = grant.project_id.as_deref() {
                protected.extend(with_conn(app, |c| Ok(super::policy::extra_protected(c, project)))?);
            }
            // From another machine (spec 11): the main machine's view counts
            // too — its default branch, its protected list, what agents pushed.
            let mut default_branch = default_branch;
            let mut is_owned = with_conn(app, |c| owned(c, &key, &branch))?;
            if let Some(link) = &grant.main {
                protected.extend(link.protected.iter().cloned());
                if let Some(main_default) = &link.default_branch {
                    if &branch == main_default {
                        default_branch = main_default.clone();
                    }
                }
                is_owned = is_owned || link.owned.iter().any(|b| b == &branch);
            }
            let pushed = git_tools::push(cwd, &branch, &git_env(app, grant), Some(&default_branch), &protected, is_owned)?;
            with_conn(app, |c| record_push(c, &key, &branch, &grant.agent_id))?;
            if let Some(link) = &grant.main {
                // The main machine records it and moves the stacked parts.
                if let Err(e) = super::remote::call_main(app, link, "pushed", json!({ "branch": branch })) {
                    log::warn!("agents mcp: pushed {branch} but couldn't tell the main machine — {e}");
                }
                return Ok(if pushed.created {
                    format!("Pushed new branch '{branch}' to origin. Open a merge request with open_merge_request when it's ready.")
                } else {
                    format!("Pushed '{branch}' to origin.")
                });
            }
            // Spec 8: the card's chip says whether it caught up, and the parts
            // stacked on it come up to date.
            if let Some(card_id) = grant.card_id.as_deref() {
                let above = with_conn(app, |c| {
                    let card = super::cards::get(c, card_id)?;
                    if card.branch == branch {
                        super::cascade::after_push(c, &card, cwd)?;
                        Ok(super::cards::stacked_above(c, card_id)?.len())
                    } else {
                        Ok(0)
                    }
                })
                .unwrap_or(0);
                if above > 0 {
                    super::cascade::spawn(app, card_id, super::cascade::Event::Moved);
                }
                let _ = app.emit("agent-cards-changed", ());
            }
            Ok(if pushed.created {
                format!("Pushed new branch '{branch}' to origin. Open a merge request with open_merge_request when it's ready.")
            } else {
                format!("Pushed '{branch}' to origin.")
            })
        }
        "mr_threads" => {
            let card_id = grant.card_id.as_deref().ok_or("this terminal works no card")?;
            let card = with_conn(app, |c| super::cards::get(c, card_id))?;
            let number = card.mr_number.ok_or("your card has no merge request Hangar knows of yet: open it with open_merge_request")?;
            let repo = crate::forges::parse_repo_from_url(&git_tools::origin_url(cwd)?).ok_or("origin is not a GitHub or GitLab repository Hangar recognises")?;
            let found = crate::forges::threads::ThreadForge::threads(&crate::forges::threads::Live(repo), number)?;
            let stored = with_conn(app, |c| {
                let ignored = super::policy::load(c, &card.project_id).ignored_authors;
                super::heartbeat::reconcile(c, card_id, &found, &ignored)
            })?;
            if stored.is_empty() {
                return Ok(format!("Merge request !{number} has no threads."));
            }
            Ok(stored
                .iter()
                .map(|t| {
                    let place = match (&t.path, t.line) {
                        (Some(p), Some(l)) => format!(" {p}:{l}"),
                        (Some(p), None) => format!(" {p}"),
                        _ => String::new(),
                    };
                    format!("[{}] {}{place} — {} · @{}: {}", t.thread_id, t.kind, t.state, t.last_other_author.as_deref().unwrap_or("?"), t.last_other_body.as_deref().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" "))
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "mr_reply" => {
            let card_id = grant.card_id.as_deref().ok_or("this terminal works no card: mr_reply answers your card's merge request")?;
            let thread = arg(args, "thread").ok_or("which thread? give its id from mr_threads")?;
            let body = arg(args, "body").ok_or("say what you did")?;
            let (card, policy) = with_conn(app, |c| Ok((super::cards::get(c, card_id)?, super::policy::load(c, &super::cards::get(c, card_id)?.project_id))))?;
            let number = card.mr_number.ok_or("your card has no merge request Hangar knows of yet: open it with open_merge_request")?;
            let commit = match arg(args, "commit") {
                Some(sha) => {
                    // A card on another machine pushed from there (spec 11):
                    // this copy of the repo learns of the commit first.
                    if grant.for_machine.is_some() {
                        let _ = git_tools::fetch(cwd, Some(&card.branch), &git_env(app, grant));
                    }
                    Some(pushed_commit(cwd, sha, &card.branch)?)
                }
                None => None,
            };
            let repo = crate::forges::parse_repo_from_url(&git_tools::origin_url(cwd)?).ok_or("origin is not a GitHub or GitLab repository Hangar recognises")?;
            let forge = crate::forges::threads::Live(repo);
            let answers = with_conn(app, |c| {
                Ok(c.query_row("SELECT last_other_id FROM mr_threads WHERE card_id = ?1 AND thread_id = ?2", params![card_id, thread], |r| r.get::<_, Option<String>>(0)).optional().map_err(|e| e.to_string())?.flatten())
            })?;
            let (note, resolved) = super::heartbeat::reply((&card, &policy, &grant.agent_name), &forge, number, thread, body, commit.as_deref())?;
            let pending = with_conn(app, |c| {
                super::heartbeat::record_posted(c, card_id, thread, &note, answers.as_deref())?;
                c.execute("UPDATE mr_threads SET state = ?3 WHERE card_id = ?1 AND thread_id = ?2", params![card_id, thread, if resolved { "resolved" } else { "answered" }]).map_err(|e| e.to_string())?;
                c.query_row("SELECT COUNT(*) FROM mr_threads WHERE card_id = ?1 AND state = 'pending'", params![card_id], |r| r.get::<_, i64>(0)).map_err(|e| e.to_string())
            })?;
            let _ = app.emit("agent-cards-changed", ());
            if pending == 0 {
                // Nothing left: a round frees the slot and checks the policy.
                let (app, id) = (app.clone(), card_id.to_string());
                std::thread::spawn(move || {
                    if let Err(e) = super::heartbeat::check_card(&app, &id) {
                        log::warn!("heartbeat after mr_reply: {e}");
                    }
                });
            }
            Ok(format!("Answered [{thread}]{}. {}", if resolved { " and resolved it" } else { "" }, if pending == 0 { "No thread waits for you any more.".to_string() } else { format!("{pending} thread(s) still wait for an answer.") }))
        }
        "merge_request_merge" => {
            let card = grant.card_id.as_deref().ok_or("this terminal works no card: only a card can ask to merge its own merge request")?;
            super::merging::request(app, card, &grant.agent_name)
        }
        "merge_check" => {
            let card = grant.card_id.as_deref().ok_or("this terminal works no card: merge_check reads your card's merge request")?;
            super::policy::verdict_for_card(app, card).map(|v| super::policy::describe(&v))
        }
        "open_merge_request" => {
            let title = arg(args, "title").ok_or("a title is required")?;
            // A card on another machine (spec 11): its branch, not whatever
            // this machine's copy of the repo has checked out.
            let head = match (&grant.for_machine, grant.card_id.as_deref()) {
                (Some(_), Some(card)) => with_conn(app, |c| super::cards::get(c, card))?.branch,
                _ => git_tools::current_branch(cwd)?,
            };
            let origin = git_tools::origin_url(cwd)?;
            let key = git_tools::repo_key(&origin);
            if !with_conn(app, |c| owned(c, &key, &head))? {
                return Err(format!("'{head}' wasn't pushed by a Hangar agent: push it with git_push first"));
            }
            let repo = crate::forges::parse_repo_from_url(&origin).ok_or("origin is not a GitHub or GitLab repository Hangar recognises")?;
            // A card's merge request goes back where its branch came from: the
            // card it's stacked on, or the base it was given (spec 6).
            let card_target = grant.card_id.as_deref().and_then(|id| with_conn(app, |c| Ok(super::cards::get(c, id).ok().and_then(|card| super::cards::target_branch(c, &card)))).ok().flatten());
            let base = match arg(args, "base") {
                Some(b) => b.to_string(),
                None => card_target
                    .filter(|b| b != &head)
                    .unwrap_or_else(|| crate::forges::default_branch(&repo, cwd).unwrap_or_else(|| crate::commands::pull_requests::detect_default_branch(cwd))),
            };
            if base == head {
                return Err(format!("the target branch is '{head}' itself: pass another base"));
            }
            let body = arg(args, "body").map(str::to_string).or_else(|| template(cwd)).unwrap_or_default();
            let body = format!("{}\n\n---\n_Opened by the Hangar agent «{}»._", body.trim_end(), grant.agent_name);
            let created = crate::forges::create_change_request(&repo, cwd, &crate::forges::NewChangeRequest { title, body: &body, base: &base, head: &head })?;
            // The heartbeat watches it from now on (spec 7).
            if let Some(card) = grant.card_id.as_deref() {
                with_conn(app, |c| super::heartbeat::record_mr(c, card, created.number, &created.url, Some(&base)))?;
            }
            let mut text = format!("Opened #{} ({head} → {base}): {}\nYou can't merge or approve it: people review it.", created.number, created.url);
            // The card's task goes to in review with it (`super::board`).
            if let Some(moved) = super::board::merge_request_opened(app, grant.card_id.as_deref(), &head) {
                text.push_str(&format!("\n{moved}"));
            }
            Ok(text)
        }
        "remember" => {
            let text = arg(args, "text").ok_or("say what to remember")?;
            let project = match arg(args, "scope") {
                Some("general") => None,
                _ => grant.project_id.as_deref(),
            };
            let note = with_conn(app, |c| super::memory::remember(c, &grant.agent_id, project, text))?;
            let _ = app.emit("agent-notes-changed", &grant.agent_id);
            Ok(format!("Saved [{}] ({}).", &note.id[..8], if project.is_some() { "this project" } else { "general" }))
        }
        "forget_note" => {
            let prefix = arg(args, "id").ok_or("which note?")?.trim_matches(['[', ']']);
            let notes = with_conn(app, |c| super::memory::notes(c, &grant.agent_id))?;
            let matching: Vec<_> = notes.iter().filter(|n| n.id.starts_with(prefix)).collect();
            match matching.as_slice() {
                [one] => {
                    with_conn(app, |c| super::memory::forget(c, Some(&grant.agent_id), &one.id))?;
                    let _ = app.emit("agent-notes-changed", &grant.agent_id);
                    Ok(format!("Forgot [{prefix}]."))
                }
                [] => Err(format!("you have no note [{prefix}]")),
                _ => Err(format!("[{prefix}] matches several notes: give more of the id")),
            }
        }
        "propose_decision" => {
            let text = arg(args, "text").ok_or("say what was decided")?;
            let place = arg(args, "where").unwrap_or_default();
            let decision = with_conn(app, |c| super::memory::propose(c, &grant.agent_id, &grant.agent_name, grant.project_id.as_deref(), text, place))?;
            crate::notifications::record(
                app,
                crate::notifications::kind::DECISION,
                |_| false,
                &format!("{} proposes a decision", grant.agent_name),
                &super::memory::decision_body(&decision.text, &decision.location),
                crate::notifications::Target::new("decision", decision.id.clone()),
            );
            Ok("Proposed: the user sees it in Hangar's notifications and decides. Nothing was written to the documentation; don't treat it as decided until it's there.".to_string())
        }
        "task_status" => {
            let status = arg(args, "status").ok_or("which status? in_progress, paused or in_review")?;
            super::board::task_status(app, grant.card_id.as_deref(), status)
        }
        "memory_status" => {
            let changed = memory_changes(app, grant, false)?;
            Ok(match changed {
                Some(text) => text,
                None => "Nothing you loaded changed since you started.".to_string(),
            })
        }
        other => Err(format!("unknown tool '{other}'")),
    }
}

/// What changed among the documents a terminal loaded, as a message, or
/// `None`. `untold_only` leaves out what it was already told (the prompt hook
/// tells once); either way, what is reported is marked told.
pub fn memory_changes<R: Runtime>(app: &AppHandle<R>, grant: &Grant, untold_only: bool) -> Result<Option<String>, String> {
    let (loads, sources) = with_conn(app, |c| Ok((super::recall::loads_of(c, &grant.terminal_id, untold_only), super::recall::sources(c))))?;
    if loads.is_empty() {
        return Ok(None);
    }
    let pid = grant.project_id.clone().unwrap_or_else(|| "global".to_string());
    let repo = crate::commands::pull_requests::git_capture(&grant.cwd, &["rev-parse", "--show-toplevel"]).ok().map(PathBuf::from);
    let (changed, _unreadable) = super::recall::changes(&loads, &pid, repo.as_deref(), &sources, &super::recall::OutlineReader, None);
    if changed.is_empty() {
        return Ok(None);
    }
    let refs: Vec<String> = changed.iter().map(|c| c.reference.clone()).collect();
    with_conn(app, |c| {
        super::recall::mark_told(c, &grant.terminal_id, &refs);
        Ok(())
    })?;
    Ok(Some(super::recall::describe_changes(&changed)))
}

/// The prompt hook's question: once every this many seconds per terminal at
/// most, so typing fast doesn't query the wiki on each message.
const NOTICE_EVERY_SECS: u64 = 300;

pub(crate) fn memory_notice<R: Runtime>(app: &AppHandle<R>, server: &HangarMcp, grant: &Grant) -> String {
    // A desk hears about its cards on every message: it's a database read.
    let desk = super::desk::notice(app, grant);
    let chief = super::chief::notice(app, grant);
    let toolbox = super::toolbox::notice(app, grant);
    let rest = throttled_notice(app, server, grant);
    [desk, chief, toolbox, (!rest.is_empty()).then_some(rest)].into_iter().flatten().collect::<Vec<_>>().join("\n\n")
}

/// `Stop`: what the agent said at the end of its turn, kept on its card.
pub(crate) fn turn_ended<R: Runtime>(app: &AppHandle<R>, grant: &Grant, input: &Value) {
    // A permission it asked through its channel was answered in the terminal.
    super::channel::forget_permissions(&grant.terminal_id);
    let _ = app.emit("agent-inbox-changed", ());
    let (Some(card_id), Some(text)) = (grant.card_id.as_deref(), input.get("last_assistant_message").and_then(Value::as_str)) else { return };
    if text.trim().is_empty() {
        return;
    }
    if with_conn(app, |c| super::cards::set_last_message(c, card_id, text)).is_ok() {
        let _ = app.emit("agent-cards-changed", ());
    }
}

fn throttled_notice<R: Runtime>(app: &AppHandle<R>, server: &HangarMcp, grant: &Grant) -> String {
    let due = server.notice_checked.lock().map(|mut m| {
        let now = std::time::Instant::now();
        match m.get(&grant.terminal_id) {
            Some(at) if at.elapsed().as_secs() < NOTICE_EVERY_SECS => false,
            _ => {
                m.insert(grant.terminal_id.clone(), now);
                true
            }
        }
    });
    if !due.unwrap_or(false) {
        return String::new();
    }
    let parts: Vec<String> = [super::board::outside_notice(app, grant.card_id.as_deref()), memory_changes(app, grant, true).ok().flatten()].into_iter().flatten().collect();
    parts.join("\n\n")
}

/// The hooks of an agent's settings. All run outside the sandbox, talk to
/// 127.0.0.1 only, and are silent (and harmless) when Hangar isn't there.
/// - `UserPromptSubmit`: asks whether a document it loaded changed, its task
///   moved outside Hangar, or (a desk) what happened to its cards; Claude
///   Code adds the answer to the conversation.
/// - `PreToolUse` on `AskUserQuestion`: the question goes to the user as a
///   notification and the hook waits for the answer (`super::questions`).
/// - `PostToolUse` on `AskUserQuestion`: the question is over.
/// - `Stop`: what it said at the end of the turn.
pub fn hooks(port: u16) -> Value {
    let auth = format!("-H \"Authorization: Bearer ${TOKEN_ENV}\"");
    let post = |path: &str, secs: u64| format!("curl -sf -m {secs} -X POST {auth} -H \"Content-Type: application/json\" --data-binary @- http://127.0.0.1:{port}{path} || true");
    let notice = format!("curl -sf -m 4 -X POST {auth} http://127.0.0.1:{port}/memory-notice || true");
    let wait = super::questions::HOOK_TIMEOUT_SECS;
    let perm = super::channel::PERMISSION_WAIT.as_secs();
    json!({
        "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": notice, "timeout": 10 }] }],
        "PreToolUse": [{ "matcher": "AskUserQuestion", "hooks": [{ "type": "command", "command": post("/ask", wait), "timeout": wait + 10 }] }],
        "PostToolUse": [{ "matcher": "AskUserQuestion", "hooks": [{ "type": "command", "command": post("/asked", 4), "timeout": 10 }] }],
        "Stop": [{ "hooks": [{ "type": "command", "command": post("/turn-end", 4), "timeout": 10 }] }],
        // Spec 14: permissions to the chats and the inbox when the channel can't.
        "PermissionRequest": [{ "hooks": [{ "type": "command", "command": post("/permission", perm + 10), "timeout": perm + 20 }] }],
    })
}

/// The port the server listens on, if it started.
pub fn port<R: Runtime>(app: &AppHandle<R>) -> Option<u16> {
    app.try_state::<HangarMcp>().map(|s| s.port)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rpc(method: &str, params: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })
    }

    #[test]
    fn speaks_enough_mcp() {
        let mut calls = Vec::new();
        let tools = tools();
        let mut call = |name: &str, args: &Value| {
            calls.push((name.to_string(), args.clone()));
            if name == "git_push" { Err("'main' is protected".to_string()) } else { Ok(json!({ "content": [{ "type": "text", "text": "done" }], "isError": false })) }
        };
        let init = handle_rpc(&rpc("initialize", json!({ "protocolVersion": "2025-03-26" })), &tools, &mut call).unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert!(handle_rpc(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), &tools, &mut call).is_none());
        let list = handle_rpc(&rpc("tools/list", json!({})), &tools, &mut call).unwrap();
        let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["git_fetch", "git_push", "open_merge_request", "merge_check", "mr_threads", "mr_reply", "remember", "forget_note", "propose_decision", "memory_status"]);
        // Nothing merges or approves: a tool named so, other than opening a
        // merge request, may only read (spec 2's `merge_check`).
        for t in list["result"]["tools"].as_array().unwrap() {
            let n = t["name"].as_str().unwrap();
            if (n.contains("merge") || n.contains("approve")) && n != "open_merge_request" {
                assert_eq!(t["annotations"]["readOnlyHint"], true, "{n} must only read: nothing merges");
            }
        }
        // The one tool that may merge is the card's request to Hangar (spec 9):
        // no arguments, so it can only ever be the card's own merge request.
        let merge = merge_request_merge_tool();
        assert_eq!((merge["name"].as_str(), merge["annotations"]["readOnlyHint"].as_bool()), (Some("merge_request_merge"), Some(false)));
        assert_eq!(merge["inputSchema"]["properties"], json!({}));
        assert!(super::super::desk::DENIED.contains(&"merge_request_merge"), "the desk never gets it");
        let ok = handle_rpc(&rpc("tools/call", json!({ "name": "git_fetch", "arguments": {} })), &tools, &mut call).unwrap();
        assert_eq!(ok["result"]["isError"], false);
        let refused = handle_rpc(&rpc("tools/call", json!({ "name": "git_push", "arguments": { "branch": "main" } })), &tools, &mut call).unwrap();
        assert_eq!(refused["result"]["isError"], true);
        assert_eq!(refused["result"]["content"][0]["text"], "'main' is protected");
        let unknown = handle_rpc(&rpc("tools/call", json!({ "name": "merge", "arguments": {} })), &tools, &mut call).unwrap();
        assert_eq!(unknown["error"]["code"], -32602);
        assert_eq!(handle_rpc(&rpc("resources/list", json!({})), &tools, &mut call).unwrap()["error"]["code"], -32601);
        drop(call);
        assert_eq!(calls.len(), 2, "an unknown tool never reaches the executor");
    }

    #[test]
    fn reads_requests_and_writes_the_config() {
        let raw = b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer hmcp_x\r\nContent-Length: 2\r\n\r\n{}";
        let req = read_request(&mut &raw[..]).unwrap();
        assert_eq!((req.method.as_str(), req.path.as_str(), req.bearer.as_deref(), req.body.as_slice()), ("POST", "/mcp", Some("hmcp_x"), &b"{}"[..]));
        let merged: Value = serde_json::from_str(&merged_config(Some(r#"{"mcpServers":{"graphify":{"command":"g"},"team-docs":{"type":"http"}}}"#), 4242, &["team-docs".to_string()])).unwrap();
        assert_eq!(merged["mcpServers"]["graphify"]["command"], "g");
        assert!(merged["mcpServers"].get("team-docs").is_none(), "docs go through Hangar");
        assert_eq!(merged["mcpServers"]["hangar"]["url"], "http://127.0.0.1:4242/mcp");
        assert_eq!(merged["mcpServers"]["hangar"]["headers"]["Authorization"], "Bearer ${HANGAR_MCP_TOKEN}");
        assert!(serde_json::from_str::<Value>(&merged_config(None, 1, &[])).unwrap()["mcpServers"]["hangar"].is_object());
    }

    #[test]
    fn remembers_who_pushed_what() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::AGENT_BRANCHES_DDL).unwrap();
        assert!(!owned(&conn, "h/ns/r", "feat/x").unwrap());
        record_push(&conn, "h/ns/r", "feat/x", "a1").unwrap();
        record_push(&conn, "h/ns/r", "feat/x", "a1").unwrap();
        assert!(owned(&conn, "h/ns/r", "feat/x").unwrap());
        assert!(!owned(&conn, "h/ns/other", "feat/x").unwrap());
    }

    /// The hooks' own commands, run by a shell as Claude Code runs them,
    /// against the real server: the question waits for the answer given in
    /// Hangar, and the end of a turn lands on the card.
    #[test]
    fn the_hook_commands_round_trip_through_the_server() {
        use std::io::Write as _;
        let conn = super::super::cards::tests::conn();
        let card = super::super::cards::enqueue(
            &conn,
            "a1",
            "p1",
            &super::super::cards::NewCard { task: super::super::cards::tests::task("9"), branch: "feat/CU-9".into(), create: true, base_branch: None, notes: None, feature: None },
        )
        .unwrap();
        let app = tauri::test::mock_app();
        app.manage(crate::db::DbConnection(Mutex::new(conn)));
        let handle = app.handle().clone();
        start(&handle);
        let g = Grant { agent_id: "a1".into(), agent_name: "Dev".into(), terminal_id: "t9".into(), cwd: std::env::temp_dir(), project_id: Some("p1".into()), card_id: Some(card.id.clone()), desk: None, ..Default::default() };
        let (token, port) = grant(&handle, g).unwrap();
        let hooks = hooks(port);
        let run = |command: &str, input: Value| {
            let mut child = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(command)
                .env(TOKEN_ENV, &token)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
            child
        };

        let ask = hooks["PreToolUse"][0]["hooks"][0]["command"].as_str().unwrap().to_string();
        assert_eq!(hooks["PreToolUse"][0]["matcher"], "AskUserQuestion");
        let q = json!([{ "question": "api or core?", "header": "Place", "options": [{ "label": "api", "description": "" }, { "label": "core", "description": "" }], "multiSelect": false }]);
        let child = run(&ask, json!({ "hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_input": { "questions": q } }));
        let mut asked = None;
        for _ in 0..200 {
            asked = with_conn(&handle, |c| super::super::questions::list(c, true)).unwrap().into_iter().next();
            if asked.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let asked = asked.expect("the hook reached Hangar");
        assert_eq!(asked.card_id.as_deref(), Some(card.id.as_str()));
        super::super::questions::answer_agent_question(handle.clone(), asked.id, std::collections::HashMap::from([("api or core?".to_string(), "core".to_string())])).unwrap();
        let out = child.wait_with_output().unwrap();
        let printed: Value = serde_json::from_slice(&out.stdout).expect("the hook printed JSON");
        assert_eq!(printed["hookSpecificOutput"]["permissionDecision"], "allow");
        assert_eq!(printed["hookSpecificOutput"]["updatedInput"]["answers"]["api or core?"], "core");

        let stop = hooks["Stop"][0]["hooks"][0]["command"].as_str().unwrap().to_string();
        let out = run(&stop, json!({ "hook_event_name": "Stop", "last_assistant_message": "Tests pass; opening the MR next." })).wait_with_output().unwrap();
        assert!(out.stdout.is_empty(), "the Stop hook prints nothing");
        let card = with_conn(&handle, |c| super::super::cards::get(c, &card.id)).unwrap();
        assert_eq!(card.last_message.as_deref(), Some("Tests pass; opening the MR next."));

        // A wrong token (Hangar restarted under a running agent) is refused,
        // and the hooks stay silent instead of printing the error into the
        // conversation.
        for command in [stop.as_str(), hooks["UserPromptSubmit"][0]["hooks"][0]["command"].as_str().unwrap()] {
            let out = std::process::Command::new("/bin/sh").arg("-c").arg(command).env(TOKEN_ENV, "nope").stdin(std::process::Stdio::null()).output().unwrap();
            assert!(out.status.success() && out.stdout.is_empty(), "{}", String::from_utf8_lossy(&out.stdout));
        }
    }
}
