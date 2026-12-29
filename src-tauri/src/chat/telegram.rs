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
    if msg.silent {
        body["disable_notification"] = json!(true);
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

// ---------------------------------------------------------------- answers

/// One line of markdown, inline: `code`, **bold** and the rest escaped.
fn inline(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                out.push_str(&format!("<code>{}</code>", escape(&after[..end])));
                rest = &after[end + 1..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**").filter(|e| *e > 0) {
                out.push_str(&format!("<b>{}</b>", escape(&after[..end])));
                rest = &after[end + 2..];
                continue;
            }
        }
        let next = rest.char_indices().skip(1).find(|(_, c)| *c == '`' || *c == '*').map_or(rest.len(), |(i, _)| i);
        out.push_str(&escape(&rest[..next]));
        rest = &rest[next..];
    }
    out
}

/// What Claude writes (markdown) as Telegram's HTML: code blocks, `code`,
/// **bold** and headings; everything else escaped.
pub fn markdown_html(md: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut code: Option<Vec<String>> = None;
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            match code.take() {
                Some(block) => out.push(format!("<pre>{}</pre>", escape(&block.join("\n")))),
                None => code = Some(Vec::new()),
            }
            continue;
        }
        match code.as_mut() {
            Some(block) => block.push(line.to_string()),
            None => {
                let heading = line.trim_start().trim_start_matches('#');
                if line.trim_start().starts_with('#') && heading.starts_with(' ') {
                    out.push(format!("<b>{}</b>", escape(heading.trim())));
                } else {
                    out.push(inline(line));
                }
            }
        }
    }
    if let Some(block) = code {
        out.push(format!("<pre>{}</pre>", escape(&block.join("\n"))));
    }
    out.join("\n")
}

/// Markdown in pieces of at most `max` characters, `parts` at most, cut at
/// line ends; a code block cut in two is closed and reopened. When it
/// doesn't fit, the last piece says where the rest is.
pub fn split_markdown(md: &str, max: usize, parts: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut fence = false;
    let mut lines: Vec<String> = Vec::new();
    for line in md.lines() {
        // A line longer than a piece is cut.
        let chars: Vec<char> = line.chars().collect();
        if chars.len() > max / 2 {
            lines.extend(chars.chunks(max / 2).map(|c| c.iter().collect::<String>()));
        } else {
            lines.push(line.to_string());
        }
    }
    for line in lines {
        if !cur.is_empty() && cur.chars().count() + line.chars().count() + 5 > max {
            if fence {
                cur.push_str("\n```");
            }
            out.push(std::mem::take(&mut cur));
            if fence {
                cur.push_str("```\n");
            }
        }
        if line.trim_start().starts_with("```") {
            fence = !fence;
        }
        if !cur.is_empty() && !cur.ends_with('\n') {
            cur.push('\n');
        }
        cur.push_str(&line);
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    if out.len() > parts {
        out.truncate(parts);
        if let Some(last) = out.last_mut() {
            last.push_str("\n\n…sigue en Hangar");
        }
    }
    out
}

#[cfg(test)]
mod answer_tests {
    use super::*;

    #[test]
    fn markdown_reads_as_telegram_html() {
        let md = "## Result\nAll **12** <tests> pass in `cargo test`.\n```rust\nlet a = b < c;\n```\n5 * 3 = 15";
        assert_eq!(
            markdown_html(md),
            "<b>Result</b>\nAll <b>12</b> &lt;tests&gt; pass in <code>cargo test</code>.\n<pre>let a = b &lt; c;</pre>\n5 * 3 = 15"
        );
        assert_eq!(markdown_html("```\nunclosed"), "<pre>unclosed</pre>");
    }

    #[test]
    fn a_long_answer_goes_in_pieces_and_says_where_the_rest_is() {
        let md = (1..=50).map(|i| format!("line {i} {}", "x".repeat(80))).collect::<Vec<_>>().join("\n");
        let pieces = split_markdown(&md, 1000, 3);
        assert_eq!(pieces.len(), 3);
        assert!(pieces.iter().all(|p| p.chars().count() <= 1020), "{:?}", pieces.iter().map(|p| p.len()).collect::<Vec<_>>());
        assert!(pieces[2].ends_with("…sigue en Hangar"));
        let code = format!("```\n{}\n```", (1..=30).map(|i| format!("{i} {}", "y".repeat(60))).collect::<Vec<_>>().join("\n"));
        let pieces = split_markdown(&code, 1000, 3);
        assert!(pieces.len() > 1);
        assert!(pieces.iter().all(|p| p.matches("```").count() == 2), "each piece is a whole block: {pieces:?}");
        assert_eq!(split_markdown("short", 1000, 3), vec!["short".to_string()]);
    }
}
