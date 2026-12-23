use super::*;

fn conn() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(crate::db::SCHEMA).unwrap();
    crate::db::run_migrations(&conn).unwrap();
    conn.execute_batch("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'tms-server', '/repo/tms', 'now'), ('p2', 'gateway', '/repo/gw', 'now');").unwrap();
    conn
}

fn agent(conn: &Connection, slug: &str, tags: &[&str], events: &[&str], projects: Option<&[&str]>) -> Agent {
    let mut i = super::super::tests_input(slug);
    i.name = slug.into();
    i.account_id = None;
    i.accepts = super::super::Accepts { tags: tags.iter().map(|t| t.to_string()).collect(), about: String::new(), events: events.iter().map(|e| e.to_string()).collect() };
    i.projects = projects.map(|p| p.iter().map(|s| s.to_string()).collect());
    super::super::save(conn, i).unwrap()
}

fn chief(conn: &Connection) -> Agent {
    let mut i = super::super::tests_input("master");
    i.name = "MASTER".into();
    i.account_id = None;
    i.kind = super::super::KIND_CHIEF.into();
    super::super::save(conn, i).unwrap()
}

fn task(key: &str, title: &str, tags: &[&str], list: Option<&str>) -> crate::task_sources::Task {
    let mut t = super::super::cards::tests::task(key);
    t.key = key.into();
    t.title = title.into();
    t.tags = tags.iter().map(|s| s.to_string()).collect();
    t.container = list.map(str::to_string);
    t
}

fn rule(conn: &Connection, project: Option<&str>, kind: &str, value: &str, agent: &Agent, mode: &str) -> Route {
    save_route(conn, RouteInput { id: None, project_id: project.map(str::to_string), match_kind: kind.into(), match_value: value.into(), agent_id: agent.id.clone(), mode: mode.into() }, "user").unwrap()
}

#[test]
fn a_rule_settles_a_task_and_the_project_s_rule_wins() {
    let c = conn();
    let prd = agent(&c, "prd-tdd", &[], &[], None);
    let dev = agent(&c, "dev-tms", &["dev"], &[], Some(&["p1"]));
    let other = agent(&c, "dev-gw", &[], &[], None);
    rule(&c, None, "tag", "#PRD", &prd, "auto");
    rule(&c, Some("p1"), "list", "Backend", &dev, "propose");
    rule(&c, None, "list", "backend", &other, "auto");
    let (routes, agents) = (routes(&c).unwrap(), super::super::list(&c).unwrap());
    assert_eq!(routes.iter().find(|r| r.match_kind == "tag").unwrap().match_value, "prd", "stored clean");

    let r = route_for(&routes, &agents, "p1", &task("CE-3.1", "Analisar PRD", &["prd"], None)).unwrap();
    assert_eq!((r.agent.slug.as_str(), r.auto, r.why.as_str()), ("prd-tdd", true, "regla #prd"));
    let r = route_for(&routes, &agents, "p1", &task("CE-3.2", "GET /berths", &[], Some("Backend"))).unwrap();
    assert_eq!((r.agent.slug.as_str(), r.auto), ("dev-tms", false), "the project's rule before the global one");
    let r = route_for(&routes, &agents, "p2", &task("GW-1", "x", &[], Some("Backend"))).unwrap();
    assert_eq!(r.agent.slug, "dev-gw");
    // No rule, but one agent of the project takes #dev.
    let r = route_for(&routes, &agents, "p1", &task("CE-3.4", "y", &["dev"], None)).unwrap();
    assert_eq!((r.agent.slug.as_str(), r.why.as_str()), ("dev-tms", "dev-tms acepta #dev"));
    // dev-tms isn't in p2: nobody takes it there.
    assert!(route_for(&routes, &agents, "p2", &task("GW-2", "y", &["dev"], None)).is_none());
    assert!(route_for(&routes, &agents, "p1", &task("CE-3.3", "Exportar CSV", &[], None)).is_none());
}

#[test]
fn two_agents_taking_a_tag_is_for_the_chief_and_strict_mode_proposes_everything() {
    let c = conn();
    agent(&c, "dev-a", &["dev"], &[], None);
    agent(&c, "dev-b", &["dev"], &[], None);
    let prd = agent(&c, "prd-tdd", &[], &[], None);
    rule(&c, None, "tag", "prd", &prd, "auto");
    let (routes, agents) = (routes(&c).unwrap(), super::super::list(&c).unwrap());
    let tasks = vec![task("1", "a", &["dev"], None), task("2", "b", &["prd"], None)];
    let (auto, propose, unrouted) = plan(&routes, &agents, false, "p1", &tasks);
    assert_eq!((auto.len(), propose.len(), unrouted.len()), (1, 0, 1));
    assert_eq!(unrouted[0].key, "1", "two takers: the chief decides");
    let (auto, propose, _) = plan(&routes, &agents, true, "p1", &tasks);
    assert_eq!((auto.len(), propose.len()), (0, 1), "strict: the user approves every one");
}

