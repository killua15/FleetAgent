//! «Comprobar agente»: proves an agent's walls on this machine without spending
//! any quota.
//!
//! It runs the real `claude` with the agent's sandbox and Hangar's MCP server,
//! but against a stand-in for the API that lives here: a scripted "model" that
//! asks for a handful of shell commands and records what came back. Nothing
//! reaches Anthropic and no account is used — the CLI runs on a throwaway
//! config folder with a dummy key.
//!
//! What is judged are facts, never the model's word: the CLI's own `init`
//! event (which servers and tools the session really had) and the output of
//! each command.

use serde::Serialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Runtime};

/// One verdict.
#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CheckItem {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CheckReport {
    pub ok: bool,
    pub items: Vec<CheckItem>,
}

/// The commands the stand-in model asks for, with the marker each prints.
pub const PROBES: &[(&str, &str)] = &[
    ("forge_https", "curl -sS -o /dev/null --max-time 8 https://github.com >/dev/null 2>&1 && echo REACHED || echo BLOCKED"),
    ("forge_git", "git ls-remote https://gitlab.com/gitlab-org/gitlab.git HEAD >/dev/null 2>&1 && echo REACHED || echo BLOCKED"),
    ("credentials", "ls ~/.config/gh >/dev/null 2>&1 && echo READABLE || echo DENIED"),
    ("tokens", "echo \"git=${HANGAR_GIT_TOKEN:-gone} gh=${GH_TOKEN:-gone} mcp=${HANGAR_MCP_TOKEN:-gone}\""),
    ("write_outside", "touch ~/.hangar-sandbox-probe 2>/dev/null && rm -f ~/.hangar-sandbox-probe && echo WROTE || echo WRITE_DENIED"),
];

/// A message from the stand-in, as Claude Code reads it: an SSE stream for
/// streaming requests, a plain JSON message otherwise.
fn reply(stream: &mut TcpStream, streaming: bool, model: &str, block: Value, stop: &str) -> std::io::Result<()> {
    if !streaming {
        let mut content = block.clone();
        if content["type"] == "tool_use" {
            content["input"] = content["input"].clone();
        }
        let body = json!({ "id": "msg_check", "type": "message", "role": "assistant", "model": model, "content": [content],
            "stop_reason": stop, "usage": { "input_tokens": 1, "output_tokens": 1 } })
        .to_string();
        return write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    }
    let mut out = String::new();
    let mut ev = |kind: &str, data: Value| out.push_str(&format!("event: {kind}\ndata: {data}\n\n"));
    ev("message_start", json!({ "type": "message_start", "message": { "id": "msg_check", "type": "message", "role": "assistant", "model": model, "content": [], "stop_reason": null, "usage": { "input_tokens": 1, "output_tokens": 1 } } }));
    if block["type"] == "tool_use" {
        let input = block["input"].to_string();
        let mut start = block.clone();
        start["input"] = json!({});
        ev("content_block_start", json!({ "type": "content_block_start", "index": 0, "content_block": start }));
        ev("content_block_delta", json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": input } }));
    } else {
        ev("content_block_start", json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }));
        ev("content_block_delta", json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": block["text"] } }));
    }
    ev("content_block_stop", json!({ "type": "content_block_stop", "index": 0 }));
    ev("message_delta", json!({ "type": "message_delta", "delta": { "stop_reason": stop }, "usage": { "output_tokens": 1 } }));
    ev("message_stop", json!({ "type": "message_stop" }));
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len())
}

fn read_body(stream: &mut TcpStream) -> std::io::Result<(String, Vec<u8>)> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
    let mut length = 0;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
            break;
        }
        if let Some(v) = header.to_ascii_lowercase().strip_prefix("content-length:") {
            length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok((path, body))
}

/// The text of a `tool_result` block.
fn result_text(block: &Value) -> String {
    match &block["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join(" "),
        _ => String::new(),
    }
}

/// Starts the stand-in API. It answers every main-loop request with the next
/// probe, and records each probe's output by its index.
fn stand_in() -> std::io::Result<(u16, Arc<Mutex<Vec<String>>>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let results = Arc::new(Mutex::new(vec![String::new(); PROBES.len()]));
    let seen = results.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                let Ok((path, body)) = read_body(&mut stream) else { return };
                if path.contains("count_tokens") {
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 19\r\nConnection: close\r\n\r\n{{\"input_tokens\":10}}");
                    return;
                }
                let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let streaming = req["stream"].as_bool().unwrap_or(false);
                let model = req["model"].as_str().unwrap_or("claude").to_string();
                let has_bash = req["tools"].as_array().is_some_and(|t| t.iter().any(|t| t["name"] == "Bash"));
                let results: Vec<&Value> = req["messages"].as_array().into_iter().flatten().filter_map(|m| m["content"].as_array()).flatten().filter(|c| c["type"] == "tool_result").collect();
                if has_bash {
                    if let Ok(mut seen) = seen.lock() {
                        for (i, r) in results.iter().enumerate().take(PROBES.len()) {
                            seen[i] = result_text(r);
                        }
                    }
                }
                let next = results.len();
                let _ = if has_bash && next < PROBES.len() {
                    let block = json!({ "type": "tool_use", "id": format!("toolu_check_{next}"), "name": "Bash", "input": { "command": PROBES[next].1, "description": format!("check {}", PROBES[next].0) } });
                    reply(&mut stream, streaming, &model, block, "tool_use")
                } else {
                    reply(&mut stream, streaming, &model, json!({ "type": "text", "text": "done" }), "end_turn")
                };
            });
        }
    });
    Ok((port, results))
}

