//! Tracks `@`-prefixed user display names for `IrcColors` reply-author hashing.
//!
//! Discord renders ping replies with a prepended `@` (`@Ally`, `@@home`) and quiet replies without
//! one (`Ally`, `@home`). Remembering real `@`-prefixed display names from already-forwarded
//! `READY`/`GUILD_CREATE` payloads plus observed `Chat` and `MemberList` UI rows lets `IrcColors`
//! strip a leading `@` only when Discord itself added it, with a one-shot relayout when an
//! `@`-prefixed name is first sighted in the UI.
//!
//! Known narrow REST-history edge cases (accepted to avoid parsing hot gateway events or adding
//! `GUILD_MEMBERS_CHUNK` / `on_incoming_message` overhead):
//! - If two users in the same view have display names `X` and `@X`, a ping reply to `X` (`@X`)
//!   collides with the known `@X` name and keeps its leading `@`.
//! - A quiet reply to a user literally named `@far` who was not in `READY`/`GUILD_CREATE` strips
//!   `@` until their own message header or member-list row renders, at which point
//!   `remember_at_name` triggers a one-shot `ui_tap::request_refresh()` and updates the reply colour.

use std::collections::HashSet;
use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::Value;

pub(super) const MAX_AT_NAMES: usize = 1_024;

#[derive(Default)]
pub(super) struct ReplyAtState {
    /// Display names / nicks / usernames observed starting with `@` outside reply bars.
    at_names: HashSet<String>,
}

impl ReplyAtState {
    pub(super) fn clear(&mut self) {
        self.at_names.clear();
    }

    pub(super) fn record_at_name(&mut self, name: &str) -> bool {
        if name.starts_with('@')
            && self.at_names.len() < MAX_AT_NAMES
            && !self.at_names.contains(name)
        {
            self.at_names.insert(name.to_owned());
            return true;
        }
        false
    }

    /// Whether `text` in a reply bar has a Discord-added leading `@` that should be stripped before
    /// hashing. Keeps `@` when `text` itself is a known real `@`-prefixed display name (`@home`
    /// quiet reply); strips one `@` otherwise (`@Ally` or `@@home` ping reply).
    pub(super) fn should_strip_reply_at(&self, text: &str) -> bool {
        text.starts_with('@') && !self.at_names.contains(text)
    }

    pub(super) fn on_gateway_event(&mut self, event: &str, data: &Value) {
        match event {
            "READY" => {
                self.visit_user(data.get("user"));
                self.visit_array(data.get("users"), Self::visit_user);
                if let Some(chs) = data.get("private_channels").and_then(Value::as_array) {
                    for ch in chs {
                        self.visit_array(ch.get("recipients"), Self::visit_user);
                    }
                }
                if let Some(guilds) = data.get("guilds").and_then(Value::as_array) {
                    for g in guilds {
                        self.visit_array(g.get("members"), Self::visit_member);
                    }
                }
            }
            "GUILD_CREATE" => self.visit_array(data.get("members"), Self::visit_member),
            _ => {}
        }
    }

    fn visit_array(&mut self, arr: Option<&Value>, f: fn(&mut Self, Option<&Value>)) {
        if let Some(items) = arr.and_then(Value::as_array) {
            for item in items {
                f(self, Some(item));
            }
        }
    }

    fn visit_member(&mut self, member: Option<&Value>) {
        let Some(m) = member else {
            return;
        };
        if let Some(nick) = m.get("nick").and_then(Value::as_str) {
            self.record_at_name(nick);
        }
        self.visit_user(m.get("user"));
    }

    fn visit_user(&mut self, user: Option<&Value>) {
        let Some(u) = user else {
            return;
        };
        for field in ["global_name", "username"] {
            if let Some(name) = u.get(field).and_then(Value::as_str) {
                self.record_at_name(name);
            }
        }
    }
}

static STATE: LazyLock<RwLock<ReplyAtState>> = LazyLock::new(RwLock::default);

pub(super) fn on_gateway_event(event: &str, data: &Value) {
    if !matches!(event, "READY" | "GUILD_CREATE") {
        return;
    }
    STATE
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .on_gateway_event(event, data);
}

pub(super) fn clear() {
    STATE
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

pub(super) fn remember_at_name(name: &str) -> bool {
    if !name.starts_with('@') {
        return false;
    }
    let skip = {
        let guard = STATE.read().unwrap_or_else(PoisonError::into_inner);
        guard.at_names.len() >= MAX_AT_NAMES || guard.at_names.contains(name)
    };
    if skip {
        return false;
    }
    STATE
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .record_at_name(name)
}

pub(super) fn should_strip_reply_at(text: &str) -> bool {
    if !text.starts_with('@') {
        return false;
    }
    STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .should_strip_reply_at(text)
}
