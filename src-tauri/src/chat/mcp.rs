//! The chat MCP (phase 3): agents list the chat connections the user opened to
//! them, post to them and, on Slack and Discord bots, read them.
//!
//! A stdio server inside Hangar's own binary — `hangar --chat-mcp --db <path>`,
//! checked in `main.rs` before Tauri starts, so no window, no single-instance
//! handover. It opens the database read-only and takes each secret from the
//! keychain itself: **no token ever reaches the agent**, its environment, its
//! command line or the MCP config file.
//!
//! Only connections with «Los agentes pueden usar este chat» on are seen.
//! Claude Code asks before a tool of an MCP server runs, so the user sees every
//! post unless they allow it.

use super::{ChatConfig, Message, Stored};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

pub const FLAG: &str = "--chat-mcp";
pub const NAME: &str = "hangar-chat";
const PROTOCOL: &str = "2024-11-05";
const READ_MAX: u64 = 50;

pub fn agents_on(config: &ChatConfig) -> bool {
    config.extra.get("agents").and_then(Value::as_bool).unwrap_or(false)
}

/// The connections agents can use.
pub fn for_agents(conn: &Connection) -> Vec<Stored> {
    super::stored(conn).unwrap_or_default().into_iter().filter(|s| s.enabled && agents_on(&s.config)).collect()
}

/// Whether a connection's history can be read (Slack and Discord bots).
pub fn can_read(s: &Stored) -> bool {
    matches!(s.kind.as_str(), "slack" | "discord") && s.config.mode == "bot"
}

/// The arguments the agent's CLI starts this server with. The data directory
/// travels only when Hangar runs on a separate one (dev builds): the keychain
/// service is derived from it (`credential_vault::service`).
pub fn args(db: &Path, data_dir: Option<&str>) -> Vec<String> {
    let mut a = vec![FLAG.to_string(), "--db".to_string(), db.to_string_lossy().into_owned()];
    if let Some(dir) = data_dir {
        a.push("--data-dir".into());
        a.push(dir.into());
    }
    a
}

/// What `main.rs` hands over: the process's arguments.
pub fn main(argv: &[String]) {
    let value_of = |flag: &str| argv.iter().position(|a| a == flag).and_then(|i| argv.get(i + 1)).cloned();
    if let Some(dir) = value_of("--data-dir") {
        // Before the first keychain read: the service is resolved once.
        std::env::set_var(crate::app_data::DATA_DIR_ENV, dir);
    }
    let Some(db) = value_of("--db").map(PathBuf::from) else {
        eprintln!("{NAME}: --db <path> is required");
        std::process::exit(2);
    };
    let place = std::env::current_dir().ok().and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()));
    let server = Server { db, place, secret: Box::new(|r| crate::credential_vault::get(r).map_err(|e| e.to_string())), net: Box::new(RealNet) };
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve(&server, stdin.lock(), stdout.lock());
}

/// The network, behind a trait so the tests don't touch it.
pub trait Net {
    fn send(&self, s: &Stored, secret: &str, msg: &Message) -> Result<(), String>;
    fn read(&self, s: &Stored, secret: &str, limit: u64) -> Result<Vec<Value>, String>;
}

pub struct RealNet;

impl Net for RealNet {
    fn send(&self, s: &Stored, secret: &str, msg: &Message) -> Result<(), String> {
        super::send(&s.kind, &s.config, secret, msg)
    }

    fn read(&self, s: &Stored, secret: &str, limit: u64) -> Result<Vec<Value>, String> {
        let chat = s.config.channel().unwrap_or_default();
        match s.kind.as_str() {
            "slack" => {
                let a = super::http::get_with("Slack", &format!("https://slack.com/api/conversations.history?channel={chat}&limit={limit}"), &[("Authorization".into(), format!("Bearer {secret}"))])?;
                Ok(slack_history(&a))
            }
            "discord" => {
                let a = super::http::get_with("Discord", &format!("https://discord.com/api/v10/channels/{chat}/messages?limit={limit}"), &[("Authorization".into(), format!("Bot {secret}"))])?;
                Ok(discord_history(&a))
            }
            _ => Err("this chat has no history Hangar can read".into()),
        }
    }
}

/// Slack's history, oldest first.
pub fn slack_history(answer: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = answer
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|m| {
            let from = m.get("user").or_else(|| m.get("username")).or_else(|| m.get("bot_id")).and_then(Value::as_str).unwrap_or("?");
            json!({ "from": from, "text": m.get("text").and_then(Value::as_str).unwrap_or(""), "at": m.get("ts").and_then(Value::as_str).unwrap_or("") })
        })
        .collect();
    out.reverse();
    out
}

/// Discord's history, oldest first.
pub fn discord_history(answer: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = answer
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let from = m.get("author").and_then(|a| a.get("username")).and_then(Value::as_str).unwrap_or("?");
            json!({ "from": from, "text": m.get("content").and_then(Value::as_str).unwrap_or(""), "at": m.get("timestamp").and_then(Value::as_str).unwrap_or("") })
        })
        .collect();
    out.reverse();
    out
}

pub struct Server {
    pub db: PathBuf,
    /// The agent's folder name, so the chat knows who wrote.
    pub place: Option<String>,
    pub secret: Box<dyn Fn(&str) -> Result<String, String>>,
    pub net: Box<dyn Net>,
}

