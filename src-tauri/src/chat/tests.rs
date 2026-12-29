use super::*;
use serde_json::json;
use std::collections::HashMap;
use std::time::{Duration, Instant};

fn config(mode: &str, channel: Option<&str>) -> ChatConfig {
    ChatConfig { mode: mode.into(), channel_id: channel.map(str::to_string), events: default_events(), extra: Map::new() }
}

fn msg() -> Message {
    Message { title: "Approval <needed> & now".into(), body: "Dev TMS wants to run `rm -rf build`".into(), footer: "Hangar · Mac mini".into(), buttons: None, topic: None, silent: false }
}

const TG_TOKEN: &str = "123456:ABCDEFGHIJKLMNOPQRSTUVWXYZ";

#[test]
fn each_service_checks_its_address_or_token() {
    assert!(validate("slack", &config("webhook", None), "https://hooks.slack.com/services/T/B/x").is_ok());
    assert!(validate("slack", &config("webhook", None), "https://evil.example/hook").is_err());
    assert!(validate("slack", &config("bot", None), "xoxb-1").unwrap_err().contains("channel"));
    assert!(validate("slack", &config("bot", Some("C01")), "xoxb-1").is_ok());
    assert!(validate("teams", &config("bot", None), "https://x").is_err(), "Teams only by webhook");
    assert!(validate("teams", &config("webhook", None), "https://prod.westus.logic.azure.com/workflows/x").is_ok());
    assert!(validate("discord", &config("webhook", None), "https://discord.com/api/webhooks/1/abc").is_ok());
    assert!(validate("discord", &config("bot", Some("general")), "a-very-long-bot-token-value-here").unwrap_err().contains("id"));
    assert!(validate("telegram", &config("bot", None), TG_TOKEN).unwrap_err().contains("Detectar chat"));
    assert!(validate("telegram", &config("bot", Some("42")), "not-a-token").is_err());
    assert!(validate("telegram", &config("bot", Some("42")), TG_TOKEN).is_ok());
    assert!(validate("google_chat", &config("webhook", None), "https://chat.googleapis.com/v1/spaces/AAA/messages?key=k").is_ok());
    assert!(validate("google_chat", &config("webhook", None), "https://hooks.slack.com/x").is_err());
    assert!(validate("irc", &config("webhook", None), "x").is_err());
    let mut bad = config("webhook", None);
    bad.events.push("everything".into());
    assert!(validate("slack", &bad, "https://hooks.slack.com/x").unwrap_err().contains("everything"));
}

#[test]
fn payloads_are_what_each_service_expects() {
    let slack = request("slack", &config("bot", Some("C01")), "xoxb-1", &msg()).unwrap();
    assert_eq!(slack.url, "https://slack.com/api/chat.postMessage");
    assert_eq!(slack.headers, vec![("Authorization".to_string(), "Bearer xoxb-1".to_string())]);
    assert_eq!(slack.body["text"], "*Approval &lt;needed&gt; &amp; now*\nDev TMS wants to run `rm -rf build`\n_Hangar · Mac mini_");
    assert_eq!(slack.body["channel"], "C01");

    let teams = request("teams", &config("webhook", None), "https://flow", &msg()).unwrap();
    let card = &teams.body["attachments"][0];
    assert_eq!(card["contentType"], "application/vnd.microsoft.card.adaptive");
    assert_eq!(card["content"]["type"], "AdaptiveCard");
    assert_eq!(card["content"]["version"], "1.4");
    assert_eq!(card["content"]["body"][0]["text"], "Approval <needed> & now", "a TextBlock takes plain text");
    assert_eq!(card["content"]["body"][2]["isSubtle"], true);

    let discord = request("discord", &config("bot", Some("123")), "tok", &msg()).unwrap();
    assert_eq!(discord.url, "https://discord.com/api/v10/channels/123/messages");
    assert_eq!(discord.headers[0].1, "Bot tok");
    assert_eq!(discord.body["embeds"][0]["footer"]["text"], "Hangar · Mac mini");
    assert_eq!(discord.body["allowed_mentions"], json!({ "parse": [] }), "nobody gets pinged");

    let tg = request("telegram", &config("bot", Some("-100")), TG_TOKEN, &msg()).unwrap();
    assert_eq!(tg.url, format!("https://api.telegram.org/bot{TG_TOKEN}/sendMessage"));
    assert_eq!(tg.body["parse_mode"], "HTML");
    assert_eq!(tg.body["text"], "<b>Approval &lt;needed&gt; &amp; now</b>\nDev TMS wants to run `rm -rf build`\n<i>Hangar · Mac mini</i>");

    let gchat = request("google_chat", &config("webhook", None), "https://chat.googleapis.com/v1/spaces/A", &msg()).unwrap();
    assert!(gchat.body["text"].as_str().unwrap().ends_with("_Hangar · Mac mini_"));
}

