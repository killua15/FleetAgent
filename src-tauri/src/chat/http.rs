//! One outgoing request to a chat service, as data: the adapters build it
//! (and the tests read it) without any network.

use serde_json::Value;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

/// Sends it. Errors never carry the URL: for a webhook it *is* the secret.
pub fn post(service: &str, request: &Request) -> Result<Value, String> {
    let client = reqwest::blocking::Client::builder().timeout(TIMEOUT).build().map_err(|e| format!("could not start an HTTP client: {e}"))?;
    let mut builder = client.post(&request.url).json(&request.body);
    for (name, value) in &request.headers {
        builder = builder.header(name, value);
    }
    let response = builder.send().map_err(|e| {
        let e = e.without_url();
        if e.is_timeout() {
            format!("{service} didn't answer in time")
        } else if e.is_connect() {
            format!("couldn't reach {service} — check the network (VPN?)")
        } else {
            format!("the request to {service} failed: {e}")
        }
    })?;
    let status = response.status();
    let text = response.text().unwrap_or_default();
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 | 403 => format!("{service} refused the token or the webhook — create it again and paste it here"),
            404 => format!("{service} doesn't know that webhook or channel (deleted?)"),
            429 => format!("{service} rate-limited the message — it will go with the next one ({})", clip(&text)),
            code => format!("{service} answered {code}: {}", clip(&text)),
        });
    }
    // Slack and Telegram answer 200 with `ok: false` on a bad channel or token.
    let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if json.get("ok") == Some(&Value::Bool(false)) {
        let why = json.get("error").or_else(|| json.get("description")).and_then(Value::as_str).unwrap_or("no reason given");
        return Err(format!("{service} refused the message: {why}"));
    }
    Ok(json)
}

/// A GET, for the few reads (Telegram's `getUpdates`).
pub fn get(service: &str, url: &str) -> Result<Value, String> {
    get_with(service, url, &[])
}

/// A GET with headers (Slack's and Discord's reads take the bot token).
pub fn get_with(service: &str, url: &str, headers: &[(String, String)]) -> Result<Value, String> {
    let client = reqwest::blocking::Client::builder().timeout(TIMEOUT).build().map_err(|e| format!("could not start an HTTP client: {e}"))?;
    let mut builder = client.get(url);
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    let response = builder.send().map_err(|e| format!("the request to {service} failed: {}", e.without_url()))?;
    if response.status().as_u16() == 409 {
        return Err("409".to_string());
    }
    let status = response.status();
    let text = response.text().unwrap_or_default();
    if !status.is_success() {
        return Err(format!("{service} answered {}: {}", status.as_u16(), clip(&text)));
    }
    let json: Value = serde_json::from_str(&text).map_err(|e| format!("could not read {service}'s answer: {e}"))?;
    if json.get("ok") == Some(&Value::Bool(false)) {
        return Err(format!("{service}: {}", json.get("description").and_then(Value::as_str).unwrap_or("refused")));
    }
    Ok(json)
}

/// A PATCH (Discord edits a message with it).
pub fn patch(service: &str, request: &Request) -> Result<(), String> {
    let client = reqwest::blocking::Client::builder().timeout(TIMEOUT).build().map_err(|e| format!("could not start an HTTP client: {e}"))?;
    let mut builder = client.patch(&request.url).json(&request.body);
    for (name, value) in &request.headers {
        builder = builder.header(name, value);
    }
    let response = builder.send().map_err(|e| format!("the request to {service} failed: {}", e.without_url()))?;
    if !response.status().is_success() {
        return Err(format!("{service} answered {}", response.status().as_u16()));
    }
    Ok(())
}

fn clip(text: &str) -> String {
    let t = text.trim();
    if t.chars().count() > 200 {
        format!("{}…", t.chars().take(200).collect::<String>())
    } else {
        t.to_string()
    }
}
