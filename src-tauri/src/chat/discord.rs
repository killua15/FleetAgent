//! Discord: a channel webhook, or a bot token and a channel id.

use super::http::Request;
use super::{ChatConfig, Message};
use serde_json::{json, Value};

pub const WEBHOOK_PREFIXES: [&str; 2] = ["https://discord.com/api/webhooks/", "https://discordapp.com/api/webhooks/"];

pub fn validate(config: &ChatConfig, secret: &str) -> Result<(), String> {
    match config.mode.as_str() {
        "webhook" if WEBHOOK_PREFIXES.iter().any(|p| secret.starts_with(p)) => Ok(()),
        "webhook" => Err("a Discord webhook starts with https://discord.com/api/webhooks/ — channel › Edit › Integrations › Webhooks".into()),
        "bot" if secret.contains(' ') || secret.len() < 20 => Err("that doesn't look like a bot token — Developer Portal › your app › Bot › Reset Token".into()),
        "bot" if config.channel().is_none_or(|c| !c.chars().all(|ch| ch.is_ascii_digit())) => Err("say the channel's id (a number: right click › Copy Channel ID)".into()),
        "bot" => Ok(()),
        other => Err(format!("Discord connects by webhook or bot, not «{other}»")),
    }
}

/// An embed, with nobody pinged whatever the text says.
pub fn body(msg: &Message) -> Value {
    json!({
        "embeds": [{ "title": clip(&msg.title, 256), "description": clip(&msg.body, 4000), "footer": { "text": clip(&msg.footer, 2048) } }],
        "allowed_mentions": { "parse": [] }
    })
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        format!("{}…", text.chars().take(max - 1).collect::<String>())
    } else {
        text.to_string()
    }
}

pub fn request(config: &ChatConfig, secret: &str, msg: &Message) -> Request {
    match config.mode.as_str() {
        "bot" => Request {
            url: format!("https://discord.com/api/v10/channels/{}/messages", config.channel().unwrap_or_default()),
            headers: vec![("Authorization".into(), format!("Bot {secret}"))],
            body: body(msg),
        },
        _ => Request { url: secret.to_string(), headers: vec![], body: body(msg) },
    }
}