impl Server {
    fn open(&self) -> Result<Connection, String> {
        Connection::open_with_flags(&self.db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| format!("could not open Hangar's database: {e}"))
    }

    fn chats(&self) -> Result<Vec<Stored>, String> {
        Ok(for_agents(&self.open()?))
    }

    /// A chat by its name (the connection's label) or id.
    fn chat(&self, name: &str) -> Result<Stored, String> {
        let chats = self.chats()?;
        let wanted = name.trim();
        chats.iter().find(|s| s.id == wanted).or_else(|| chats.iter().find(|s| s.label.eq_ignore_ascii_case(wanted))).cloned().ok_or_else(|| {
            let names: Vec<&str> = chats.iter().map(|s| s.label.as_str()).collect();
            if names.is_empty() {
                "no chat is open to agents: the user turns it on in Hangar › Ajustes › Conexiones".to_string()
            } else {
                format!("no chat called «{wanted}» — these are: {}", names.join(", "))
            }
        })
    }

    fn machine(&self) -> String {
        match self.open() {
            Ok(conn) => crate::bridge::session::machine_name(&crate::db::DbConnection(std::sync::Mutex::new(conn))),
            Err(_) => "esta máquina".into(),
        }
    }

    pub fn call(&self, tool: &str, args: &Value) -> Result<Value, String> {
        match tool {
            "list_chats" => Ok(json!(self
                .chats()?
                .iter()
                .map(|s| json!({ "chat": s.label, "service": super::service_name(&s.kind), "can_read": can_read(s) }))
                .collect::<Vec<_>>())),
            "send_chat_message" => {
                let s = self.chat(args.get("chat").and_then(Value::as_str).unwrap_or_default())?;
                let text = args.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).ok_or("text is empty")?;
                let title = args.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).unwrap_or("Mensaje de un agente");
                let mut footer = super::dispatch::footer(&self.machine());
                if let Some(place) = &self.place {
                    footer = format!("{footer} · {place}");
                }
                let secret = (self.secret)(&s.credential_ref).map_err(|_| "its secret isn't in the keychain — the user pastes it again in Hangar".to_string())?;
                self.net.send(&s, &secret, &Message { title: title.into(), body: text.into(), footer, buttons: None, topic: None, silent: false })?;
                Ok(json!({ "sent": true, "chat": s.label }))
            }
            "read_chat_messages" => {
                let s = self.chat(args.get("chat").and_then(Value::as_str).unwrap_or_default())?;
                if !can_read(&s) {
                    return Err(format!("{} can't be read: only Slack and Discord bots have a history Hangar can read", s.label));
                }
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, READ_MAX);
                let secret = (self.secret)(&s.credential_ref).map_err(|_| "its secret isn't in the keychain — the user pastes it again in Hangar".to_string())?;
                Ok(json!(self.net.read(&s, &secret, limit)?))
            }
            other => Err(format!("unknown tool {other}")),
        }
    }
}

pub fn tools() -> Value {
    json!([
        { "name": "list_chats", "description": "The chats (Slack, Teams, Discord, Telegram, Google Chat) the user opened to agents in Hangar, and whether each can be read.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "send_chat_message", "description": "Posts a message to one of those chats, signed with this machine and folder. Use it for what the team should know, not for chatter.", "inputSchema": { "type": "object", "properties": {
            "chat": { "type": "string", "description": "The chat's name, as list_chats gives it." },
            "text": { "type": "string" },
            "title": { "type": "string", "description": "Optional heading; «Mensaje de un agente» by default." }
        }, "required": ["chat", "text"] } },
        { "name": "read_chat_messages", "description": "The latest messages of a chat, oldest first. Only Slack and Discord bots can be read.", "inputSchema": { "type": "object", "properties": {
            "chat": { "type": "string" },
            "limit": { "type": "integer", "minimum": 1, "maximum": READ_MAX, "description": "20 by default." }
        }, "required": ["chat"] } }
    ])
}

/// One JSON-RPC message in, its answer (none for a notification).
pub fn handle(server: &Server, request: &Value) -> Option<Value> {
    let id = request.get("id").cloned()?;
    let method = request.get("method").and_then(Value::as_str).unwrap_or_default();
    let result = match method {
        "initialize" => Ok(json!({ "protocolVersion": PROTOCOL, "capabilities": { "tools": {} }, "serverInfo": { "name": NAME, "version": env!("CARGO_PKG_VERSION") } })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "tools/call" => {
            let params = request.get("params").cloned().unwrap_or(Value::Null);
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            Ok(match server.call(name, &args) {
                Ok(v) => json!({ "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }] }),
                Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
            })
        }
        other => Err(json!({ "code": -32601, "message": format!("method not found: {other}") })),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": e }),
    })
}

/// Reads one JSON-RPC message per line until stdin closes.
pub fn serve(server: &Server, input: impl BufRead, mut output: impl Write) {
    for line in input.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<Value>(&line) {
            Ok(request) => handle(server, &request),
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": Value::Null, "error": { "code": -32700, "message": format!("parse error: {e}") } })),
        };
        if let Some(a) = answer {
            if writeln!(output, "{a}").and_then(|()| output.flush()).is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests;