#[test]
fn a_blank_secret_keeps_the_stored_one() {
    assert_eq!(secret_to_use(Some("  new  "), || Some("old".into())), Some("new".into()));
    assert_eq!(secret_to_use(Some("   "), || Some("old".into())), Some("old".into()));
    assert_eq!(secret_to_use(None, || None), None);
}

#[test]
fn notifications_go_by_who_caused_them() {
    use crate::chat::replies::ReplyRef;
    use crate::notifications::Target;
    let c = |kind: &str, target: Option<Target>, reply: Option<ReplyRef>, chatting: bool| dispatch::category(kind, target.as_ref(), reply.as_ref(), chatting);
    // Not yours: PRs, the tracker, the agents on their own.
    assert_eq!(c("pr", Target::new("pr", "x#1"), None, false), Some("pr"));
    assert_eq!(c("task", Target::new("task", "t1"), None, false), Some("task"));
    assert_eq!(c("agent", Target::new("agents", "autonomy"), None, false), Some("auto"), "the chief's rounds");
    assert_eq!(c("task", Target::new("agents", "chief"), None, false), Some("auto"), "the chief proposes");
    assert_eq!(c("task", Target::new("agent", "a1"), None, false), Some("auto"), "a card's notices");
    assert_eq!(c("task", Target::new("deps", "p1"), Some(ReplyRef::Approval("dep:p1:x".into())), false), Some("auto"));
    assert_eq!(c("approval", Target::new("agents", "chief"), Some(ReplyRef::Approval("chief:9".into())), false), Some("auto"), "a proposal you didn't ask for");
    // Yours.
    assert_eq!(c("approval", Target::new("agents", "talk:a1"), Some(ReplyRef::Approval("hook:a:b".into())), false), Some("approval"), "a permission always: it's stopped");
    assert_eq!(c("approval", Target::new("session", "s1"), Some(ReplyRef::Approval("req-1".into())), false), Some("approval"));
    assert_eq!(c("approval", Target::new("agents", "talk:a1"), Some(ReplyRef::Approval("action:7".into())), true), Some("approval"), "a proposal while you talk to it");
    assert_eq!(c("agent", Target::new("agents", "talk:a1"), None, true), Some("agent"), "its answer to you");
    assert_eq!(c("agent", Target::new("agents", "talk:a1"), None, false), Some("auto"), "talking on its own");
    assert_eq!(c("question", Target::new("question", "q1"), None, true), Some("agent"));
    assert_eq!(c("question", Target::new("question", "q1"), None, false), Some("auto"));
    // Elsewhere.
    assert_eq!(c("agent", Target::new("factory", "run1"), None, false), Some("factory"));
    assert_eq!(c("agent", Target::screen("terminal"), None, true), None, "«N terminals waiting» stays on the Mac");
    assert_eq!(c("update", None, None, false), None);
}

#[test]
fn an_answer_is_quiet_only_when_typed_at_the_mac_with_the_user_there() {
    assert!(dispatch::silent(false, Some(30)));
    assert!(!dispatch::silent(false, Some(dispatch::AT_MAC + 1)), "away: it sounds");
    assert!(!dispatch::silent(false, None), "unknown: it sounds");
    assert!(!dispatch::silent(true, Some(5)), "written from the chat: it sounds");
}

