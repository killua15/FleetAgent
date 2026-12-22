//! Google Chat: a space's incoming webhook. Only notices: answering needs a
//! Chat app in Google Cloud with a public address.

use super::http::Request;
use super::{ChatConfig, Message};
use serde_json::json;

pub const WEBHOOK_PREFIX: &str = "https://chat.googleapis.com/v1/spaces/";

pub fn validate(config: &ChatConfig, secret: &str) -> Result<(), String> {
    if config.mode != "webhook" {
        return Err("Google Chat connects only by webhook".into());
    }
    if !secret.starts_with(WEBHOOK_PREFIX) {
        return Err(format!("a Google Chat webhook starts with {WEBHOOK_PREFIX} — the space › Apps & integrations › Webhooks"));
    }
    Ok(())
}

pub fn request(_config: &ChatConfig, secret: &str, msg: &Message) -> Request {
    Request { url: secret.to_string(), headers: vec![], body: json!({ "text": format!("*{}*\n{}\n_{}_", msg.title, msg.body, msg.footer) }) }
}
