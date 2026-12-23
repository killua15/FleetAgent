//! Spec 14: one Telegram topic per agent.
//!
//! In a supergroup with Topics on, where the bot is an admin that can manage
//! topics, each agent gets its own topic the first time it has something to
//! say (`createForumTopic`), and the general one keeps Hangar's and the
//! chief's. What the linked user writes in an agent's topic goes to that
//! agent: it wakes, or Hangar opens its desk.
//!
//! Off unless the connection turns it on (`topics`), and Telegram only.

use super::{ChatConfig, Stored};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub const DDL: &str = "CREATE TABLE IF NOT EXISTS chat_topics (
  connection_id TEXT NOT NULL REFERENCES chat_connections(id) ON DELETE CASCADE,
  agent_id      TEXT NOT NULL,
  thread_id     INTEGER NOT NULL,
  name          TEXT NOT NULL DEFAULT '',
  created_at    TEXT NOT NULL,
  PRIMARY KEY (connection_id, agent_id)
);";

/// This PC's own topic, «🖥 <PC>», is kept under this id: what the user
/// writes there goes to this PC's chief, and this PC's notices that aren't
/// an agent's go there instead of General — with one bot per PC in the same
/// group, each Hangar keeps to its own topics.
pub const MACHINE: &str = "@machine";

pub fn machine_title(machine: &str) -> String {
    format!("🖥 {machine}")
}

pub fn machine_thread(conn: &Connection, connection_id: &str) -> Option<i64> {
    thread_of(conn, connection_id, MACHINE)
}

/// What Hangar says when it opens this PC's topic.
pub fn welcome(chief: Option<&str>) -> String {
    let who = match chief {
        Some(name) => format!("Te responde {name}, el jefe de este PC, con las herramientas de Hangar."),
        None => "Este PC aún no tiene jefe: crea un agente de tipo «jefe» en Hangar › Agentes para hablar conmigo aquí.".to_string(),
    };
    format!(
        "Soy el Hangar de este PC. Escríbeme aquí lo que quieras: «¿cómo está todo?», «¿qué espera por mí?», «para todo» o «reanuda», «haz una ronda», «¿cuánta cuota me queda?», «abre la mesa de Dev TMS».\n{who}\nLos permisos se aprueban solo con los botones ✅/❌. Cada agente tiene su tema; lo que escribas en General no lo lee ningún PC."
    )
}

pub fn on(kind: &str, config: &ChatConfig) -> bool {
    kind == "telegram" && config.extra.get("topics").and_then(Value::as_bool).unwrap_or(false)
}

pub fn thread_of(conn: &Connection, connection_id: &str, agent_id: &str) -> Option<i64> {
    conn.query_row("SELECT thread_id FROM chat_topics WHERE connection_id = ?1 AND agent_id = ?2", params![connection_id, agent_id], |r| r.get(0)).optional().ok().flatten()
}

pub fn agent_of(conn: &Connection, connection_id: &str, thread_id: i64) -> Option<String> {
    conn.query_row("SELECT agent_id FROM chat_topics WHERE connection_id = ?1 AND thread_id = ?2", params![connection_id, thread_id], |r| r.get(0)).optional().ok().flatten()
}

