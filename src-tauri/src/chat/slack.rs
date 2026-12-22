//! Slack: an incoming webhook, or a bot token (`xoxb-`) and a channel.

use super::http::Request;
use super::{ChatConfig, Message};
use serde_json::json;

pub const WEBHOOK_PREFIX: &str = "https://hooks.slack.com/";

/// Slack's mrkdwn needs only `&`, `<` and `>` escaped.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn text(msg: &Message) -> String {
    format!("*{}*\n{}\n_{}_", escape(&msg.title), escape(&msg.body), escape(&msg.footer))
}

pub fn validate(config: &ChatConfig, secret: &str) -> Result<(), String> {
    match config.mode.as_str() {
        "webhook" if secret.starts_with(WEBHOOK_PREFIX) => Ok(()),
        "webhook" => Err(format!("a Slack webhook starts with {WEBHOOK_PREFIX} — Slack › Apps › Incoming Webhooks")),
        "bot" if !secret.starts_with("xoxb-") => Err("a Slack bot token starts with xoxb- — your app › OAuth & Permissions".into()),
        "bot" if config.channel().is_none() => Err("say which channel the bot posts in (its id, like C0123…)".into()),
        "bot" => Ok(()),
        other => Err(format!("Slack connects by webhook or bot, not «{other}»")),
    }
}

pub fn request(config: &ChatConfig, secret: &str, msg: &Message) -> Request {
    match config.mode.as_str() {
        "bot" => Request {
            url: "https://slack.com/api/chat.postMessage".into(),
            headers: vec![("Authorization".into(), format!("Bearer {secret}"))],
            body: json!({ "channel": config.channel().unwrap_or_default(), "text": text(msg), "mrkdwn": true, "unfurl_links": false }),
        },
        _ => Request { url: secret.to_string(), headers: vec![], body: json!({ "text": text(msg) }) },
    }
}
