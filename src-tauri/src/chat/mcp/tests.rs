use super::*;
use std::sync::{Arc, Mutex};

#[derive(Default, Clone)]
struct FakeNet {
    sent: Arc<Mutex<Vec<(String, String, Message)>>>,
}

impl Net for FakeNet {
    fn send(&self, s: &Stored, secret: &str, msg: &Message) -> Result<(), String> {
        self.sent.lock().unwrap().push((s.label.clone(), secret.to_string(), msg.clone()));
        Ok(())
    }
    fn read(&self, _s: &Stored, _secret: &str, limit: u64) -> Result<Vec<Value>, String> {
        Ok((0..limit.min(2)).map(|i| json!({ "from": "ana", "text": format!("m{i}"), "at": "" })).collect())
    }
}

/// A database with three connections: Slack bot open to agents, Telegram
/// open to agents, Discord not open.
/// Removes its directory when dropped.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn db() -> (Scratch, PathBuf) {
    let dir = std::env::temp_dir().join(format!("hangar-chat-mcp-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("hangar.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE app_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);").unwrap();
    conn.execute("INSERT INTO app_settings (key, value) VALUES ('bridge.machine_name', 'Mac mini')", []).unwrap();
    super::super::ensure_tables(&conn).unwrap();
    for (id, kind, label, config) in [
        ("c1", "slack", "#equipo", json!({ "mode": "bot", "channelId": "C1", "events": [], "agents": true })),
        ("c2", "telegram", "Móvil", json!({ "mode": "bot", "channelId": "42", "events": [], "agents": true })),
        ("c3", "discord", "#privado", json!({ "mode": "bot", "channelId": "9", "events": [] })),
    ] {
        conn.execute(
            "INSERT INTO chat_connections (id, kind, label, credential_ref, config_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 'x')",
            rusqlite::params![id, kind, label, format!("chat-connection-{id}"), config.to_string()],
        )
        .unwrap();
    }
    (Scratch(dir), path)
}

fn server(path: PathBuf, net: FakeNet) -> Server {
    Server { db: path, place: Some("tms-api".into()), secret: Box::new(|r| Ok(format!("secret-of-{r}"))), net: Box::new(net) }
}

fn rpc(server: &Server, lines: &[Value]) -> Vec<Value> {
    let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let mut out = Vec::new();
    serve(server, input.as_bytes(), &mut out);
    String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[test]
fn the_handshake_lists_the_three_tools_and_ignores_notifications() {
    let (_d, path) = db();
    let s = server(path, FakeNet::default());
    let answers = rpc(
        &s,
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "nope" }),
        ],
    );
    assert_eq!(answers.len(), 3, "a notification gets no answer");
    assert_eq!(answers[0]["result"]["serverInfo"]["name"], NAME);
    let names: Vec<&str> = answers[1]["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["list_chats", "send_chat_message", "read_chat_messages"]);
    assert_eq!(answers[2]["error"]["code"], -32601);
}

#[test]
fn agents_see_only_the_chats_opened_to_them_and_post_signed() {
    let (_d, path) = db();
    let net = FakeNet::default();
    let s = server(path, net.clone());
    let chats = s.call("list_chats", &json!({})).unwrap();
    let labels: Vec<&str> = chats.as_array().unwrap().iter().map(|c| c["chat"].as_str().unwrap()).collect();
    assert_eq!(labels, vec!["#equipo", "Móvil"]);
    assert_eq!(chats[0]["can_read"], true);
    assert_eq!(chats[1]["can_read"], false);

    s.call("send_chat_message", &json!({ "chat": "MÓVIL", "text": "  build verde  " })).unwrap_err();
    s.call("send_chat_message", &json!({ "chat": "Móvil", "text": "  build verde  " })).unwrap();
    let sent = net.sent.lock().unwrap();
    assert_eq!(sent[0].0, "Móvil");
    assert_eq!(sent[0].1, "secret-of-chat-connection-c2", "the secret comes from the keychain, by its ref");
    assert_eq!(sent[0].2.body, "build verde");
    assert_eq!(sent[0].2.footer, "Hangar · Mac mini · tms-api");
    drop(sent);

    let err = s.call("send_chat_message", &json!({ "chat": "#privado", "text": "x" })).unwrap_err();
    assert!(err.contains("#equipo, Móvil"), "{err}");
    assert!(s.call("send_chat_message", &json!({ "chat": "#equipo", "text": "   " })).is_err());
}

#[test]
fn only_slack_and_discord_bots_are_read() {
    let (_d, path) = db();
    let s = server(path, FakeNet::default());
    assert_eq!(s.call("read_chat_messages", &json!({ "chat": "#equipo", "limit": 500 })).unwrap().as_array().unwrap().len(), 2);
    assert!(s.call("read_chat_messages", &json!({ "chat": "Móvil" })).unwrap_err().contains("can't be read"));
    // Through JSON-RPC, a tool error is a result with isError, not a protocol error.
    let a = rpc(&s, &[json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "read_chat_messages", "arguments": { "chat": "Móvil" } } })]);
    assert_eq!(a[0]["result"]["isError"], true);
}

#[test]
fn history_comes_oldest_first() {
    let slack = json!({ "messages": [{ "user": "U2", "text": "new", "ts": "2" }, { "user": "U1", "text": "old", "ts": "1" }] });
    assert_eq!(slack_history(&slack)[0]["text"], "old");
    let discord = json!([{ "author": { "username": "b" }, "content": "new" }, { "author": { "username": "a" }, "content": "old" }]);
    assert_eq!(discord_history(&discord)[0]["from"], "a");
}

#[test]
fn the_agent_config_starts_the_server_with_no_secret() {
    let server = crate::agent_mcp::StdioServer { name: NAME.into(), command: "/Applications/Hangar.app/Contents/MacOS/hangar".into(), args: args(Path::new("/data/hangar.db"), Some("/Users/x/.hangar-dev")) };
    let json = crate::agent_mcp::config_json_with(None, &[], std::slice::from_ref(&server)).unwrap();
    let v: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["mcpServers"][NAME]["type"], "stdio");
    assert_eq!(v["mcpServers"][NAME]["args"], json!(["--chat-mcp", "--db", "/data/hangar.db", "--data-dir", "/Users/x/.hangar-dev"]));
    assert!(!json.contains("secret") && !json.contains("xoxb") && !json.contains("token"));
    let codex = crate::agent_mcp::codex_args_with(&[], &[server]);
    assert_eq!(codex[1], "mcp_servers.hangar-chat.command=\"/Applications/Hangar.app/Contents/MacOS/hangar\"");
    assert_eq!(codex[3], "mcp_servers.hangar-chat.args=[\"--chat-mcp\", \"--db\", \"/data/hangar.db\", \"--data-dir\", \"/Users/x/.hangar-dev\"]");
    assert_eq!(args(Path::new("/d.db"), None), vec!["--chat-mcp", "--db", "/d.db"], "no data dir when Hangar uses the default one");
}

#[test]
fn no_chat_open_to_agents_means_no_server() {
    let (_d, path) = db();
    let conn = Connection::open(&path).unwrap();
    assert!(crate::agent_mcp::chat_server(&conn, &path).is_some());
    conn.execute("UPDATE chat_connections SET enabled = 0", []).unwrap();
    assert!(crate::agent_mcp::chat_server(&conn, &path).is_none());
}
