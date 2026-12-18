use std::collections::HashMap;

use serde_json::Value;

pub(super) const MAX_CHUNK_LENGTH: usize = 1900;

const AUTHOR_COLORS: [&str; 9] = ["🔴", "🔵", "🟢", "🟡", "🟣", "🟠", "🟤", "⚪", "⚫"];

#[derive(Default)]
pub(super) struct AuthorColors {
    assigned: HashMap<String, usize>,
}

impl AuthorColors {
    fn color_for(&mut self, author_id: &str) -> &'static str {
        let next = self.assigned.len();
        let index = *self.assigned.entry(author_id.to_owned()).or_insert(next);
        AUTHOR_COLORS[index % AUTHOR_COLORS.len()]
    }
}

pub(super) fn format_relay_message(message: &Value, colors: &mut AuthorColors) -> String {
    let author = &message["author"];
    let name = author["global_name"]
        .as_str()
        .or_else(|| author["username"].as_str())
        .unwrap_or_default();
    let attachments = message["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|attachment| attachment["url"].as_str());
    let parts: Vec<&str> = message["content"]
        .as_str()
        .into_iter()
        .chain(attachments)
        .filter(|part| !part.is_empty())
        .collect();
    let body = if parts.is_empty() {
        "[attachment]".to_owned()
    } else {
        parts.join(" ")
    };
    let color = colors.color_for(author["id"].as_str().unwrap_or_default());
    format!("{color} **{name}:** {body}")
}

fn slice_line(line: &str) -> Vec<String> {
    let mut slices = Vec::new();
    let mut current = String::new();
    let mut length = 0;
    for ch in line.chars() {
        let width = ch.len_utf16();
        if length + width > MAX_CHUNK_LENGTH {
            slices.push(std::mem::take(&mut current));
            length = 0;
        }
        current.push(ch);
        length += width;
    }
    if !current.is_empty() {
        slices.push(current);
    }
    slices
}

pub(super) fn split_into_chunks(lines: &[String]) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_length = 0;

    for slice in lines.iter().flat_map(|line| slice_line(line)) {
        let slice_length: usize = slice.chars().map(char::len_utf16).sum();
        if !current.is_empty() && current_length + 1 + slice_length > MAX_CHUNK_LENGTH {
            chunks.push(std::mem::replace(&mut current, slice));
            current_length = slice_length;
        } else if current.is_empty() {
            current = slice;
            current_length = slice_length;
        } else {
            current.push('\n');
            current.push_str(&slice);
            current_length += 1 + slice_length;
        }
    }

    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}
