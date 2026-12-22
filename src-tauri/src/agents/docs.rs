//! The team's documentation for an agent: read, never write.
//!
//! An agent doesn't get the docs servers directly. Hangar asks each one for its
//! tools, keeps the ones that only read and shows them inside its own `hangar`
//! server as `docs_<source>_<tool>`; a call is forwarded with the source's
//! token, which stays in Hangar and never reaches the terminal.
//!
//! That makes the list an allow-list: a tool the server adds tomorrow is not in
//! it until something says it only reads — unlike deny rules by name, which
//! only stop the tools known when the terminal opened.

use crate::knowledge_sources::mcp::McpTool;
use crate::knowledge_sources::AgentServer;
use serde_json::Value;

/// Reads of Outline's MCP server, for a version that doesn't annotate them.
const KNOWN_READS: [&str; 8] = ["fetch", "list_documents", "list_collections", "list_collection_documents", "list_comments", "list_templates", "list_users", "get_document_changes"];
/// A first word that writes, whatever the annotation says.
const WRITE_VERBS: [&str; 16] =
    ["create", "update", "delete", "move", "restore", "archive", "unarchive", "add", "remove", "set", "edit", "write", "insert", "append", "publish", "upload"];
/// `mcp__hangar__` takes 13 of the 64 characters a tool name may have.
const NAME_MAX: usize = 51;

/// Whether a docs tool only reads. Unknown means no: a tool that shows up in a
/// new version of the server stays out until something says it's safe.
pub fn only_reads(tool: &McpTool) -> bool {
    let first = tool.name.split(['_', '-', '.']).next().unwrap_or("").to_lowercase();
    if WRITE_VERBS.contains(&first.as_str()) || tool.read_only == Some(false) {
        return false;
    }
    tool.read_only == Some(true) || KNOWN_READS.contains(&tool.name.as_str())
}

