//! Rows for deleted messages that Discord no longer lists, laid between the real chat rows.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use phencord_common::local_time::LocalZone;

use crate::plugins::api::{
    snowflake_timestamp_ms, PluginContext, Ui, UiColor, UiNode, UiStyle, UiTarget, UiText,
};

use super::helpers::{civil_from_days, truncate_chars};
use super::message_logger::DELETED_OVERLAY_BACKGROUND;
use super::message_logger_state::{LoggedMessage, MessageLoggerState};

pub(super) const CHAT_ROWS: UiTarget = UiTarget::Id("chat-rows");
pub(super) const CHAT_ITEM: UiTarget = UiTarget::Id("chat-item");
pub(super) const CHAT_ROW_BODY: UiTarget = UiTarget::IdPrefix("chat-row-");

const CHAT_ROW_PREFIX: &str = "chat-row-";
const GHOST_MAX_CONTENT_CHARS: usize = 1000;
const GHOST_AVATAR_GUTTER: f32 = 72.0;
const ROW_CHANNEL_CAPACITY: usize = 4096;

static ZONE: LazyLock<LocalZone> =
    LazyLock::new(|| LocalZone::load().unwrap_or_else(|| LocalZone::fixed(0)));

#[derive(Default)]
pub(super) struct GhostLayout {
    previous: Vec<Option<u64>>,
    current: Vec<Option<u64>>,
    refresh_asked: bool,
    row_channels: HashMap<u64, String>,
    last_outcome: String,
}

impl GhostLayout {
    pub(super) fn begin_pass(&mut self) {
        self.previous = std::mem::take(&mut self.current);
    }

    pub(super) fn enter_item(&mut self) {
        self.current.push(None);
    }

    pub(super) fn see_message(&mut self, id: u64) {
        if let Some(slot) = self.current.last_mut() {
            slot.get_or_insert(id);
        }
    }

    pub(super) fn wants_first_refresh(&mut self, child_count: usize) -> bool {
        if !self.previous.is_empty() {
            self.refresh_asked = false;
            return false;
        }
        let ask = child_count > 0 && !self.refresh_asked;
        self.refresh_asked |= ask;
        ask
    }

    pub(super) fn matches_children(&self, child_count: usize) -> bool {
        !self.previous.is_empty() && self.previous.len() == child_count
    }

    pub(super) fn remember_channel(&mut self, rows: &[Option<u64>], channel: &str) {
        for id in rows.iter().flatten() {
            if self.row_channels.get(id).map(String::as_str) == Some(channel) {
                continue;
            }
            if self.row_channels.len() >= ROW_CHANNEL_CAPACITY {
                let evicted = self.row_channels.keys().next().copied();
                if let Some(evicted) = evicted {
                    self.row_channels.remove(&evicted);
                }
            }
            self.row_channels.insert(*id, channel.to_owned());
        }
    }

    pub(super) fn remembered_channel(&self, rows: &[Option<u64>]) -> Option<String> {
        rows.iter()
            .flatten()
            .find_map(|id| self.row_channels.get(id).cloned())
    }

    pub(super) fn report(&mut self, outcome: String) {
        if self.last_outcome != outcome {
            log::info!("[messageLogger] ghost rows: {outcome}");
            self.last_outcome = outcome;
        }
    }

    pub(super) fn rows(&self) -> &[Option<u64>] {
        &self.previous
    }
}

