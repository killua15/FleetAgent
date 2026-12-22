//! Any knowledge tool that speaks MCP over HTTP — Notion's, Confluence's, a
//! BookStack bridge — reached by URL and, when it wants one, a bearer token.
//!
//! The door for "my team uses something else": Hangar knows nothing about the
//! tool beyond its MCP endpoint, so all it can do is hand that endpoint to the
//! agents. That is the main thing anyway.

use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(20);

pub fn normalize_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim().trim_end_matches('/');
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err("the MCP address has to start with https:// — e.g. https://mcp.acme.com/mcp".to_string());
    }
    Ok(trimmed.to_string())
}

const PROTOCOL: &str = "2025-06-18";

/// A tool as the server announces it.
#[derive(Debug, Clone, PartialEq)]
pub struct McpTool {
    pub name: String,
    /// Its `readOnlyHint`, when the server gives one.
    pub read_only: Option<bool>,
    /// The whole definition (description, input schema), to show it again.
    pub def: serde_json::Value,
}

/// One JSON-RPC message to the server, with its session when it handed one
/// out. Returns the body and that session id.
fn send(url: &str, token: Option<&str>, session: Option<&str>, body: &serde_json::Value) -> Result<(String, Option<String>), String> {
    let client = reqwest::blocking::Client::builder().timeout(TIMEOUT).build().map_err(|e| format!("could not start an HTTP client: {e}"))?;
    let mut request = client.post(url).header("Accept", "application/json, text/event-stream").json(body);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if let Some(session) = session {
        request = request.header("Mcp-Session-Id", session).header("MCP-Protocol-Version", PROTOCOL);
    }
    let response = request.send().map_err(|e| {
        if e.is_timeout() {
            "the MCP server didn't answer in time".to_string()
        } else if e.is_connect() {
            format!("couldn't reach {url} — check the address and the network")
        } else {
            format!("request to the MCP server failed: {e}")
        }
    })?;
    let status = response.status();
    let session = response.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()).map(str::to_string);
    let text = response.text().unwrap_or_default();
    match status.as_u16() {
        200..=299 => Ok((text, session)),
        401 | 403 => Err(if token.is_some() {
            "the MCP server refused that token".to_string()
        } else {
            "the MCP server wants a token — paste one".to_string()
        }),
        404 | 405 => Err(format!("{url} doesn't answer MCP requests — is this the server's MCP endpoint?")),
        code => Err(format!("the MCP server answered {code}: {}", text.trim())),
    }
}

fn initialize(url: &str, token: Option<&str>) -> Result<(String, Option<String>), String> {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": { "name": "hangar", "version": env!("CARGO_PKG_VERSION") } }
    });
    send(url, token, None, &body)
}

/// A session ready for requests: initialized, and told so.
fn open_session(url: &str, token: Option<&str>) -> Result<Option<String>, String> {
    let (_, session) = initialize(url, token)?;
    let _ = send(url, token, session.as_deref(), &serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    Ok(session)
}

/// Sends `initialize` and reads the server's name back — proof that the URL is
/// an MCP server and that it takes the token, before anything is stored.
pub fn verify(url: &str, token: Option<&str>) -> Result<String, String> {
    let (text, _) = initialize(url, token)?;
    Ok(server_name(&text).unwrap_or_else(|| "MCP server".to_string()))
}

/// The tools the server offers. Lists them and calls none.
pub fn list_tools(url: &str, token: Option<&str>) -> Result<Vec<McpTool>, String> {
    let session = open_session(url, token)?;
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    // A few pages at most: a server with hundreds of tools is not a wiki.
    for page in 0..10 {
        let params = cursor.as_ref().map(|c| serde_json::json!({ "cursor": c })).unwrap_or_else(|| serde_json::json!({}));
        let (text, _) = send(url, token, session.as_deref(), &serde_json::json!({ "jsonrpc": "2.0", "id": page + 2, "method": "tools/list", "params": params }))?;
        let answer = parse_answer(&text).ok_or("the MCP server's tool list isn't readable")?;
        tools.extend(parse_tools(&answer).ok_or("the MCP server didn't list its tools")?);
        cursor = answer.pointer("/result/nextCursor").and_then(|c| c.as_str()).filter(|c| !c.is_empty()).map(str::to_string);
        if cursor.is_none() {
            return Ok(tools);
        }
    }
    Err("the MCP server lists too many tools".to_string())
}

/// Calls one tool and returns the server's `result` object as it came.
pub fn call_tool(url: &str, token: Option<&str>, name: &str, arguments: &serde_json::Value) -> Result<serde_json::Value, String> {
    let session = open_session(url, token)?;
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
    let (text, _) = send(url, token, session.as_deref(), &body)?;
    let answer = parse_answer(&text).ok_or("the MCP server's answer isn't readable")?;
    if let Some(error) = answer.get("error") {
        return Err(error.get("message").and_then(|m| m.as_str()).unwrap_or("the MCP server returned an error").to_string());
    }
    answer.get("result").cloned().ok_or_else(|| "the MCP server returned no result".to_string())
}

fn parse_tools(answer: &serde_json::Value) -> Option<Vec<McpTool>> {
    Some(
        answer
            .pointer("/result/tools")?
            .as_array()?
            .iter()
            .filter_map(|t| {
                Some(McpTool { name: t.get("name")?.as_str()?.to_string(), read_only: t.pointer("/annotations/readOnlyHint").and_then(|h| h.as_bool()), def: t.clone() })
            })
            .collect(),
    )
}

/// An answer comes back as plain JSON or as an SSE stream, depending on the
/// server.
fn parse_answer(body: &str) -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(body.trim()).ok().or_else(|| {
        body.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str::<serde_json::Value>(data.trim()).ok())
            .find(|v| v.get("result").is_some() || v.get("error").is_some())
    })
}

/// The `serverInfo.name` out of an `initialize` answer.
fn server_name(body: &str) -> Option<String> {
    parse_answer(body)?.pointer("/result/serverInfo/name").and_then(|v| v.as_str()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_name_is_read_from_json_or_from_an_event_stream() {
        let json = r#"{"jsonrpc":"2.0","id":1,"result":{"serverInfo":{"name":"outline","version":"1"}}}"#;
        assert_eq!(server_name(json).as_deref(), Some("outline"));
        let sse = format!("event: message\ndata: {json}\n\n");
        assert_eq!(server_name(&sse).as_deref(), Some("outline"));
        assert_eq!(server_name("not json"), None);
    }

    #[test]
    fn tools_come_with_their_read_only_hint() {
        let json = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"fetch","annotations":{"readOnlyHint":true}},{"name":"create_document","annotations":{"readOnlyHint":false}},{"name":"odd"}]}}"#;
        let tools = parse_tools(&parse_answer(&format!("event: message\ndata: {json}\n\n")).unwrap()).unwrap();
        assert_eq!(tools.iter().map(|t| (t.name.as_str(), t.read_only)).collect::<Vec<_>>(), vec![("fetch", Some(true)), ("create_document", Some(false)), ("odd", None)]);
        assert!(parse_tools(&serde_json::json!({"error": {}})).is_none(), "an error isn't an empty list");
    }
}
