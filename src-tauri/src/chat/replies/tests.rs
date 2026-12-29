use super::*;
use serde_json::json;

fn config(linked: Option<&str>, chat: &str) -> ChatConfig {
    let mut extra = serde_json::Map::new();
    extra.insert("replies".into(), json!(true));
    if let Some(l) = linked {
        extra.insert("linkedUser".into(), json!(l));
    }
    ChatConfig { mode: "bot".into(), channel_id: Some(chat.into()), events: vec!["approval".into()], extra }
}

fn thread(id: &str, external: &str, kind: &str, reply_ref: &str) -> Thread {
    Thread { id: id.into(), connection_id: "c".into(), external_id: external.into(), kind: kind.into(), reply_ref: reply_ref.into(), title: "t".into(), last_seen: None, created_at: chrono::Utc::now().to_rfc3339() }
}

#[test]
fn only_the_linked_user_in_its_own_chat_decides_or_answers() {
    let cfg = config(Some("7"), "42");
    let threads = vec![thread("th1", "100", "approval", "req-1"), thread("th2", "101", "terminal", "term-9")];
    let press = |from: &str, chat: &str, data: &str| Incoming::Button { from: from.into(), chat: chat.into(), data: data.into(), query_id: "q".into() };
    assert_eq!(decide(&press("7", "42", "y:th1"), &cfg, &threads), Some(Action::Decide { thread: "th1".into(), request_id: "req-1".into(), allow: true }));
    assert_eq!(decide(&press("7", "42", "n:th1"), &cfg, &threads).map(|a| matches!(a, Action::Decide { allow: false, .. })), Some(true));
    assert_eq!(decide(&press("8", "42", "y:th1"), &cfg, &threads), None, "someone else");
    assert_eq!(decide(&press("7", "99", "y:th1"), &cfg, &threads), None, "another chat");
    assert_eq!(decide(&press("7", "42", "y:th2"), &cfg, &threads), None, "not an approval");
    let text = |from: &str, reply_to: Option<&str>| Incoming::Text { from: from.into(), name: "ana".into(), chat: "42".into(), text: " yes, go on ".into(), reply_to: reply_to.map(str::to_string) };
    assert_eq!(decide(&text("7", Some("101")), &cfg, &threads), Some(Action::Answer { thread: "th2".into(), to: ReplyRef::Terminal("term-9".into()), text: "yes, go on".into() }));
    assert_eq!(decide(&text("8", Some("101")), &cfg, &threads), None);
    assert_eq!(decide(&text("7", None), &cfg, &threads), None, "loose text answers nothing");
    let react = |from: &str| Incoming::Reaction { from: from.into(), thread: "th1".into(), allow: false };
    assert!(matches!(decide(&react("7"), &cfg, &threads), Some(Action::Decide { allow: false, .. })));
    assert_eq!(decide(&react("8"), &cfg, &threads), None);
}

#[test]
fn whoever_says_the_word_while_linking_is_linked_and_nobody_else() {
    let cfg = config(None, "42");
    let threads = vec![thread("l1", "200", "link", "")];
    let say = |text: &str, reply_to: Option<&str>| Incoming::Text { from: "7".into(), name: "@ana".into(), chat: "42".into(), text: text.into(), reply_to: reply_to.map(str::to_string) };
    assert_eq!(decide(&say("Hangar", Some("200")), &cfg, &threads), Some(Action::Link { thread: "l1".into(), user: "7".into(), name: "@ana".into() }));
    assert!(decide(&say("hangar", None), &cfg, &threads).is_some(), "Telegram: a plain message in the chat");
    assert_eq!(decide(&say("hola", Some("200")), &cfg, &threads), None);
    assert_eq!(decide(&say("hangar", Some("999")), &cfg, &threads), None, "a reply to something else");
    assert_eq!(decide(&say("hangar", Some("200")), &cfg, &[]), None, "no link request open");
}

