use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Hangar as the channel sees it, recording what it was asked.
#[derive(Default)]
struct Fake {
    posts: Mutex<Vec<(String, Value)>>,
    waits: AtomicUsize,
}

impl Hangar for Fake {
    fn post(&self, path: &str, body: &Value, _: Duration) -> Result<Value, String> {
        self.posts.lock().unwrap().push((path.to_string(), body.clone()));
        match path {
            "/channel/wait" if self.waits.fetch_add(1, Ordering::SeqCst) == 0 => Ok(json!({ "events": [
                message_event(&Party::agent("a1", "MR Analyzer"), "!413 tiene 2 hilos: arréglalos"),
                { "type": "permission", "request_id": "abcde", "behavior": "allow" }
            ] })),
            "/channel/wait" => {
                std::thread::sleep(Duration::from_millis(30));
                Ok(json!({ "events": [] }))
            }
            "/channel/reply" => Ok(json!({ "ok": true, "text": "delivered to Dev TMS" })),
            _ => Ok(json!({ "ok": true })),
        }
    }
}

#[derive(Clone, Default)]
struct Out(Arc<Mutex<Vec<u8>>>);

impl Write for Out {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn rpc(id: i64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

#[test]
fn it_is_a_channel_with_permission_relay_and_a_reply_tool() {
    let fake = Fake::default();
    let init = handle_rpc(&fake, &rpc(1, "initialize", json!({ "protocolVersion": "2025-06-18" }))).unwrap();
    let caps = &init["result"]["capabilities"];
    assert!(caps["experimental"]["claude/channel"].is_object());
    assert!(caps["experimental"]["claude/channel/permission"].is_object());
    assert!(init["result"]["instructions"].as_str().unwrap().contains("reply"));
    let tools = handle_rpc(&fake, &rpc(2, "tools/list", json!({}))).unwrap();
    assert_eq!(tools["result"]["tools"][0]["name"], "reply");

    let called = handle_rpc(&fake, &rpc(3, "tools/call", json!({ "name": "reply", "arguments": { "to": "dev-tms", "text": "listo" } }))).unwrap();
    assert_eq!(called["result"]["isError"], false);
    assert_eq!(called["result"]["content"][0]["text"], "delivered to Dev TMS");

    let asked = json!({ "jsonrpc": "2.0", "method": "notifications/claude/channel/permission_request", "params": { "request_id": "abcde", "tool_name": "Bash", "description": "run the tests", "input_preview": "npm test" } });
    assert!(handle_rpc(&fake, &asked).is_none(), "a notification has no answer");
    let posts = fake.posts.lock().unwrap();
    assert_eq!(posts[0].0, "/channel/reply");
    assert_eq!(posts[1], ("/channel/permission".to_string(), json!({ "request_id": "abcde", "tool_name": "Bash", "description": "run the tests", "input_preview": "npm test" })));
}

#[test]
fn hangar_s_mailbox_becomes_channel_notifications() {
    let out = Out::default();
    let writer: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(Box::new(out.clone())));
    let input = [rpc(1, "initialize", json!({})), json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })].iter().map(|v| v.to_string()).collect::<Vec<_>>().join("\n");
    serve(Arc::new(Fake::default()), std::io::Cursor::new(input), writer);
    std::thread::sleep(Duration::from_millis(200));
    let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let pushed = lines.iter().find(|l| l["method"] == "notifications/claude/channel").expect("the message");
    assert_eq!(pushed["params"]["content"], "!413 tiene 2 hilos: arréglalos");
    assert_eq!(pushed["params"]["meta"]["from"], "MR Analyzer");
    assert_eq!(pushed["params"]["meta"]["reply_to"], "a1");
    let verdict = lines.iter().find(|l| l["method"] == "notifications/claude/channel/permission").expect("the verdict");
    assert_eq!(verdict["params"], json!({ "request_id": "abcde", "behavior": "allow" }));
}

