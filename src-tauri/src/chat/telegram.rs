//! Telegram: a bot (BotFather) and the chat it writes to. The chat is found
//! by writing to the bot once and reading `getUpdates`.

use super::http::Request;
use super::{ChatConfig, Message};
use serde::Serialize;
use serde_json::{json, Value};

pub const API: &str = "https://api.telegram.org";

/// Telegram's HTML needs `&`, `<` and `>` escaped.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn text(msg: &Message) -> String {
    format!("<b>{}</b>\n{}\n<i>{}</i>", escape(&msg.title), escape(&msg.body), escape(&msg.footer))
}

fn token_shape(secret: &str) -> bool {
    secret.split_once(':').is_some_and(|(id, rest)| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && rest.len() >= 20)
}

pub fn validate(config: &ChatConfig, secret: &str) -> Result<(), String> {
    if config.mode != "bot" {
        return Err("Telegram connects with a bot".into());
    }
    if !token_shape(secret) {
        return Err("a bot token looks like 123456:ABC… — @BotFather › /newbot".into());
    }
    if config.channel().is_none() {
        return Err("write anything to the bot, then «Detectar chat»".into());
    }
    Ok(())
}

pub fn request(config: &ChatConfig, secret: &str, msg: &Message) -> Request {
    let mut body = json!({ "chat_id": config.channel().unwrap_or_default(), "text": text(msg), "parse_mode": "HTML", "disable_web_page_preview": true });
    if let Some(topic) = msg.topic {
        body["message_thread_id"] = json!(topic);
    }
    if let Some((yes, no)) = &msg.buttons {
        body["reply_markup"] = json!({ "inline_keyboard": [[{ "text": "✅ Aprobar", "callback_data": yes }, { "text": "❌ Denegar", "callback_data": no }]] });
    }
    Request { url: format!("{API}/bot{secret}/sendMessage"), headers: vec![], body }
}

/// A chat that wrote to the bot.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FoundChat {
    pub chat_id: String,
    pub title: String,
}

/// The chats in a `getUpdates` answer, newest first, each once.
pub fn chats_in(updates: &Value) -> Vec<FoundChat> {
    let mut out: Vec<FoundChat> = Vec::new();
    for update in updates.get("result").and_then(Value::as_array).into_iter().flatten().rev() {
        let message = update.get("message").or_else(|| update.get("channel_post")).or_else(|| update.get("my_chat_member"));
        let Some(chat) = message.and_then(|m| m.get("chat")) else { continue };
        let Some(id) = chat.get("id").map(|v| v.to_string().trim_matches('"').to_string()) else { continue };
        if out.iter().any(|c| c.chat_id == id) {
            continue;
        }
        let title = chat
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                let first = chat.get("first_name").and_then(Value::as_str).unwrap_or_default();
                let last = chat.get("last_name").and_then(Value::as_str).unwrap_or_default();
                let name = format!("{first} {last}").trim().to_string();
                (!name.is_empty()).then_some(name)
            })
            .or_else(|| chat.get("username").and_then(Value::as_str).map(|u| format!("@{u}")))
            .unwrap_or_else(|| id.clone());
        out.push(FoundChat { chat_id: id, title });
    }
    out
}

pub fn discover(secret: &str) -> Result<Vec<FoundChat>, String> {
    if !token_shape(secret) {
        return Err("a bot token looks like 123456:ABC… — @BotFather › /newbot".into());
    }
    let updates = super::http::get("Telegram", &format!("{API}/bot{secret}/getUpdates"))?;
    Ok(chats_in(&updates))
}