#[test]
fn telegram_updates_become_buttons_and_replies() {
    let updates = json!({ "ok": true, "result": [
        { "update_id": 10, "callback_query": { "id": "cq1", "from": { "id": 7 }, "message": { "message_id": 100, "chat": { "id": 42 } }, "data": "y:th1" } },
        { "update_id": 11, "message": { "message_id": 102, "from": { "id": 7, "username": "ana" }, "chat": { "id": 42 }, "text": "continue", "reply_to_message": { "message_id": 101 } } },
        { "update_id": 12, "message": { "message_id": 103, "from": { "id": 7 }, "chat": { "id": 42 } } }
    ]});
    let (incoming, next) = telegram_updates(&updates);
    assert_eq!(next, Some(13));
    assert_eq!(incoming[0], Incoming::Button { from: "7".into(), chat: "42".into(), data: "y:th1".into(), query_id: "cq1".into() });
    assert_eq!(incoming[1], Incoming::Text { from: "7".into(), name: "@ana".into(), chat: "42".into(), text: "continue".into(), reply_to: Some("101".into()) });
    assert_eq!(incoming.len(), 2, "a message without text is skipped");
}

#[test]
fn slack_reactions_and_thread_replies() {
    let r = json!({ "ok": true, "message": { "reactions": [ { "name": "white_check_mark", "users": ["U1", "U2"] }, { "name": "x", "users": ["U3"] }, { "name": "eyes", "users": ["U1"] } ] } });
    let got = slack_reactions(&r, "th1");
    assert_eq!(got.len(), 3);
    assert_eq!(got[2], Incoming::Reaction { from: "U3".into(), thread: "th1".into(), allow: false });
    let replies = json!({ "ok": true, "messages": [
        { "ts": "100.1", "text": "parent", "bot_id": "B1" },
        { "ts": "100.2", "user": "U1", "text": "old" },
        { "ts": "100.3", "user": "U1", "text": "go on" },
        { "ts": "100.4", "bot_id": "B1", "text": "bot echo" }
    ]});
    let (incoming, newest) = slack_replies(&replies, "100.1", "C1", Some("100.2"));
    assert_eq!(incoming, vec![Incoming::Text { from: "U1".into(), name: "U1".into(), chat: "C1".into(), text: "go on".into(), reply_to: Some("100.1".into()) }]);
    assert_eq!(newest.as_deref(), Some("100.3"));
}

#[test]
fn discord_reactors_and_replies() {
    let users = json!([{ "id": "11" }, { "id": "12" }]);
    assert_eq!(discord_reactors(&users, "th1", true).len(), 2);
    let msgs = json!([
        { "id": "305", "author": { "id": "11", "username": "ana" }, "content": "yes", "message_reference": { "message_id": "300" } },
        { "id": "306", "author": { "id": "11" }, "content": "other", "message_reference": { "message_id": "299" } },
        { "id": "307", "author": { "id": "99", "bot": true }, "content": "bot" }
    ]);
    let (incoming, newest) = discord_replies(&msgs, "300", "C");
    assert_eq!(incoming, vec![Incoming::Text { from: "11".into(), name: "ana".into(), chat: "C".into(), text: "yes".into(), reply_to: Some("300".into()) }]);
    assert_eq!(newest.as_deref(), Some("307"));
}

