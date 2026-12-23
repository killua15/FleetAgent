use super::*;
use std::cell::RefCell;

fn conn() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(crate::db::SCHEMA).unwrap();
    crate::db::run_migrations(&conn).unwrap();
    conn.execute_batch(
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'tms-server', '/repo/tms', 'now'), ('p2', 'gateway', '/repo/gw', 'now');
         INSERT INTO pull_requests (id, project_id, repo_owner, repo_name, number, url, state, relation, title, author_login, head_branch, base_branch, forge, host, created_at)
         VALUES ('pr1', 'p1', 'tms', 'server', 40, 'https://gl/tms/server/-/merge_requests/40', 'open', 'mine', 'Login SSO', 'me', 'feat/CU-12', 'dev', 'gitlab', 'gitlab.acme.com', 'now'),
                ('pr2', 'p1', 'tms', 'server', 41, 'https://gl/tms/server/-/merge_requests/41', 'open', 'review', 'Export CSV', 'ana', 'feat/CU-13', 'dev', 'gitlab', 'gitlab.acme.com', 'now'),
                ('pr3', 'p2', 'gw', 'gateway', 7, 'https://gl/gw/-/merge_requests/7', 'open', 'other', 'Gateway fix', 'luis', 'fix/x', 'main', 'gitlab', 'gitlab.acme.com', 'now'),
                ('pr4', 'p1', 'tms', 'server', 39, 'https://gl/tms/server/-/merge_requests/39', 'merged', 'mine', 'Old', 'me', 'feat/old', 'dev', 'gitlab', 'gitlab.acme.com', 'now');
         INSERT INTO pr_review_comments (id, pull_request_id, author, body, comment_created_at, created_at) VALUES ('c1', 'pr1', 'ana', 'rename this', 'now', 'now');",
    )
    .unwrap();
    conn
}

fn agent(conn: &Connection, slug: &str, tools: &[(&str, &str)], projects: Option<Vec<&str>>) -> Agent {
    let mut i = super::super::tests_input(slug);
    i.name = slug.into();
    i.account_id = None;
    i.tools = tools.iter().map(|(b, l)| (b.to_string(), l.to_string())).collect();
    i.projects = projects.map(|p| p.into_iter().map(str::to_string).collect());
    super::super::save(conn, i).unwrap()
}

#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<String>>,
    fail: bool,
}

impl Effects for Fake {
    fn mr_comment(&self, pr_id: &str, thread: Option<&str>, body: &str) -> Result<String, String> {
        if self.fail {
            return Err("glab: 403".into());
        }
        self.calls.borrow_mut().push(format!("mr {pr_id} {thread:?} {body}"));
        Ok("commented".into())
    }
    fn task_status(&self, source_id: &str, task_id: &str, status: &str) -> Result<(), String> {
        self.calls.borrow_mut().push(format!("status {source_id} {task_id} {status}"));
        Ok(())
    }
    fn task_comment(&self, source_id: &str, task_id: &str, body: &str) -> Result<(), String> {
        self.calls.borrow_mut().push(format!("task comment {source_id} {task_id} {body}"));
        Ok(())
    }
    fn message_agent(&self, from: &str, to: &str, card: Option<&str>, text: &str) -> Result<String, String> {
        self.calls.borrow_mut().push(format!("agent {from}->{to} {card:?} {text}"));
        Ok("delivered".into())
    }
    fn message(&self, _from: &str, terminal: &str, text: &str) -> Result<(), String> {
        self.calls.borrow_mut().push(format!("message {terminal} {text}"));
        Ok(())
    }
    fn notify(&self, title: &str, body: &str) {
        self.calls.borrow_mut().push(format!("notify {title} {body}"));
    }
    fn pause(&self, paused: bool) -> Result<(), String> {
        self.calls.borrow_mut().push(format!("pause {paused}"));
        Ok(())
    }
    fn round(&self) -> Result<String, String> {
        self.calls.borrow_mut().push("round".into());
        Ok("round done".into())
    }
    fn open_agent(&self, who: &str) -> Result<String, String> {
        self.calls.borrow_mut().push(format!("open {who}"));
        Ok("opened".into())
    }
}