pub(super) fn row_message_id(element_id: &str) -> Option<u64> {
    let tail = element_id.strip_prefix(CHAT_ROW_PREFIX)?;
    let digits = tail.split('.').next()?;
    if digits.len() < 15 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

pub(super) fn insertion_plan(rows: &[Option<u64>], deleted: &[u64]) -> Vec<(usize, u64)> {
    let mut plan = Vec::new();
    for &id in deleted {
        if rows.contains(&Some(id)) {
            continue;
        }
        match rows.iter().position(|row| row.is_some_and(|other| other > id)) {
            Some(index) if rows[..index].iter().any(Option::is_some) => plan.push((index, id)),
            None if rows.iter().any(Option::is_some) => plan.push((rows.len(), id)),
            _ => {}
        }
    }
    plan.sort_unstable_by(|a, b| b.cmp(a));
    plan
}

pub(super) fn visible_channel(state: &MessageLoggerState, rows: &[Option<u64>]) -> Option<String> {
    rows.iter()
        .flatten()
        .find_map(|id| {
            let id = id.to_string();
            let entry = state.entries.get(&id).or_else(|| state.deleted_entry(&id))?;
            Some(entry.channel_id.clone())
        })
        .or_else(|| state.ghosts.remembered_channel(rows))
}

pub(super) fn deleted_in_channel(state: &MessageLoggerState, channel_id: &str) -> Vec<u64> {
    let mut ids: Vec<u64> = state
        .deleted
        .iter()
        .filter(|entry| entry.channel_id == channel_id)
        .filter_map(|entry| entry.id.parse().ok())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

pub(super) fn note_row_message(state: &Mutex<MessageLoggerState>, id: u64) {
    state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .ghosts
        .see_message(id);
}

pub(super) fn insert_ghost_rows(
    state: &Mutex<MessageLoggerState>,
    node: &mut UiNode<'_>,
    ctx: &PluginContext<'_>,
) {
    let (planned, channel) = {
        let mut st = state.lock().unwrap_or_else(PoisonError::into_inner);
        st.ghosts.begin_pass();
        if !ctx.bool("logDeletes") {
            return;
        }
        let rows = st.ghosts.rows().to_vec();
        let channel = visible_channel(&st, &rows);
        if let Some(channel) = &channel {
            st.ghosts.remember_channel(&rows, channel);
        }
        if st.deleted.is_empty() {
            st.ghosts.report("no_deleted".to_owned());
            return;
        }
        if st.ghosts.wants_first_refresh(node.len()) {
            st.ghosts.report("first_refresh".to_owned());
            ctx.refresh_ui();
            return;
        }
        if !st.ghosts.matches_children(node.len()) {
            let outcome = format!("child_mismatch{{children={}, rows={}}}", node.len(), rows.len());
            st.ghosts.report(outcome);
            return;
        }
        let Some(channel) = channel else {
            let resolved = rows.iter().flatten().count();
            let outcome = format!("no_channel{{rows={}, resolved_rows={resolved}}}", rows.len());
            st.ghosts.report(outcome);
            return;
        };
        let plan = insertion_plan(&rows, &deleted_in_channel(&st, &channel));
        let planned = plan
            .into_iter()
            .filter_map(|(index, id)| {
                st.deleted_entry(&id.to_string())
                    .map(|entry| (index, entry.clone()))
            })
            .collect::<Vec<_>>();
        (planned, channel)
    };
    let planned_count = planned.len();
    let overlay = ctx.str("deleteStyle") == "overlay";
    let attachments = ctx.bool("logDeletedAttachments");
    let mut inserted = 0;
    for (index, entry) in planned {
        if let Some(ghost) = ghost_row(&entry, attachments, overlay) {
            if node.insert(index, &ghost) {
                inserted += 1;
            }
        }
    }
    let outcome = if inserted > 0 {
        format!("inserted{{count={inserted}}}")
    } else {
        format!("planned{{channel={channel}, count={planned_count}}}")
    };
    state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .ghosts
        .report(outcome);
}

fn clock_text(secs_of_day: i64) -> String {
    let hour = secs_of_day / 3600;
    let minute = secs_of_day % 3600 / 60;
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let hour12 = if hour % 12 == 0 { 12 } else { hour % 12 };
    format!("{hour12}:{minute:02} {suffix}")
}

pub(super) fn timestamp_text(id: &str, zone: &LocalZone) -> Option<String> {
    let secs = (snowflake_timestamp_ms(id)? / 1000) as i64;
    let local = secs + zone.utc_offset_at(secs);
    let (year, month, day) = civil_from_days(local.div_euclid(86_400));
    Some(format!(
        "{month:02}/{day:02}/{year} {}",
        clock_text(local.rem_euclid(86_400))
    ))
}

fn attachment_names(entry: &LoggedMessage) -> Vec<String> {
    entry
        .attachments
        .iter()
        .filter_map(|attachment| attachment.get("filename").and_then(|v| v.as_str()))
        .map(str::to_owned)
        .collect()
}

pub(super) fn ghost_row(
    entry: &LoggedMessage,
    show_attachments: bool,
    overlay: bool,
) -> Option<Ui> {
    let time = timestamp_text(&entry.id, &ZONE)?;
    let tint = |ui: Ui, muted: bool| match (overlay, muted) {
        (false, _) => ui.color(UiColor::Error),
        (true, true) => ui.color(UiColor::Muted),
        (true, false) => ui,
    };
    let author = if entry.author_name.is_empty() {
        entry.author_id.as_str()
    } else {
        entry.author_name.as_str()
    };
    let mut lines = vec![Ui::row(
        8.0,
        vec![
            tint(Ui::text(author).weight(600.0), false),
            tint(Ui::text(time).size(12.0), true),
            tint(Ui::text("(deleted)").size(12.0), true),
        ],
    )];
    if !entry.latest_content.is_empty() {
        let content = truncate_chars(&entry.latest_content, GHOST_MAX_CONTENT_CHARS);
        lines.push(tint(Ui::text(content), false));
    }
    if show_attachments {
        for name in attachment_names(entry) {
            lines.push(tint(Ui::text(format!("[attachment] {name}")).size(13.0), true));
        }
    }
    let mut style = UiStyle::new().padding(4.0, 16.0, 4.0, GHOST_AVATAR_GUTTER);
    if overlay {
        style = style.background(UiColor::Rgb(DELETED_OVERLAY_BACKGROUND));
    }
    Some(Ui::column(2.0, lines).styled(style))
}

fn is_deleted(state: &Mutex<MessageLoggerState>, id: u64) -> bool {
    state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .deleted_entry(&id.to_string())
        .is_some()
}

pub(super) fn style_deleted_node(
    state: &Mutex<MessageLoggerState>,
    id: u64,
    node: &mut UiNode<'_>,
    ctx: &PluginContext<'_>,
) {
    if !is_deleted(state, id) {
        return;
    }
    let style = if ctx.str("deleteStyle") == "overlay" {
        UiStyle::new().background(UiColor::Rgb(DELETED_OVERLAY_BACKGROUND))
    } else {
        UiStyle::new().text_color(UiColor::Error)
    };
    node.style(&style);
}

pub(super) fn tint_deleted_text(
    state: &Mutex<MessageLoggerState>,
    text: &mut UiText<'_>,
    ctx: &PluginContext<'_>,
) {
    if ctx.str("deleteStyle") == "overlay" {
        return;
    }
    if text.ancestor_number("msg").is_some_and(|id| is_deleted(state, id)) {
        text.set_color(UiColor::Error);
    }
}

#[cfg(test)]
#[path = "tests_message_logger_ghost.rs"]
mod tests;