#[test]
fn threads_expire_by_kind_and_only_linked_bots_with_replies_on_answer() {
    let now = chrono::Utc::now();
    let mut t = thread("a", "1", "approval", "r");
    t.created_at = (now - chrono::Duration::minutes(31)).to_rfc3339();
    assert!(expired(&t, now));
    t.kind = "terminal".into();
    assert!(!expired(&t, now), "an answer is taken for a day");
    t.kind = "link".into();
    assert!(expired(&t, now));

    let s = |kind: &str, mode: &str, linked: Option<&str>, replies: bool| {
        let mut c = config(linked, "42");
        c.mode = mode.into();
        c.extra.insert("replies".into(), json!(replies));
        Stored { id: "c".into(), kind: kind.into(), label: "x".into(), credential_ref: "r".into(), config: c, enabled: true, created_at: "x".into() }
    };
    assert!(answers(&s("telegram", "bot", Some("7"), true)));
    assert!(!answers(&s("telegram", "bot", None, true)), "nobody linked");
    assert!(!answers(&s("telegram", "bot", Some("7"), false)), "off");
    assert!(!answers(&s("slack", "webhook", Some("7"), true)), "a webhook can't read");
    assert!(!answers(&s("teams", "webhook", Some("7"), true)));
    assert!(answers(&s("discord", "bot", Some("7"), true)));
}

#[test]
fn threads_are_recorded_closed_and_unlinking_closes_them() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    super::super::ensure_tables(&conn).unwrap();
    let cfg = config(Some("7"), "42");
    conn.execute("INSERT INTO chat_connections (id, kind, label, credential_ref, config_json, created_at) VALUES ('c', 'telegram', 'tg', 'r', ?1, 'x')", params![serde_json::to_string(&cfg).unwrap()]).unwrap();
    record(&conn, "th1", "c", "100", "approval", "req-1", "Approve").unwrap();
    record(&conn, "th2", "c", "101", "session", "s1", "Finished").unwrap();
    assert!(has_thread(&conn, "c", &ReplyRef::Approval("req-1".into())));
    close(&conn, "th1").unwrap();
    assert_eq!(open_threads(&conn, "c").unwrap().iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["th2"]);
    unlink(&conn, "c").unwrap();
    assert!(open_threads(&conn, "c").unwrap().is_empty());
    assert!(linked_user(&super::super::stored(&conn).unwrap()[0].config).is_none());
}

#[test]
fn a_telegram_approval_carries_its_buttons() {
    let cfg = config(Some("7"), "42");
    let msg = Message { title: "Approve".into(), body: "b".into(), footer: "f".into(), buttons: Some(("y:th1".into(), "n:th1".into())), topic: None, silent: false };
    let req = super::super::request("telegram", &cfg, "123456:ABCDEFGHIJKLMNOPQRSTUVWXYZ", &msg).unwrap();
    assert_eq!(req.body["reply_markup"]["inline_keyboard"][0][0]["callback_data"], "y:th1");
    assert_eq!(super::super::external_id("telegram", &json!({ "ok": true, "result": { "message_id": 100 } })).as_deref(), Some("100"));
    assert_eq!(super::super::external_id("slack", &json!({ "ok": true, "ts": "17.5" })).as_deref(), Some("17.5"));
}

/// Spec 14: an agent's topic. Loose text there goes to the topic's agent;
/// in the general topic, to the chief; with topics off, nowhere.
#[test]
fn text_in_an_agent_s_topic_is_for_that_agent() {
    let updates = json!({ "result": [
        { "update_id": 5, "message": { "message_id": 900, "message_thread_id": 321, "is_topic_message": true, "reply_to_message": { "message_id": 321 }, "from": { "id": 7, "username": "ana" }, "chat": { "id": 42 }, "text": "prioriza CE-3.2" } },
        { "update_id": 6, "message": { "message_id": 901, "from": { "id": 7 }, "chat": { "id": 42 }, "text": "¿cómo vamos?" } }
    ] });
    let (incoming, _) = telegram_updates(&updates);
    assert_eq!(incoming[0], Incoming::TopicText { from: "7".into(), chat: "42".into(), text: "prioriza CE-3.2".into(), topic: 321, reply_to: None, quoted: None, message: Some(900) });
    let mut cfg = config(Some("7"), "42");
    assert_eq!(decide(&incoming[0], &cfg, &[]), None, "topics off");
    assert_eq!(decide(&incoming[1], &cfg, &[]), None, "topics off: loose text is ignored as before");
    cfg.extra.insert("topics".into(), json!(true));
    assert_eq!(decide(&incoming[0], &cfg, &[]), Some(Action::Topic { topic: 321, text: "prioriza CE-3.2".into(), message: Some(900) }));
    assert_eq!(decide(&incoming[1], &cfg, &[]), Some(Action::Topic { topic: 0, text: "¿cómo vamos?".into(), message: None }), "the general topic: the chief");
    let stranger = Incoming::TopicText { from: "8".into(), chat: "42".into(), text: "hola".into(), topic: 321, reply_to: None, quoted: None, message: None };
    assert_eq!(decide(&stranger, &cfg, &[]), None, "only the linked user");
}