#[test]
fn the_mailbox_waits_delivers_and_knows_who_listens() {
    let t = "test-terminal-mailbox";
    assert!(!connected(t));
    assert!(wait(t, Duration::from_millis(10)).is_empty());
    assert!(connected(t), "it polled");
    let waiter = std::thread::spawn(move || wait(t, Duration::from_secs(5)));
    std::thread::sleep(Duration::from_millis(50));
    push(t, json!({ "type": "message", "content": "hola" }));
    let got = waiter.join().unwrap();
    assert_eq!(got.len(), 1, "woken by the push, not by the timeout");
    forget(t);
    assert!(!connected(t));
}

#[test]
fn the_development_channel_dialog_is_recognised_through_the_escapes() {
    let screen = "\u{1b}[1mWARNING:\u{1b}[0m Loading\u{1b}[2Cdevelopment\u{1b}[2Cchannels\n❯ 1. I am using this for local development\n  2. Exit";
    assert!(is_dev_prompt(&crate::auto_continue::plain_text(screen.as_bytes())));
    assert!(is_dev_prompt("Loadingdevelopmentchannels"));
    assert!(!is_dev_prompt("Do you trust the files in this folder?"));
}

#[test]
fn it_loads_with_the_flag_and_its_token_from_the_environment() {
    assert_eq!(launch_args(), vec!["--dangerously-load-development-channels".to_string(), "server:hangar-channel".to_string()]);
    let entry = server_entry(4242).unwrap();
    assert_eq!(entry["type"], "stdio");
    assert_eq!(entry["args"], json!([FLAG, "--port", "4242"]));
    assert_eq!(entry["env"]["HANGAR_MCP_TOKEN"], "${HANGAR_MCP_TOKEN}", "the token never goes in the file");
}