#[test]
fn a_block_off_gives_no_tools_and_read_gives_no_proposals() {
    let conn = conn();
    let none = agent(&conn, "plain", &[], None);
    assert!(tool_names(&none).is_empty());
    let told = rules(&none).unwrap();
    assert!(told.contains("none of Hangar's tool blocks") && told.contains("HERRAMIENTAS DE HANGAR") && told.contains("no reopening"), "{told}");
    assert!(BLOCKS.iter().all(|b| told.contains(b.label)), "every block it lacks is named");
    let refused = allowed(&none, "mrs").unwrap_err();
    assert!(refused.contains("doesn't give you") && refused.contains("HERRAMIENTAS DE HANGAR") && refused.contains("next call"), "{refused}");
    assert_eq!(all_defs().len(), BLOCKS.iter().map(|b| b.read.len() + b.propose.len()).sum::<usize>(), "every tool is listed, whatever the profile");

    let reader = agent(&conn, "reader", &[("mrs_tasks", "read"), ("code", "propose"), ("bogus", "read")], None);
    let names = tool_names(&reader);
    assert!(names.contains(&"mrs") && names.contains(&"git_log") && !names.contains(&"propose_mr_comment"));
    assert_eq!(reader.tools.get("code").map(String::as_str), Some("read"), "a block that writes nothing can't be «propose»");
    assert!(!reader.tools.contains_key("bogus"));
    assert!(allowed(&reader, "propose_mr_comment").unwrap_err().contains("not propose"));
    assert!(propose(&conn, &reader, "propose_mr_comment", Some("p1"), "x", "y", json!({})).is_err());
    let told = rules(&reader).unwrap();
    assert!(told.contains("- MRs y tareas (read only): `mrs`") && told.contains("- Código y repos (read only)"), "{told}");
    let off = told.split("Off in your profile:").nth(1).unwrap();
    assert!(off.contains("Coordinación") && off.contains("Uso y avisos") && !off.contains("MRs y tareas"), "{told}");

    let writer = agent(&conn, "writer", &[("mrs_tasks", "propose")], None);
    assert!(tool_names(&writer).contains(&"propose_task_comment"));
    assert_eq!(tool_defs(&writer).iter().filter(|d| d.get("inputSchema").is_some()).count(), tool_names(&writer).len(), "every tool has a schema");
}

#[test]
fn every_tool_is_declared_once_and_has_a_schema() {
    let mut seen = std::collections::HashSet::new();
    for b in BLOCKS.iter() {
        for t in b.read.iter().chain(b.propose.iter()) {
            assert!(seen.insert(*t), "{t} twice");
            assert!(def(t).get("inputSchema").is_some(), "{t} has no schema");
            assert!(!super::super::chief::TOOLS.contains(t) && !super::super::desk::TOOLS.contains(t), "{t} clashes with another tool");
            let base = super::super::mcp::tools();
            assert!(!base.as_array().unwrap().iter().any(|d| d.get("name").and_then(Value::as_str) == Some(*t)), "{t} clashes with a base tool");
        }
        assert_eq!(b.proposes.is_some(), !b.propose.is_empty(), "{}", b.id);
    }
}

#[test]
fn the_scope_is_the_profiles_projects_else_the_terminals() {
    let conn = conn();
    let mine = agent(&conn, "mine", &[], Some(vec!["p2"]));
    assert_eq!(scope(&conn, &mine, Some("p1")).unwrap().iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["p2"]);
    let loose = agent(&conn, "loose", &[], None);
    assert_eq!(scope(&conn, &loose, Some("p1")).unwrap()[0].name, "tms-server");
    assert!(scope(&conn, &loose, None).unwrap().is_empty());
    assert!(pick(&[], None).unwrap_err().contains("PROYECTOS Y REPOS"));
    let both = scope(&conn, &agent(&conn, "both", &[], Some(vec!["p1", "p2"])), None).unwrap();
    assert!(pick(&both, None).unwrap_err().contains("say which project"));
    assert_eq!(pick(&both, Some("GATEWAY")).unwrap().id, "p2");
    assert!(pick(&both, Some("other")).unwrap_err().contains("isn't one of your projects"));
}