#[test]
fn a_message_for_a_topic_carries_its_thread() {
    let cfg = config(Some("7"), "-100123");
    let msg = Message { title: "Dev TMS".into(), body: "listo".into(), footer: "f".into(), buttons: None, topic: Some(321), silent: false };
    let req = super::super::telegram::request(&cfg, "secret", &msg);
    assert_eq!(req.body["message_thread_id"], 321);
    assert_eq!(super::super::topics::create_request("-100123", "Dev TMS")["name"], "Dev TMS");
}

/// Spec 14: every agent gets its topic up front, except the chief (it
/// speaks in General) and those that already have one.
#[test]
fn the_missing_topics_are_the_workers_without_one() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE accounts (id TEXT PRIMARY KEY);").unwrap();
    conn.execute_batch(crate::db::AGENTS_DDL).unwrap();
    crate::chat::ensure_tables(&conn).unwrap();
    for (id, name, kind) in [("a1", "Dev TMS", "worker"), ("a2", "MASTER", "chief"), ("a3", "PRD TMS", "worker"), ("a4", "MR", "worker")] {
        conn.execute("INSERT INTO agents (id, slug, name, color, kind, created_at, updated_at) VALUES (?1, ?1, ?2, '#000', ?3, 'now', 'now')", rusqlite::params![id, name, kind]).unwrap();
    }
    conn.execute(
        "INSERT INTO chat_connections (id, kind, label, credential_ref, config_json, enabled, created_at) VALUES ('c', 'telegram', 'tg', 'r', '{}', 1, 'now')",
        [],
    )
    .unwrap();
    super::super::topics::remember(&conn, "c", "a4", 77, "MR").unwrap();
    let names: Vec<String> = super::super::topics::missing(&conn, "c").unwrap().into_iter().map(|(_, n)| n).collect();
    assert_eq!(names, vec!["Dev TMS", "PRD TMS"]);
    // Another connection has none yet.
    assert_eq!(super::super::topics::missing(&conn, "other").unwrap().len(), 3);
}

#[test]
fn a_refused_topic_says_what_to_fix_in_telegram() {
    let explain = super::super::topics::explain;
    assert!(explain("Telegram answered 400: Bad Request: the chat is not a forum").contains("«Temas»"));
    assert!(explain("Telegram answered 400: Bad Request: not enough rights to manage topics").contains("administrador"));
    assert!(explain("Telegram answered 400: Bad Request: chat not found").contains("-100"));
}

/// Spec 14: with one bot per PC in a group, each Hangar answers only in its
/// own topics; General is nobody's once this PC has its topic.
#[test]
fn each_pc_answers_only_in_its_own_topics() {
    use super::super::topics::MACHINE;
    assert_eq!(topic_route(50, Some(50), Some(MACHINE)), TopicRoute::Chief, "this PC's topic → its chief");
    assert_eq!(topic_route(61, Some(50), Some("a1")), TopicRoute::Agent("a1".into()), "one of its agents");
    assert_eq!(topic_route(77, Some(50), None), TopicRoute::Ignore, "another PC's topic");
    assert_eq!(topic_route(0, Some(50), None), TopicRoute::Ignore, "General, once this PC has its topic");
    assert_eq!(topic_route(0, None, None), TopicRoute::Chief, "General while Telegram refused the PC's topic");
    let hello = super::super::topics::welcome(Some("MASTER"));
    assert!(hello.contains("MASTER") && hello.contains("✅/❌") && hello.contains("General"));
    assert!(super::super::topics::welcome(None).contains("«jefe»"));
}