fn sanitize(text: &str) -> String {
    text.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

/// `team-docs` + `fetch` → `docs_team-docs_fetch`, cut to fit.
pub fn exposed_name(source: &str, tool: &str) -> String {
    let name = format!("docs_{}_{}", sanitize(source), sanitize(tool));
    name.chars().take(NAME_MAX).collect()
}

/// One forwarded tool.
#[derive(Debug, Clone, PartialEq)]
pub struct DocTool {
    pub exposed: String,
    pub url: String,
    pub token: Option<String>,
    pub tool: String,
    /// The definition shown to the agent: the server's, renamed.
    pub def: Value,
}

/// The reading tools of every source, and a note per source that couldn't be
/// asked (left out whole).
pub fn read_tools(servers: &[AgentServer], list: impl Fn(&str, Option<&str>) -> Result<Vec<McpTool>, String>) -> (Vec<DocTool>, Vec<String>) {
    let (mut tools, mut notes) = (Vec::new(), Vec::new());
    for server in servers {
        match list(&server.url, server.token.as_deref()) {
            Ok(list) => {
                for tool in list.into_iter().filter(only_reads) {
                    let exposed = exposed_name(&server.name, &tool.name);
                    if tools.iter().any(|t: &DocTool| t.exposed == exposed) {
                        continue;
                    }
                    let mut def = tool.def.clone();
                    def["name"] = Value::String(exposed.clone());
                    let description = def.get("description").and_then(Value::as_str).unwrap_or("").to_string();
                    def["description"] = Value::String(format!("[{} · read-only] {description}", server.name));
                    if !def.get("inputSchema").is_some_and(Value::is_object) {
                        def["inputSchema"] = serde_json::json!({ "type": "object" });
                    }
                    tools.push(DocTool { exposed, url: server.url.clone(), token: server.token.clone(), tool: tool.name, def });
                }
            }
            Err(e) => notes.push(format!("{}: {e}", server.name)),
        }
    }
    (tools, notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(name: &str, read_only: Option<bool>) -> McpTool {
        McpTool { name: name.into(), read_only, def: json!({ "name": name, "description": "d", "inputSchema": { "type": "object" } }) }
    }

    #[test]
    fn only_what_reads_and_nothing_new() {
        assert!(only_reads(&tool("search", Some(true))));
        assert!(only_reads(&tool("fetch", None)), "a known read of an unannotated server");
        assert!(!only_reads(&tool("create_document", Some(true))), "the verb wins over a wrong hint");
        assert!(!only_reads(&tool("list_documents", Some(false))));
        assert!(!only_reads(&tool("summarize_everything", None)), "unknown stays out");
    }

    #[test]
    fn forwards_reads_renamed_and_skips_a_source_that_fails() {
        let servers = vec![
            AgentServer { name: "team docs".into(), url: "https://docs.example.com/mcp".into(), token: Some("t".into()) },
            AgentServer { name: "down".into(), url: "https://down.example.com/mcp".into(), token: None },
        ];
        let (tools, notes) = read_tools(&servers, |url, _| {
            if url.contains("down") {
                Err("no answer".into())
            } else {
                Ok(vec![tool("fetch", None), tool("create_document", None), tool("search", Some(true))])
            }
        });
        let names: Vec<&str> = tools.iter().map(|t| t.exposed.as_str()).collect();
        assert_eq!(names, vec!["docs_team_docs_fetch", "docs_team_docs_search"]);
        assert_eq!(tools[0].tool, "fetch");
        assert_eq!(tools[0].def["name"], "docs_team_docs_fetch");
        assert!(tools[0].def["description"].as_str().unwrap().starts_with("[team docs · read-only]"));
        assert_eq!(notes, vec!["down: no answer"]);
        assert!(exposed_name(&"x".repeat(80), "fetch").len() <= NAME_MAX);
    }

    /// A docs server on a real socket: lists three tools (one as SSE), and
    /// answers a call. Only the reading ones come through, and a call reaches
    /// the server with its token.
    #[test]
    fn lists_and_forwards_over_http() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://127.0.0.1:{}/mcp", listener.local_addr().unwrap().port());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = vec![0u8; 65536];
                let mut req = String::new();
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 { break; }
                    req.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if let Some((head, body)) = req.split_once("\r\n\r\n") {
                        let len = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap())).unwrap_or(0);
                        if body.len() >= len { break; }
                    }
                }
                let (head, body) = req.split_once("\r\n\r\n").unwrap_or((&req, ""));
                let msg: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                let method = msg["method"].as_str().unwrap_or("").to_string();
                log.lock().unwrap().push(format!("{method} auth={}", head.contains("Bearer secret-docs")));
                let (ctype, payload) = match method.as_str() {
                    "initialize" => ("application/json", json!({"jsonrpc":"2.0","id":1,"result":{"serverInfo":{"name":"docs"},"capabilities":{}}}).to_string()),
                    "tools/list" => ("text/event-stream", format!("event: message\ndata: {}\n\n", json!({"jsonrpc":"2.0","id":2,"result":{"tools":[
                        {"name":"search","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object"}},
                        {"name":"create_document","inputSchema":{"type":"object"}},
                        {"name":"new_thing","inputSchema":{"type":"object"}}]}}))),
                    "tools/call" => ("application/json", json!({"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":format!("found {}", msg["params"]["arguments"]["q"])}]}}).to_string()),
                    _ => ("application/json", String::new()),
                };
                let status = if payload.is_empty() { "202 Accepted" } else { "200 OK" };
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nMcp-Session-Id: s1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len());
            }
        });
        let servers = vec![AgentServer { name: "docs".into(), url: url.clone(), token: Some("secret-docs".into()) }];
        let (tools, notes) = read_tools(&servers, crate::knowledge_sources::mcp::list_tools);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(tools.iter().map(|t| t.exposed.as_str()).collect::<Vec<_>>(), vec!["docs_docs_search"]);
        let result = crate::knowledge_sources::mcp::call_tool(&tools[0].url, tools[0].token.as_deref(), &tools[0].tool, &json!({"q": "rutas"})).unwrap();
        assert_eq!(result["content"][0]["text"], "found \"rutas\"");
        let seen = seen.lock().unwrap();
        assert!(seen.iter().all(|s| s.ends_with("auth=true")), "{seen:?}");
        assert!(seen.iter().any(|s| s.starts_with("tools/call")));
    }
}