#[test]
fn old_connections_go_to_only_yours_once() {
    let mut cfg = config("bot", Some("42"));
    cfg.events = CATEGORIES.iter().filter(|c| **c != "auto").map(|c| c.to_string()).collect();
    assert!(cfg.upgrade_events());
    assert_eq!(cfg.events, vec!["approval", "agent"]);
    cfg.events.push("pr".into());
    assert!(!cfg.upgrade_events(), "once: what the user picks after stays");
    assert_eq!(cfg.events, vec!["approval", "agent", "pr"]);
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(DDL).unwrap();
    let mut old = config("bot", Some("42"));
    old.events = vec!["pr".into(), "task".into()];
    conn.execute("INSERT INTO chat_connections (id, kind, label, credential_ref, config_json, enabled, created_at) VALUES ('a', 'telegram', 'a', 'r', ?1, 1, 'x')", params![serde_json::to_string(&old).unwrap()]).unwrap();
    upgrade_events(&conn).unwrap();
    assert_eq!(stored(&conn).unwrap()[0].config.events, vec!["approval", "agent"]);
}

#[test]
fn the_same_event_for_the_same_target_waits_two_minutes() {
    let mut sent = HashMap::new();
    let t0 = Instant::now();
    assert!(dispatch::first_in_a_while(&mut sent, "agent", "terminal:1", t0));
    assert!(!dispatch::first_in_a_while(&mut sent, "agent", "terminal:1", t0 + Duration::from_secs(60)));
    assert!(dispatch::first_in_a_while(&mut sent, "agent", "terminal:2", t0 + Duration::from_secs(60)), "another target");
    assert!(dispatch::first_in_a_while(&mut sent, "approval", "terminal:1", t0 + Duration::from_secs(60)), "another event");
    assert!(dispatch::first_in_a_while(&mut sent, "agent", "terminal:1", t0 + Duration::from_secs(121)));
}

#[test]
fn only_enabled_connections_that_want_it_get_it_and_the_view_has_no_secret() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    ensure_tables(&conn).unwrap();
    ensure_tables(&conn).unwrap();
    let mut pr_only = config("webhook", None);
    pr_only.events = vec!["pr".into()];
    for (id, enabled, cfg) in [("a", true, config("webhook", None)), ("b", false, config("webhook", None)), ("c", true, pr_only)] {
        conn.execute(
            "INSERT INTO chat_connections (id, kind, label, credential_ref, config_json, enabled, created_at) VALUES (?1, 'slack', ?1, ?2, ?3, ?4, ?1)",
            params![id, format!("chat-connection-{id}"), serde_json::to_string(&cfg).unwrap(), enabled],
        )
        .unwrap();
    }
    let ids = |cat: &str| dispatch::recipients(stored(&conn).unwrap(), cat).into_iter().map(|s| s.id).collect::<Vec<_>>();
    assert_eq!(ids("approval"), vec!["a"]);
    assert_eq!(ids("pr"), vec!["c"]);
    let v = serde_json::to_string(&view(&stored(&conn).unwrap()[0], true)).unwrap();
    assert!(!v.contains("credential") && !v.contains("chat-connection-"), "{v}");
    assert!(v.contains("\"hasCredential\":true"));
}

#[test]
fn telegram_finds_the_chats_that_wrote_to_the_bot() {
    let updates = json!({ "ok": true, "result": [
        { "update_id": 1, "message": { "chat": { "id": 42, "first_name": "Ana", "type": "private" }, "text": "hi" } },
        { "update_id": 2, "message": { "chat": { "id": -100123, "title": "Equipo", "type": "supergroup" }, "text": "x" } },
        { "update_id": 3, "message": { "chat": { "id": 42, "first_name": "Ana" }, "text": "again" } }
    ]});
    let chats = telegram::chats_in(&updates);
    assert_eq!(chats.len(), 2);
    assert_eq!((chats[0].chat_id.as_str(), chats[0].title.as_str()), ("42", "Ana"));
    assert_eq!((chats[1].chat_id.as_str(), chats[1].title.as_str()), ("-100123", "Equipo"));
}