/// An agent's distinct answers each get through the debounce; the same one
/// repeated doesn't.
#[test]
fn distinct_answers_are_distinct_keys() {
    use super::super::dispatch::{first_in_a_while, short_hash};
    let mut sent = std::collections::HashMap::new();
    let now = std::time::Instant::now();
    let key = |body: &str| format!("agents:talk:a1:{}", short_hash(&format!("MASTER\n{body}")));
    assert!(first_in_a_while(&mut sent, "agent", &key("quota: 81%"), now));
    assert!(first_in_a_while(&mut sent, "agent", &key("26 terminals open"), now), "another answer");
    assert!(!first_in_a_while(&mut sent, "agent", &key("quota: 81%"), now), "the same one twice");
    assert_eq!(short_hash("x"), short_hash("x"));
}

/// Agents renamed or deleted in Hangar: their topics are renamed or closed;
/// this PC's own rows are left alone.
#[test]
fn renamed_and_deleted_agents_are_what_the_topics_follow() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE accounts (id TEXT PRIMARY KEY);").unwrap();
    conn.execute_batch(crate::db::AGENTS_DDL).unwrap();
    crate::chat::ensure_tables(&conn).unwrap();
    for (id, name) in [("a1", "Dev TMS 2"), ("a2", "PRD TMS")] {
        conn.execute("INSERT INTO agents (id, slug, name, color, kind, created_at, updated_at) VALUES (?1, ?1, ?2, '#000', 'worker', 'now', 'now')", rusqlite::params![id, name]).unwrap();
    }
    conn.execute("INSERT INTO chat_connections (id, kind, label, credential_ref, config_json, enabled, created_at) VALUES ('c', 'telegram', 'tg', 'r', '{}', 1, 'now')", []).unwrap();
    let topics = super::super::topics::remember;
    topics(&conn, "c", "a1", 7, "Dev TMS").unwrap();
    topics(&conn, "c", "a2", 8, "PRD TMS").unwrap();
    topics(&conn, "c", "gone", 9, "Old agent").unwrap();
    topics(&conn, "c", super::super::topics::MACHINE, 18, "🖥 Mac").unwrap();
    topics(&conn, "c", super::super::topics::CHIEF, 0, "MASTER").unwrap();
    let (renames, closes) = super::super::topics::plan(&conn, "c").unwrap();
    assert_eq!(renames, vec![("a1".to_string(), 7, "Dev TMS 2".to_string())]);
    assert_eq!(closes, vec![("gone".to_string(), 9, "Old agent".to_string())]);
    // The chief's row (thread 0) isn't a topic anyone writes in.
    assert_eq!(topic_route(0, Some(18), None), TopicRoute::Ignore);
}

#[test]
fn an_approval_id_says_what_it_decides() {
    assert_eq!(approval_target("chief:p1"), ApprovalTarget::Chief("p1"));
    assert_eq!(approval_target("action:a9"), ApprovalTarget::Action("a9"));
    assert_eq!(approval_target("dep:p|s|2|1"), ApprovalTarget::Dep("p|s|2|1"));
    assert_eq!(approval_target("hook:t1:abc"), ApprovalTarget::Permission);
    assert_eq!(approval_target("chan:t1:r2"), ApprovalTarget::Permission);
}

