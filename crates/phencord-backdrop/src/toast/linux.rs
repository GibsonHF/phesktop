use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use zbus::blocking::Connection;
use zbus::zvariant::Value;

const APP_NAME: &str = "Phencord";
const DESTINATION: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const EXPIRE_TIMEOUT_MS: i32 = 8000;

static SESSION: Mutex<Option<Connection>> = Mutex::new(None);

#[derive(Debug, PartialEq, Eq)]
struct Notification {
    summary: String,
    body: String,
}

impl Notification {
    fn new(title: &str, body: &str) -> Self {
        Self {
            summary: title.trim().to_owned(),
            body: escape_markup(body.trim()),
        }
    }
}

fn escape_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn session() -> zbus::Result<Connection> {
    let mut guard = SESSION.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(conn) = guard.as_ref() {
        return Ok(conn.clone());
    }
    let conn = Connection::session()?;
    *guard = Some(conn.clone());
    Ok(conn)
}

fn send(notification: &Notification) -> zbus::Result<()> {
    let hints: HashMap<&str, Value> = HashMap::new();
    let actions: Vec<&str> = Vec::new();
    let result = session()?.call_method(
        Some(DESTINATION),
        PATH,
        Some(DESTINATION),
        "Notify",
        &(
            APP_NAME,
            0u32,
            "",
            notification.summary.as_str(),
            notification.body.as_str(),
            actions,
            hints,
            EXPIRE_TIMEOUT_MS,
        ),
    );
    if result.is_err() {
        *SESSION.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
    result.map(|_| ())
}

pub fn show_update_toast(title: &str, body: &str) {
    let notification = Notification::new(title, body);
    let spawned = std::thread::Builder::new()
        .name("phencord-notify".to_owned())
        .spawn(move || {
            if let Err(err) = send(&notification) {
                log::warn!(
                    "toast: {} - {} (desktop notification failed: {err})",
                    notification.summary,
                    notification.body
                );
            }
        });
    if let Err(err) = spawned {
        log::warn!("toast: could not start the notification thread: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::{escape_markup, Notification};

    #[test]
    fn markup_characters_in_the_body_are_escaped() {
        assert_eq!(escape_markup("a <b> & c"), "a &lt;b&gt; &amp; c");
    }

    #[test]
    fn notification_trims_and_escapes() {
        let notification = Notification::new("  Friend removed  ", " <Alice> removed you");
        assert_eq!(notification.summary, "Friend removed");
        assert_eq!(notification.body, "&lt;Alice&gt; removed you");
    }
}