/// A Team or Enterprise account without `channelsEnabled` drops channel
/// messages: Hangar must know, and type them instead.
#[test]
fn a_team_account_without_channels_is_blocked() {
    let dir = std::env::temp_dir().join(format!("hangar-channel-policy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(!blocked_by_policy(&dir), "no profile: nothing to say");
    std::fs::write(dir.join(".claude.json"), r#"{"oauthAccount":{"organizationType":"claude_pro"}}"#).unwrap();
    assert!(!blocked_by_policy(&dir), "a personal plan has channels");
    std::fs::write(dir.join(".claude.json"), r#"{"oauthAccount":{"organizationType":"claude_team"}}"#).unwrap();
    std::fs::write(dir.join("remote-settings.json"), "{}").unwrap();
    assert!(blocked_by_policy(&dir), "Team without channelsEnabled");
    std::fs::write(dir.join("remote-settings.json"), r#"{"channelsEnabled":true}"#).unwrap();
    assert!(!blocked_by_policy(&dir), "the admin turned them on");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn claude_codes_notice_and_a_dropped_terminal_is_not_connected() {
    assert!(is_dropped_notice(&crate::auto_continue::plain_text("Channels (experimental) · hangar-channel  blocked by org\u{1b}[2C policy".as_bytes())));
    assert!(is_dropped_notice("Inbound messages will be silently dropped"));
    assert!(!is_dropped_notice("Loading development channels"));

    let id = "t-dropped-test";
    let _ = wait(id, Duration::from_millis(1));
    assert!(connected(id), "it polled");
    assert!(mark_dropped(id) && !mark_dropped(id), "true only the first time");
    assert!(!connected(id), "dropped: messages are typed");
    forget(id);
    assert!(!is_dropped(id));
}

#[test]
fn a_chat_party_is_the_user_with_its_chat() {
    let p = Party::user_chat("Telegram");
    assert_eq!((p.kind.as_str(), p.id.as_str(), p.label.as_str()), ("user", CHAT, "Telegram"));
    assert_eq!(crate::chat::kind_label("telegram"), "Telegram");
    crate::chat::dispatch::chatting("agent-chat-test");
    assert!(crate::chat::dispatch::is_chatting("agent-chat-test") && !crate::chat::dispatch::is_chatting("someone-else"));
}

#[test]
fn a_permission_hook_shows_what_is_asked_and_answers_in_claude_codes_shape() {
    assert_eq!(permission_preview(&json!({ "command": "npm run migrate", "description": "x" })), "npm run migrate");
    assert_eq!(permission_preview(&json!({ "file_path": "/repo/a.rs", "old_string": "a" })), "/repo/a.rs");
    assert!(permission_preview(&json!({ "q": "y".repeat(900) })).chars().count() <= 600);
    let allow = permission_decision(true);
    assert_eq!(allow["hookSpecificOutput"]["hookEventName"], "PermissionRequest");
    assert_eq!(allow["hookSpecificOutput"]["decision"]["behavior"], "allow");
    let deny = permission_decision(false);
    assert_eq!(deny["hookSpecificOutput"]["decision"]["behavior"], "deny");
    assert!(deny["hookSpecificOutput"]["decision"]["message"].as_str().unwrap().contains("denied"));
    let hooks = crate::agents::mcp::hooks(4242);
    assert!(hooks["PermissionRequest"][0]["hooks"][0]["command"].as_str().unwrap().contains("/permission"));
}

/// The user's ✅ (from a chat or the inbox) is the only way it's allowed;
/// unanswered, nothing is decided and the terminal shows its own dialog.
#[test]
fn a_permission_hook_waits_for_the_user_and_leaves_the_dialog_when_unanswered() {
    use tauri::Manager;
    let app = tauri::test::mock_app();
    app.manage(crate::permission_bridge::PendingApprovals::new());
    let grant = Grant { agent_id: "a1".into(), agent_name: "Dev TMS".into(), terminal_id: "t-hook-test".into(), ..Default::default() };
    let input = json!({ "tool_name": "Bash", "tool_input": { "command": "ls" } });

    assert!(permission_hook(app.handle(), &grant, &input, Duration::from_millis(50)).is_none(), "nobody answered");
    assert!(pending_permissions().iter().all(|p| p.terminal_id != "t-hook-test"), "taken out of the inbox");

    let (handle, g, i) = (app.handle().clone(), grant.clone(), input.clone());
    let worker = std::thread::spawn(move || permission_hook(&handle, &g, &i, Duration::from_secs(5)));
    let deadline = Instant::now() + Duration::from_secs(5);
    let key = loop {
        if let Some(p) = pending_permissions().into_iter().find(|p| p.terminal_id == "t-hook-test") {
            break p.key;
        }
        assert!(Instant::now() < deadline, "it reached the inbox");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(pending_permissions().iter().any(|p| p.key == key && p.tool_name == "Bash" && p.preview == "ls"));
    crate::permission_bridge::respond_to_permission_request_impl(app.handle(), &key, true).unwrap();
    let out = worker.join().unwrap().expect("answered");
    assert_eq!(out["hookSpecificOutput"]["decision"]["behavior"], "allow");
}

/// A permission reads as what the agent wants to do, never as the tool's
/// internal name with raw JSON.
#[test]
fn a_permission_reads_in_plain_words() {
    let (title, body) = permission_text("Dev TMS", "Bash", "npm test");
    assert_eq!(title, "🔐 Dev TMS quiere ejecutar un comando");
    assert!(body.starts_with("npm test\n\n✅"), "{body}");
    let (title, body) = permission_text("MASTER", "mcp__clickup__update_task", r#"{"task_id":"CU-1","status":"verificar"}"#);
    assert_eq!(title, "🔐 MASTER quiere usar «update task» de clickup");
    assert!(body.contains("• task id: CU-1") && body.contains("• status: verificar"), "{body}");
    let (title, _) = permission_text("Dev", "Edit", r#"{"file_path":"/a/b.rs","old_string":"x"}"#);
    assert_eq!(title, "🔐 Dev quiere modificar un archivo");
    assert_eq!(crate::agents::mcp::own_tools(), vec!["mcp__hangar".to_string(), "mcp__hangar-channel".to_string()]);
}

#[test]
fn hangar_s_own_tools_never_reach_the_user() {
    assert!(own_tool("mcp__hangar__terminal_tail"));
    assert!(own_tool("mcp__hangar-channel__reply"));
    assert!(!own_tool("mcp__clickup__update_task"));
    assert!(!own_tool("Bash"));
    assert!(!own_tool("mcp__hangarx__evil"));
}