pub fn remember(conn: &Connection, connection_id: &str, agent_id: &str, thread_id: i64, name: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO chat_topics (connection_id, agent_id, thread_id, name, created_at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(connection_id, agent_id) DO UPDATE SET thread_id = ?3, name = ?4",
        params![connection_id, agent_id, thread_id, name, chrono::Utc::now().to_rfc3339()],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// `createForumTopic`'s body: the agent's name, and a colour Telegram allows.
pub fn create_request(chat: &str, name: &str) -> Value {
    // The six icon colours Telegram accepts for a topic.
    const COLORS: [i64; 6] = [0x6FB9F0, 0xFFD67E, 0xCB86DB, 0x8EEE98, 0xFF93B2, 0xFB6F5F];
    let color = COLORS[name.bytes().map(usize::from).sum::<usize>() % COLORS.len()];
    json!({ "chat_id": chat, "name": name.chars().take(128).collect::<String>(), "icon_color": color })
}

/// The agent's topic, created the first time. `None` when topics are off or
/// Telegram refused (not a forum, the bot can't manage topics): the message
/// then goes to the general topic.
pub fn ensure(db: &crate::db::DbConnection, s: &Stored, secret: &str, agent_id: &str, agent_name: &str) -> Option<i64> {
    if !on(&s.kind, &s.config) {
        return None;
    }
    if let Some(id) = db.0.lock().ok().and_then(|c| thread_of(&c, &s.id, agent_id)) {
        return Some(id);
    }
    match create(db, s, secret, agent_id, agent_name) {
        Ok(id) => Some(id),
        Err(e) => {
            log::warn!("chat topics: couldn't create {agent_name}'s topic on {} — {e}", s.label);
            None
        }
    }
}

/// `createForumTopic` for one agent, remembered.
fn create(db: &crate::db::DbConnection, s: &Stored, secret: &str, agent_id: &str, agent_name: &str) -> Result<i64, String> {
    let chat = s.config.channel().ok_or("the connection has no chat id")?;
    let req = super::http::Request { url: format!("{}/bot{secret}/createForumTopic", super::telegram::API), headers: vec![], body: create_request(chat, agent_name) };
    let answer = super::http::post("Telegram", &req)?;
    let id = answer.pointer("/result/message_thread_id").and_then(Value::as_i64).ok_or("Telegram didn't say which topic it created")?;
    if let Ok(c) = db.0.lock() {
        remember(&c, &s.id, agent_id, id, agent_name)?;
    }
    Ok(id)
}

/// The agents still without a topic on this connection. The chief has
/// none: it speaks in the general topic.
pub fn missing(conn: &Connection, connection_id: &str) -> Result<Vec<(String, String)>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, name FROM agents
             WHERE kind <> ?2 AND id NOT IN (SELECT agent_id FROM chat_topics WHERE connection_id = ?1)
             ORDER BY name COLLATE NOCASE",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map(params![connection_id, crate::agents::KIND_CHIEF], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

/// Every agent's topic up front, so the group lists them all before any
/// of them speaks. Stops at the first refusal: it would be the same for
/// the rest. The error says what to fix in Telegram.
pub fn ensure_all(db: &crate::db::DbConnection, s: &Stored, secret: &str) -> Result<usize, String> {
    if !on(&s.kind, &s.config) {
        return Ok(0);
    }
    let (has_machine, chief, todo) = {
        let c = db.0.lock().map_err(|e| e.to_string())?;
        let chief = crate::agents::chief::chief(&c).ok().flatten().map(|a| a.name);
        (machine_thread(&c, &s.id).is_some(), chief, missing(&c, &s.id)?)
    };
    let mut made = 0;
    if !has_machine {
        let machine = crate::bridge::session::machine_name(db);
        let id = create(db, s, secret, MACHINE, &machine_title(&machine)).map_err(|e| explain(&e))?;
        let hello = super::Message { title: format!("Hangar · {machine}"), body: welcome(chief.as_deref()), footer: super::dispatch::footer(&machine), buttons: None, topic: Some(id) };
        if let Err(e) = super::send(&s.kind, &s.config, secret, &hello) {
            log::warn!("chat topics: couldn't greet in {}'s topic — {e}", machine);
        }
        made += 1;
    }
    for (id, name) in &todo {
        create(db, s, secret, id, name).map_err(|e| explain(&e))?;
    }
    Ok(made + todo.len())
}

/// The chief this PC's topic last introduced, kept under this id (thread 0):
/// when it changes, the topic says who answers now.
pub const CHIEF: &str = "@chief";

/// What changed in Hangar since the topics were made: agents renamed
/// (`(agent id, thread, new name)`) and agents deleted (`(agent id, thread,
/// last name)`). This PC's own rows (`@…`) are left alone.
#[allow(clippy::type_complexity)]
pub fn plan(conn: &Connection, connection_id: &str) -> Result<(Vec<(String, i64, String)>, Vec<(String, i64, String)>), String> {
    let mut stmt = conn
        .prepare(
            "SELECT t.agent_id, t.thread_id, t.name, a.name FROM chat_topics t LEFT JOIN agents a ON a.id = t.agent_id
             WHERE t.connection_id = ?1 AND t.agent_id NOT LIKE '@%' ORDER BY t.thread_id",
        )
        .map_err(|e| e.to_string())?;
    let rows: Vec<(String, i64, String, Option<String>)> = stmt.query_map(params![connection_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(|e| e.to_string())?.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    let (mut renames, mut closes) = (Vec::new(), Vec::new());
    for (agent, thread, was, now) in rows {
        match now {
            Some(now) if now != was => renames.push((agent, thread, now)),
            Some(_) => {}
            None => closes.push((agent, thread, was)),
        }
    }
    Ok((renames, closes))
}

fn telegram(s: &Stored, secret: &str, method: &str, body: Value) -> Result<(), String> {
    let req = super::http::Request { url: format!("{}/bot{secret}/{method}", super::telegram::API), headers: vec![], body };
    super::http::post("Telegram", &req).map(|_| ())
        .or_else(|e| if e.contains("TOPIC_NOT_MODIFIED") || e.contains("not modified") { Ok(()) } else { Err(e) })
        .map_err(|e| { log::warn!("chat topics: {method} on {} — {e}", s.label); e })
}

/// Telegram as Hangar is: every topic made (`ensure_all`), renamed with its
/// agent, closed when its agent is deleted, and a word in this PC's topic
/// when the chief changes. Run when an agent is saved or deleted, and with
/// the replies' tick.
pub fn sync(db: &crate::db::DbConnection, s: &Stored, secret: &str) -> Result<(), String> {
    if !on(&s.kind, &s.config) {
        return Ok(());
    }
    // One at a time: a save and the tick at once would make a topic twice.
    static SYNCING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = SYNCING.lock().unwrap_or_else(|e| e.into_inner());
    ensure_all(db, s, secret)?;
    let chat = s.config.channel().ok_or("the connection has no chat id")?.to_string();
    let ((renames, closes), chief, greeted, machine_topic) = {
        let c = db.0.lock().map_err(|e| e.to_string())?;
        let greeted: Option<String> = c.query_row("SELECT name FROM chat_topics WHERE connection_id = ?1 AND agent_id = ?2", params![s.id, CHIEF], |r| r.get(0)).optional().ok().flatten();
        (plan(&c, &s.id)?, crate::agents::chief::chief(&c).ok().flatten().map(|a| a.name), greeted, machine_thread(&c, &s.id))
    };
    for (agent, thread, name) in renames {
        if telegram(s, secret, "editForumTopic", json!({ "chat_id": chat, "message_thread_id": thread, "name": name.chars().take(128).collect::<String>() })).is_ok() {
            if let Ok(c) = db.0.lock() {
                remember(&c, &s.id, &agent, thread, &name)?;
            }
        }
    }
    for (agent, thread, name) in closes {
        let _ = telegram(s, secret, "editForumTopic", json!({ "chat_id": chat, "message_thread_id": thread, "name": format!("{name} (eliminado)").chars().take(128).collect::<String>() }));
        let _ = telegram(s, secret, "closeForumTopic", json!({ "chat_id": chat, "message_thread_id": thread }));
        if let Ok(c) = db.0.lock() {
            c.execute("DELETE FROM chat_topics WHERE connection_id = ?1 AND agent_id = ?2", params![s.id, agent]).map_err(|e| e.to_string())?;
        }
    }
    // Who answers in this PC's topic: said when it changes (the welcome said
    // it the first time).
    let now = chief.clone().unwrap_or_default();
    if let (Some(topic), true) = (machine_topic, greeted.as_deref() != Some(now.as_str())) {
        if greeted.is_some() {
            let machine = crate::bridge::session::machine_name(db);
            let body = match &chief {
                Some(name) => format!("Ahora te responde {name}, el jefe de este PC."),
                None => "Este PC ya no tiene jefe: crea un agente de tipo «jefe» en Hangar › Agentes para hablar conmigo aquí.".to_string(),
            };
            let msg = super::Message { title: format!("Hangar · {machine}"), body, footer: super::dispatch::footer(&machine), buttons: None, topic: Some(topic) };
            if let Err(e) = super::send(&s.kind, &s.config, secret, &msg) {
                log::warn!("chat topics: couldn't say who answers now — {e}");
            }
        }
        if let Ok(c) = db.0.lock() {
            remember(&c, &s.id, CHIEF, 0, &now)?;
        }
    }
    Ok(())
}

/// Telegram's refusal, in what the user has to change.
pub fn explain(error: &str) -> String {
    let e = error.to_lowercase();
    let fix = if e.contains("forum") {
        "el grupo no tiene «Temas» activado (Editar › Temas)"
    } else if e.contains("rights") || e.contains("admin") || e.contains("refused the token") {
        "el bot no es administrador con «Administrar temas»"
    } else if e.contains("chat not found") || e.contains("doesn't know") {
        "el ID del chat ya no vale: al activar «Temas» cambia y empieza por -100 — pulsa «editar» › Detectar chat"
    } else {
        "revisa que el grupo tenga «Temas» y el bot sea administrador con «Administrar temas»"
    };
    format!("no se pudieron crear los temas de este PC y sus agentes: {fix} ({error})")
}

/// The agent a notification is about: its target is `agents` with
/// `talk:<agent id>`.
pub fn agent_of_target(target: Option<&crate::notifications::Target>) -> Option<String> {
    let t = target?;
    (t.kind == "agents").then_some(())?;
    t.id.as_deref()?.strip_prefix("talk:").map(str::to_string)
}
