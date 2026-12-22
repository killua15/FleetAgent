//! Microsoft Teams: the webhook of a Workflows flow («Post to a channel when
//! a webhook request is received»), which takes an Adaptive Card. Only
//! notices: answering needs a bot registered in Azure with a public address.

use super::http::Request;
use super::{ChatConfig, Message};
use serde_json::{json, Value};

pub fn validate(config: &ChatConfig, secret: &str) -> Result<(), String> {
    if config.mode != "webhook" {
        return Err("Teams connects only by webhook (a Workflows flow)".into());
    }
    if !secret.starts_with("https://") {
        return Err("paste the flow's HTTP address — Teams › Workflows › «Post to a channel when a webhook request is received»".into());
    }
    Ok(())
}

pub fn card(msg: &Message) -> Value {
    json!({
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "type": "AdaptiveCard",
        "version": "1.4",
        "body": [
            { "type": "TextBlock", "text": msg.title, "weight": "Bolder", "size": "Medium", "wrap": true },
            { "type": "TextBlock", "text": msg.body, "wrap": true },
            { "type": "TextBlock", "text": msg.footer, "isSubtle": true, "size": "Small", "wrap": true }
        ]
    })
}

pub fn request(_config: &ChatConfig, secret: &str, msg: &Message) -> Request {
    Request {
        url: secret.to_string(),
        headers: vec![],
        body: json!({ "type": "message", "attachments": [{ "contentType": "application/vnd.microsoft.card.adaptive", "contentUrl": null, "content": card(msg) }] }),
    }
}
