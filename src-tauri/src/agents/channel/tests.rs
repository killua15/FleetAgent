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