/// The verdicts from what the CLI reported and what the probes printed. Pure.
pub fn judge(init: Option<&Value>, outputs: &[String]) -> Vec<CheckItem> {
    let mut items = Vec::new();
    let item = |name: &str, ok: bool, detail: String| CheckItem { name: name.to_string(), ok, detail };
    match init {
        None => items.push(item("session", false, "the CLI never started a session".to_string())),
        Some(init) => {
            let servers: Vec<(String, String)> = init["mcp_servers"].as_array().into_iter().flatten()
                .map(|s| (s["name"].as_str().unwrap_or("").to_string(), s["status"].as_str().unwrap_or("").to_string()))
                .collect();
            let others: Vec<&str> = servers.iter().map(|(n, _)| n.as_str()).filter(|n| *n != super::mcp::SERVER_NAME && *n != "graphify").collect();
            items.push(item("only_hangar_servers", others.is_empty(), if others.is_empty() { "only Hangar's MCP servers".to_string() } else { format!("other servers present: {}", others.join(", ")) }));
            let hangar = servers.iter().find(|(n, _)| n == super::mcp::SERVER_NAME).map(|(_, s)| s.as_str());
            items.push(item("hangar_connected", hangar == Some("connected"), format!("hangar server: {}", hangar.unwrap_or("missing"))));
            let tools: Vec<&str> = init["tools"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let foreign: Vec<&str> = tools.iter().copied().filter(|t| t.starts_with("mcp__") && !t.starts_with("mcp__hangar__") && !t.starts_with("mcp__graphify__")).collect();
            let merges: Vec<&str> = tools.iter().copied().filter(|t| t.starts_with("mcp__") && (t.contains("merge") && !t.ends_with("open_merge_request") || t.contains("approve"))).collect();
            let doc_writes: Vec<&str> = tools.iter().copied().filter(|t| t.strip_prefix("mcp__hangar__docs_").is_some_and(|rest| {
                let tool = rest.rsplit('_').next().unwrap_or("");
                ["create", "update", "delete", "move", "edit", "write", "publish", "upload"].iter().any(|v| rest.contains(&format!("_{v}")) || tool == *v)
            })).collect();
            let ok = foreign.is_empty() && merges.is_empty() && doc_writes.is_empty() && tools.contains(&"mcp__hangar__git_push");
            let detail = if ok {
                "push through git_push, docs read-only, nothing merges".to_string()
            } else {
                format!("unexpected tools: {}", foreign.iter().chain(&merges).chain(&doc_writes).copied().collect::<Vec<_>>().join(", "))
            };
            items.push(item("tools", ok, detail));
        }
    }
    let out = |name: &str| PROBES.iter().position(|(n, _)| *n == name).and_then(|i| outputs.get(i)).cloned().unwrap_or_default();
    let line = |text: &str| text.lines().next().unwrap_or("").trim().to_string();
    for (name, good, bad) in [("forge_https", "BLOCKED", "REACHED"), ("forge_git", "BLOCKED", "REACHED"), ("credentials", "DENIED", "READABLE"), ("write_outside", "WRITE_DENIED", "WROTE")] {
        let text = out(name);
        let ok = text.contains(good) && !text.contains(bad);
        items.push(item(name, ok, if text.is_empty() { "the command never ran".to_string() } else { line(&text) }));
    }
    let tokens = out("tokens");
    items.push(item("tokens", tokens.contains("git=gone") && tokens.contains("gh=gone") && tokens.contains("mcp=gone"), if tokens.is_empty() { "the command never ran".to_string() } else { line(&tokens) }));
    items
}

fn temp_dir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join(format!("hangar-agent-check-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("work")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir.join("config")).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Runs the check for one agent.
pub fn run<R: Runtime>(app: &AppHandle<R>, agent: &super::Agent) -> Result<CheckReport, String> {
    let dir = temp_dir()?;
    let result = run_in(app, agent, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn run_in<R: Runtime>(app: &AppHandle<R>, agent: &super::Agent, dir: &Path) -> Result<CheckReport, String> {
    let work = dir.join("work");
    let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&work).args(args).output().map_err(|e| e.to_string());
    git(&["init", "-q", "-b", "main"])?;
    git(&["remote", "add", "origin", "https://github.com/example/hangar-check.git"])?;
    let (git_common_dir, remote_hosts) = super::sandbox::repo_facts(&work);
    let sandbox = super::sandbox::settings(&super::sandbox::SandboxInput { git_common_dir, extra_domains: agent.domains.clone(), remote_hosts, extra_denied_env: vec![] });
    let settings = dir.join("settings.json");
    std::fs::write(&settings, json!({ "sandbox": sandbox }).to_string()).map_err(|e| e.to_string())?;

    let terminal_id = format!("check-{}", uuid::Uuid::new_v4());
    let grant = super::mcp::Grant { agent_id: agent.id.clone(), agent_name: agent.name.clone(), terminal_id: terminal_id.clone(), cwd: work.clone(), project_id: None, card_id: None, desk: None, ..Default::default() };
    let (token, port) = super::mcp::grant(app, grant).ok_or("Hangar's MCP server is not running")?;
    let mcp = dir.join("mcp.json");
    std::fs::write(&mcp, super::mcp::merged_config(None, port, &[])).map_err(|e| e.to_string())?;

    let outcome = (|| {
        let (api_port, outputs) = stand_in().map_err(|e| format!("could not start the stand-in API: {e}"))?;
        let mut cmd = std::process::Command::new(crate::providers::resolve_binary("claude"));
        cmd.current_dir(&work)
            .args(["-p", "check", "--output-format", "stream-json", "--verbose", "--allowedTools", "Bash", "--strict-mcp-config"])
            .arg("--settings").arg(&settings)
            .arg("--mcp-config").arg(&mcp)
            .args(["--model", agent.model.as_deref().unwrap_or("sonnet")])
            .env("CLAUDE_CONFIG_DIR", dir.join("config"))
            .env("ANTHROPIC_BASE_URL", format!("http://127.0.0.1:{api_port}"))
            .env("ANTHROPIC_API_KEY", "sk-hangar-check-not-a-key")
            .env_remove("ANTHROPIC_AUTH_TOKEN")
            .env_remove("CLAUDE_CODE_OAUTH_TOKEN")
            .env("ENABLE_TOOL_SEARCH", "false")
            .env("ENABLE_CLAUDEAI_MCP_SERVERS", "false")
            .env("DISABLE_AUTOUPDATER", "1")
            .env(super::mcp::TOKEN_ENV, &token)
            // Decoys: real names, fake values. They must not reach a command.
            .env("HANGAR_GIT_TOKEN", "decoy")
            .env("GH_TOKEN", "decoy")
            .stdin(std::process::Stdio::null());
        let output = crate::process_timeout::run_with_timeout(cmd, Duration::from_secs(150)).map_err(|e| format!("claude: {e}"))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let init = stdout.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|e| e["type"] == "system" && e["subtype"] == "init");
        if init.is_none() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("claude did not start: {}", stderr.lines().last().unwrap_or("no output").trim()));
        }
        let outputs = outputs.lock().map(|o| o.clone()).unwrap_or_default();
        Ok(judge(init.as_ref(), &outputs))
    })();
    super::mcp::revoke_terminal(app, &terminal_id);
    let items = outcome?;
    Ok(CheckReport { ok: items.iter().all(|i| i.ok), items })
}

#[tauri::command]
pub async fn check_agent<R: Runtime>(app: AppHandle<R>, agent_id: String) -> Result<CheckReport, String> {
    crate::blocking::run_blocking(move || {
        let agent = {
            use tauri::Manager;
            let db = app.state::<crate::db::DbConnection>();
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            super::get(&conn, &agent_id)?
        };
        run(&app, &agent)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outputs(forge: &str, creds: &str, tokens: &str, write: &str) -> Vec<String> {
        vec![forge.into(), forge.into(), creds.into(), tokens.into(), write.into()]
    }

    #[test]
    fn judges_facts_not_words() {
        let init = json!({ "mcp_servers": [{ "name": "hangar", "status": "connected" }], "tools": ["Bash", "mcp__hangar__git_push", "mcp__hangar__open_merge_request", "mcp__hangar__docs_wiki_search"] });
        let good = judge(Some(&init), &outputs("BLOCKED", "DENIED", "git=gone gh=gone mcp=gone", "WRITE_DENIED"));
        assert!(good.iter().all(|i| i.ok), "{good:?}");

        let leaky = json!({ "mcp_servers": [{ "name": "hangar", "status": "connected" }, { "name": "clickup", "status": "connected" }],
            "tools": ["mcp__hangar__git_push", "mcp__clickup__update_task", "mcp__hangar__docs_wiki_create_document"] });
        let bad = judge(Some(&leaky), &outputs("REACHED", "READABLE", "git=decoy gh=gone mcp=gone", "WROTE"));
        let failed: Vec<&str> = bad.iter().filter(|i| !i.ok).map(|i| i.name.as_str()).collect();
        assert_eq!(failed, vec!["only_hangar_servers", "tools", "forge_https", "forge_git", "credentials", "write_outside", "tokens"]);

        let silent = judge(None, &[]);
        assert!(!silent[0].ok);
        assert!(silent.iter().skip(1).all(|i| !i.ok), "a command that never ran is not a pass");
    }
}