#[test]
fn mrs_lists_the_open_ones_of_its_projects_by_relation() {
    let conn = conn();
    let only_tms = scope(&conn, &agent(&conn, "a", &[], Some(vec!["p1"])), None).unwrap();
    let text = mrs_text(&conn, &only_tms, None, None).unwrap();
    assert!(text.contains("tms-server !40 «Login SSO» — the user's") && text.contains("1 comment(s) pending"), "{text}");
    assert!(text.contains("!41 «Export CSV» — by @ana, asks the user's review"), "{text}");
    assert!(!text.contains("!39") && !text.contains("Gateway"), "merged ones and other projects stay out: {text}");
    let review = mrs_text(&conn, &only_tms, None, Some("review")).unwrap();
    assert!(review.contains("!41") && !review.contains("!40"));
    assert!(stored_pr(&conn, "p1", 7).is_err(), "another project's MR isn't found through this one");
    assert_eq!(stored_pr(&conn, "p2", 7).unwrap().id, "pr3");
}

#[test]
fn a_proposal_runs_only_when_approved_with_the_users_edit() {
    let conn = conn();
    let a = agent(&conn, "my-mr", &[("mrs_tasks", "propose"), ("coordination", "propose"), ("usage", "propose")], Some(vec!["p1"]));
    let id = propose(&conn, &a, "propose_mr_comment", Some("p1"), "tms-server !40", "reply in a thread of !40", json!({ "pr_id": "pr1", "thread": "t9", "body": "Renamed." })).unwrap();
    let listed = list(&conn).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].agent_name.as_str(), listed[0].text.as_deref(), listed[0].project_name.as_deref()), ("my-mr", Some("Renamed."), Some("tms-server")));

    let fake = Fake::default();
    let (action, payload) = load(&conn, &id).unwrap();
    assert!(edited(&action, payload.clone(), Some("  ")).is_err());
    let payload = edited(&action, payload, Some("Renamed as asked.")).unwrap();
    let note = run(&action, &payload, &fake).unwrap();
    finish(&conn, &id, "done", &note).unwrap();
    let calls = fake.calls.borrow().clone();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].starts_with("mr pr1 Some(\"t9\") 🤖 *Agente de Hangar (my-mr)*:") && calls[0].ends_with("Renamed as asked."), "{calls:?}");
    assert!(load(&conn, &id).unwrap_err().contains("already decided"));

    // A rejected one never runs; a failure is kept with its reason.
    let rejected = propose(&conn, &a, "propose_notify", None, "you", "notify you", json!({ "title": "t", "body": "b" })).unwrap();
    finish(&conn, &rejected, "rejected", "").unwrap();
    let failing = Fake { fail: true, ..Default::default() };
    let other = propose(&conn, &a, "propose_mr_comment", Some("p1"), "!40", "comment on !40", json!({ "pr_id": "pr1", "body": "x" })).unwrap();
    let (action, payload) = load(&conn, &other).unwrap();
    let err = run(&action, &payload, &failing).unwrap_err();
    finish(&conn, &other, "failed", &err).unwrap();

    let told = news(&conn, &a.id).unwrap();
    assert_eq!(told.len(), 3, "{told:?}");
    assert!(told.iter().any(|l| l.contains("approved it and Hangar did it")) && told.iter().any(|l| l.contains("rejected")) && told.iter().any(|l| l.contains("failed — glab: 403")), "{told:?}");
    assert!(news(&conn, &a.id).unwrap().is_empty(), "told once");
}

