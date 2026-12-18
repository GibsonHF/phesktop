use serde_json::{json, Value};

use super::helpers::truncate_chars;
use super::message_logger::MESSAGE_LOGGER_MAX_HISTORY_CHARS;
use super::message_logger_state::{escape_logger_markdown, EditHistoryEntry};

const HISTORY_LINE_SUFFIX: &str = "~~ *(edited)*";

pub(super) fn render_history_lines(edits: &[EditHistoryEntry]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0;
    for edit in edits.iter().rev() {
        let one_line = escape_logger_markdown(&edit.content).replace(['\r', '\n'], " ");
        let line = format!("~~{}{HISTORY_LINE_SUFFIX}\n", truncate_chars(one_line.trim(), 300));
        used += line.chars().count();
        if used > MESSAGE_LOGGER_MAX_HISTORY_CHARS {
            break;
        }
        lines.push(line);
    }
    lines.reverse();
    lines.concat()
}

pub(super) fn strip_rendered_history(content: &str) -> &str {
    let mut rest = content;
    while let Some((line, tail)) = rest.split_once('\n') {
        if line.len() > HISTORY_LINE_SUFFIX.len() + 2
            && line.starts_with("~~")
            && line.ends_with(HISTORY_LINE_SUFFIX)
        {
            rest = tail;
        } else {
            break;
        }
    }
    rest
}

pub(super) fn render_history_embed(edits: &[EditHistoryEntry]) -> Value {
    let history_raw = edits
        .iter()
        .map(|e| format!("• {}", escape_logger_markdown(&e.content)))
        .collect::<Vec<_>>()
        .join("\n");
    json!({
        "type": "rich",
        "title": HISTORY_EMBED_TITLE,
        "description": truncate_chars(&history_raw, MESSAGE_LOGGER_MAX_HISTORY_CHARS),
        "color": HISTORY_EMBED_COLOR,
    })
}

const HISTORY_EMBED_TITLE: &str = "Edit History";
const HISTORY_EMBED_COLOR: u64 = 0xFAA61A;

pub(super) fn is_history_embed(embed: &Value) -> bool {
    embed.get("title").and_then(Value::as_str) == Some(HISTORY_EMBED_TITLE)
        && embed.get("color").and_then(Value::as_u64) == Some(HISTORY_EMBED_COLOR)
}