#[test]
fn rules_refuse_nonsense_replace_their_twin_and_never_go_to_the_chief() {
    let c = conn();
    let a = agent(&c, "dev-a", &[], &[], None);
    let b = agent(&c, "dev-b", &[], &[], None);
    let boss = chief(&c);
    assert!(save_route(&c, RouteInput { id: None, project_id: None, match_kind: "tag".into(), match_value: " ".into(), agent_id: a.id.clone(), mode: "auto".into() }, "user").is_err());
    assert!(save_route(&c, RouteInput { id: None, project_id: None, match_kind: "regex".into(), match_value: "x".into(), agent_id: a.id.clone(), mode: "auto".into() }, "user").is_err());
    assert!(save_route(&c, RouteInput { id: None, project_id: None, match_kind: "tag".into(), match_value: "x".into(), agent_id: boss.id.clone(), mode: "auto".into() }, "user").unwrap_err().contains("chief"));
    rule(&c, None, "tag", "bug", &a, "auto");
    rule(&c, None, "tag", "bug", &b, "auto");
    let all = routes(&c).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].agent_id, b.id);
    delete_route(&c, &all[0].id).unwrap();
    assert!(routes(&c).unwrap().is_empty());
}

#[test]
fn always_like_this_learns_a_rule_from_a_proposal() {
    let c = conn();
    let boss = chief(&c);
    let prd = agent(&c, "prd-tdd", &[], &[], None);
    let t = task("CE-3.1", "Analisar PRD", &["prd", "docs"], Some("Sprint 3"));
    c.execute(
        "INSERT INTO chief_proposals (id, chief_id, kind, project_id, source_id, external_id, task_key, task_json, agent_id, created_at) VALUES ('x1', ?1, 'assign', 'p1', 's', 'CE-3.1', 'CE-3.1', ?2, ?3, 'now')",
        params![boss.id, serde_json::to_string(&t).unwrap(), prd.id],
    )
    .unwrap();
    let learned = learn(&c, "x1").unwrap();
    assert_eq!((learned.match_kind.as_str(), learned.match_value.as_str(), learned.origin.as_str(), learned.mode.as_str()), ("tag", "prd", "learned", "auto"));
    assert_eq!(learned.project_id.as_deref(), Some("p1"));
}

#[test]
fn events_go_to_who_listens_else_the_chief_for_decisions() {
    let c = conn();
    let analyzer = agent(&c, "mr-analyzer", &[], &["mr_comment", "stage_review"], Some(&["p1"]));
    let boss = chief(&c);
    let agents = super::super::list(&c).unwrap();
    assert_eq!(listeners(&agents, "mr_comment", Some("p1")).iter().map(|a| a.id.clone()).collect::<Vec<_>>(), vec![analyzer.id.clone()]);
    assert!(listeners(&agents, "mr_comment", Some("p2")).is_empty(), "not its project, and not the chief's business");
    assert_eq!(listeners(&agents, "card_stalled", Some("p1"))[0].id, boss.id);
    assert!(record(&c, "stage_review", Some("p1"), "review:c1", "CE-3.1 llegó a revisión").unwrap());
    assert!(!record(&c, "stage_review", Some("p1"), "review:c1", "again").unwrap(), "once per subject");
    assert_eq!(events(&c, 10).unwrap().len(), 1);
}

#[test]
fn request_work_finds_who_takes_it() {
    let c = conn();
    let analyzer = agent(&c, "mr-analyzer", &["review"], &[], None);
    let dev = agent(&c, "dev-tms", &["dev"], &[], Some(&["p1"]));
    let prd = agent(&c, "prd-tdd", &[], &[], None);
    rule(&c, None, "tag", "prd", &prd, "auto");
    let boss = chief(&c);
    let (routes, agents) = (routes(&c).unwrap(), super::super::list(&c).unwrap());
    assert_eq!(taker(&routes, &agents, "#DEV", Some("p1"), &analyzer.id).unwrap().id, dev.id);
    assert_eq!(taker(&routes, &agents, "prd", None, &analyzer.id).unwrap().id, prd.id, "by rule");
    assert_eq!(taker(&routes, &agents, "dev", Some("p2"), &analyzer.id).unwrap().id, boss.id, "nobody in p2: the chief");
    assert_eq!(taker(&routes, &agents, "dev", Some("p1"), &dev.id).unwrap().id, boss.id, "never itself");
}

#[test]
fn rounds_come_once_at_their_time() {
    let rounds = vec!["08:00".to_string(), "18:00".to_string()];
    assert_eq!(due(&rounds, "07:59", "2026-12-23", None), None);
    assert_eq!(due(&rounds, "08:00", "2026-12-23", None).as_deref(), Some("08:00"));
    assert_eq!(due(&rounds, "08:05", "2026-12-23", Some("2026-12-23 08:00")), None);
    assert_eq!(due(&rounds, "18:30", "2026-12-23", Some("2026-12-23 08:00")).as_deref(), Some("18:00"));
    assert_eq!(due(&rounds, "08:01", "2026-12-24", Some("2026-12-23 18:00")).as_deref(), Some("08:00"));
}

#[test]
fn a_card_without_news_for_hours_is_stalled_once_a_day() {
    let c = conn();
    let dev = agent(&c, "dev-tms", &[], &[], None);
    let old = (chrono::Utc::now() - chrono::Duration::hours(5)).to_rfc3339();
    c.execute(
        "INSERT INTO agent_cards (id, agent_id, project_id, source_id, source_kind, external_id, key, title, url, task_json, branch, create_branch, state, queued_at, created_at, updated_at) VALUES ('c1', ?1, 'p1', 's', 'clickup', 'e1', 'CE-3.2', 'GET /berths', '', '{}', 'feat/x', 1, 'working', ?2, ?2, ?2)",
        params![dev.id, old],
    )
    .unwrap();
    assert_eq!(find_stalls(&c, chrono::Utc::now()).unwrap(), 1);
    assert_eq!(find_stalls(&c, chrono::Utc::now()).unwrap(), 0, "once a day");
}