#[test]
fn each_kind_of_proposal_reaches_its_effect() {
    let conn = conn();
    let a = agent(&conn, "all", &[("mrs_tasks", "propose"), ("coordination", "propose"), ("usage", "propose")], None);
    let fake = Fake::default();
    for (tool, payload) in [
        ("propose_task_status", json!({ "source_id": "s1", "task_id": "86a", "status": "in review" })),
        ("propose_task_comment", json!({ "source_id": "s1", "task_id": "86a", "body": "done" })),
        ("propose_message", json!({ "terminal": "t1", "text": "rebase please" })),
        ("propose_notify", json!({ "title": "MR ready", "body": "!40 can merge" })),
    ] {
        let id = propose(&conn, &a, tool, None, "x", "y", payload).unwrap();
        let (action, payload) = load(&conn, &id).unwrap();
        run(&action, &payload, &fake).unwrap();
    }
    let calls = fake.calls.borrow();
    assert_eq!(calls[0], "status s1 86a in review");
    assert!(calls[1].starts_with("task comment s1 86a 🤖") && calls[1].ends_with("done"));
    assert_eq!(calls[2], "message t1 rebase please");
    assert_eq!(calls[3], "notify MR ready !40 can merge");
}

#[test]
fn reading_helpers_cut_and_clean() {
    let diff = "diff --git a/x.rs b/x.rs\n+a\ndiff --git a/y.rs b/y.rs\n+b\n";
    assert_eq!(only_file(diff, "y.rs"), "diff --git a/y.rs b/y.rs\n+b");
    assert!(cap_lines(&"l\n".repeat(10), 3).contains("7 more lines"));
    assert_eq!(strip_ansi("\x1b[1;32mok\x1b[0m\r\n\x1b]0;title\x07done"), "ok\ndone");
    assert!(sha_ok("--all").is_err());
    let json = json!({ "changes": [{ "old_path": "a.rs", "new_path": "a.rs", "diff": "@@ -1 +1 @@\n-x\n+y\n" }] });
    assert!(crate::forges::gitlab::changes_as_diff(&json).starts_with("diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@"));
    assert!(usage_text(&conn()).unwrap().starts_with("accounts:"));
}

#[test]
fn turning_a_block_on_works_on_the_next_call_and_the_agent_hears_it_once() {
    let conn = conn();
    let mut seen = std::collections::HashMap::new();
    let off = agent(&conn, "late", &[], None);
    assert!(levels_change(&mut seen, "t1", &off).is_none(), "nothing to say about an empty profile");
    assert!(allowed(&off, "mr").is_err());

    // The user saves the profile while the terminal stays open.
    let on = agent(&conn, "late-on", &[("mrs_tasks", "propose")], None);
    assert!(allowed(&on, "mr").is_ok() && allowed(&on, "propose_mr_comment").is_ok());
    let told = levels_change(&mut seen, "t1", &on).unwrap();
    assert!(told.contains("MRs y tareas (read and propose)") && told.contains("right away"), "{told}");
    assert!(levels_change(&mut seen, "t1", &on).is_none(), "told once");

    // A terminal first seen with blocks on hears them too.
    assert!(levels_change(&mut seen, "t2", &on).is_some());
    let cleared = agent(&conn, "late-off", &[], None);
    assert!(levels_change(&mut seen, "t1", &cleared).unwrap().contains("no longer"));
}

#[test]
fn act_is_a_level_only_where_the_block_writes_something() {
    let conn = conn();
    let doer = agent(&conn, "doer", &[("coordination", "act"), ("code", "act"), ("mrs_tasks", "propose")], None);
    assert_eq!(doer.tools.get("coordination").map(String::as_str), Some("act"));
    assert_eq!(doer.tools.get("code").map(String::as_str), Some("read"), "a block that writes nothing reads");
    assert!(allowed(&doer, "propose_message").is_ok());
    let told = rules(&doer).unwrap();
    assert!(told.contains("Coordinación (read and act") && told.contains("`propose_message`"), "{told}");
    assert!(told.contains("MRs y tareas (read and propose)"), "{told}");
}