/// «sí» as a «Reply» to one of the topic's messages reaches the agent with
/// what it answers; it used to be dropped.
#[test]
fn a_reply_in_a_topic_carries_what_it_answers() {
    let updates = json!({ "result": [
        { "update_id": 7, "message": { "message_id": 950, "message_thread_id": 321, "is_topic_message": true, "reply_to_message": { "message_id": 940, "text": "¿Abro la terminal de Dev TMS?" }, "from": { "id": 7 }, "chat": { "id": 42 }, "text": "sí" } }
    ] });
    let (incoming, _) = telegram_updates(&updates);
    assert_eq!(incoming[0], Incoming::TopicText { from: "7".into(), chat: "42".into(), text: "sí".into(), topic: 321, reply_to: Some("940".into()), quoted: Some("¿Abro la terminal de Dev TMS?".into()), message: Some(950) });
    let mut cfg = config(Some("7"), "42");
    cfg.extra.insert("topics".into(), json!(true));
    assert_eq!(decide(&incoming[0], &cfg, &[]), Some(Action::Topic { topic: 321, text: "(respondiendo a «¿Abro la terminal de Dev TMS?») sí".into(), message: Some(950) }));
}

/// A topic deleted in the group: Telegram's answer is recognised, its row is
/// forgotten (so it's made again), and this PC's topic carries its chief.
#[test]
fn a_deleted_topic_is_forgotten_and_the_pc_topic_names_its_chief() {
    use super::super::topics::{forget_thread, gone, machine_title, remember, thread_of, CHIEF, MACHINE};
    assert!(gone(r#"Telegram answered 400: {"ok":false,"error_code":400,"description":"Bad Request: message thread not found"}"#));
    assert!(gone("Bad Request: TOPIC_DELETED") && gone("Bad Request: TOPIC_ID_INVALID"));
    assert!(!gone("Bad Request: TOPIC_NOT_MODIFIED") && !gone("Forbidden: bot was kicked"));
    assert_eq!(machine_title("David's MacBook Pro", Some("Boss-TMS")), "🖥 David's MacBook Pro · Boss-TMS");
    assert_eq!(machine_title("David's MacBook Pro", None), "🖥 David's MacBook Pro");
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(&format!("CREATE TABLE chat_connections (id TEXT PRIMARY KEY); INSERT INTO chat_connections VALUES ('c1'); {}", super::super::topics::DDL)).unwrap();
    remember(&conn, "c1", MACHINE, 18, "🖥 Mac").unwrap();
    remember(&conn, "c1", CHIEF, 0, "Boss-TMS").unwrap();
    remember(&conn, "c1", "a1", 30, "Dev TMS").unwrap();
    assert_eq!(forget_thread(&conn, "c1", 18), Some((MACHINE.to_string(), "🖥 Mac".to_string())));
    assert_eq!(thread_of(&conn, "c1", MACHINE), None, "made again on the next pass");
    assert_eq!(forget_thread(&conn, "c1", 0), None, "the chief's marker isn't a topic");
    assert_eq!(thread_of(&conn, "c1", "a1"), Some(30), "the other topics stay");
    assert_eq!(forget_thread(&conn, "c1", 99), None);
}

/// A terminal's keys only count from the linked user in the connection's
/// chat; the old «🗂 Terminales» topic answers nobody.
#[test]
fn a_terminal_s_keys_answer_only_the_linked_user() {
    use super::super::topics::TERMINALS;
    assert_eq!(topic_route(90, Some(50), Some(TERMINALS)), TopicRoute::Ignore, "the old 🗂 topic");
    let cfg = config(Some("7"), "42");
    let press = |from: &str, chat: &str, data: &str| Incoming::Button { from: from.into(), chat: chat.into(), data: data.into(), query_id: "q".into() };
    assert_eq!(decide(&press("7", "42", "tk:enter:t1"), &cfg, &[]), Some(Action::Terminals { data: "tk:enter:t1".into() }));
    assert_eq!(decide(&press("7", "42", "term:t1"), &cfg, &[]), None, "the old board's buttons");
    assert_eq!(decide(&press("8", "42", "tk:enter:t1"), &cfg, &[]), None, "someone else in the group");
    assert_eq!(decide(&press("7", "99", "tk:enter:t1"), &cfg, &[]), None, "another chat");
}