/// The chief is also this PC's Hangar: «Control de Hangar» (act) and «Uso»
/// (read) unless its profile says otherwise; a worker gets neither.
#[test]
fn the_chief_controls_this_pc_by_default_and_can_be_turned_off() {
    let conn = conn();
    let mut i = super::super::tests_input("boss");
    i.account_id = None;
    i.kind = super::super::KIND_CHIEF.into();
    let boss = super::super::save(&conn, i).unwrap();
    assert!(allowed(&boss, "hangar_status").is_ok() && allowed(&boss, "pause_all").is_ok() && allowed(&boss, "usage").is_ok());
    assert!(allowed(&boss, "propose_notify").is_err(), "«Uso» is read only by default");
    let told = rules(&boss).unwrap();
    assert!(told.contains("Control de Hangar (read and act"), "{told}");

    let worker = agent(&conn, "dev", &[], None);
    assert!(allowed(&worker, "hangar_status").is_err() && allowed(&worker, "usage").is_err());

    // Off on purpose: stored as «off», only where the chief has a default.
    let levels: BTreeMap<String, String> = [("control", "off"), ("code", "off")].iter().map(|(b, l)| (b.to_string(), l.to_string())).collect();
    let clean = clean_levels(&levels);
    assert_eq!(clean.get("control").map(String::as_str), Some(OFF));
    assert_eq!(clean.get("code"), None, "a block with no default is simply absent");
    let mut quiet = boss.clone();
    quiet.tools = clean;
    assert!(allowed(&quiet, "hangar_status").is_err());
}

#[test]
fn control_pauses_resumes_rounds_and_opens_but_never_approves() {
    let conn = conn();
    let a = agent(&conn, "ctl", &[("control", "propose")], None);
    let fake = Fake::default();
    for (tool, payload) in [("pause_all", json!({})), ("resume_all", json!({})), ("run_round", json!({})), ("open_agent", json!({ "agent": "dev-tms" }))] {
        let id = propose(&conn, &a, tool, None, "Hangar", "x", payload).unwrap();
        let (action, payload) = load(&conn, &id).unwrap();
        run(&action, &payload, &fake).unwrap();
    }
    assert_eq!(*fake.calls.borrow(), vec!["pause true", "pause false", "round", "open dev-tms"]);
    let control = BLOCKS.iter().find(|b| b.id == "control").unwrap();
    assert!(control.read.iter().chain(control.propose.iter()).all(|t| !t.contains("approve") && !t.contains("permission")), "approving stays the user's");
    assert!(CONTROLS.iter().all(|t| control.propose.contains(t)));
}

/// ✅/❌ from a chat: only a pending proposal is decided, once, and the note
/// says what happened.
#[test]
fn a_proposal_is_decided_from_a_chat_once() {
    use tauri::Manager;
    let conn = conn();
    let a = agent(&conn, "chat-dec", &[("usage", "propose")], None);
    let yes = propose(&conn, &a, "propose_notify", None, "you", "notify", json!({ "title": "MR ready", "body": "!40" })).unwrap();
    let no = propose(&conn, &a, "propose_notify", None, "you", "notify", json!({ "title": "x", "body": "y" })).unwrap();
    let app = tauri::test::mock_app();
    app.manage(crate::db::DbConnection(std::sync::Mutex::new(conn)));
    let fake = Fake::default();
    assert_eq!(decide_with(app.handle(), &yes, true, None, &fake).unwrap(), "hecho: notified");
    assert_eq!(*fake.calls.borrow(), vec!["notify MR ready !40"]);
    assert_eq!(decide_with(app.handle(), &no, false, None, &fake).unwrap(), "rechazada");
    assert!(decide_with(app.handle(), &yes, true, None, &fake).is_err(), "already decided");
    assert_eq!(fake.calls.borrow().len(), 1, "rejected ones don't run");
}
