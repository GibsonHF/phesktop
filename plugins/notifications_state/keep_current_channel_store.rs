//! Persisted channel-location store and snowflake parsing for `keepCurrentChannel`.

use std::collections::BTreeMap;
use std::sync::{LazyLock, PoisonError, RwLock};

use phencord_common::PhencordConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::plugins::api::PluginContext;

use super::helpers::MAX_PERSISTED_ENTRIES;
use super::keep_current_channel::KEEP_CURRENT_CHANNEL_SPEC;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedChannelLocation {
    pub guild_id: Option<String>,
    pub channel_id: String,
    pub saved_at_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct KeepCurrentChannelPersisted {
    pub(super) last_location: Option<SavedChannelLocation>,
    pub(super) by_account: BTreeMap<String, SavedChannelLocation>,
}

impl KeepCurrentChannelPersisted {
    pub(super) fn enforce_caps(&mut self, max: usize) {
        while self.by_account.len() > max {
            let Some(oldest) = self
                .by_account
                .iter()
                .min_by_key(|(_, loc)| loc.saved_at_ms)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.by_account.remove(&oldest);
        }
    }

    pub(super) fn has_any(&self) -> bool {
        self.last_location.is_some() || !self.by_account.is_empty()
    }
}

pub(super) static KEEP_CURRENT_CHANNEL_STATE: LazyLock<RwLock<KeepCurrentChannelPersisted>> =
    LazyLock::new(|| RwLock::new(KeepCurrentChannelPersisted::default()));

pub(super) fn parse_snowflake(v: Option<&Value>) -> Option<u64> {
    let val = v?;
    val.as_str()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or_else(|| val.as_u64())
        .filter(|&id| id != 0)
}

pub(super) fn persist_store_async(val: Value) {
    let cfg = PhencordConfig::default();
    PluginContext::new(&KEEP_CURRENT_CHANNEL_SPEC, &cfg).save_store_async(val);
}

pub(super) fn drop_saved_location(account_id: Option<&str>, channel_id: &str) {
    let serialized = {
        let mut st = KEEP_CURRENT_CHANNEL_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let mut changed = false;
        if let Some(acct) = account_id.map(str::trim).filter(|s| !s.is_empty()) {
            if st.by_account.remove(acct).is_some() {
                changed = true;
            }
        }
        if st
            .last_location
            .as_ref()
            .is_some_and(|loc| loc.channel_id == channel_id)
        {
            st.last_location = None;
            changed = true;
        }
        changed.then(|| serde_json::to_value(&*st).ok()).flatten()
    };
    if let Some(val) = serialized {
        persist_store_async(val);
    }
}

pub(super) fn record_channel_inner(
    account_id: Option<&str>,
    guild_id: Option<&str>,
    channel_id: &str,
    now_ms: u64,
    ctx: Option<&PluginContext<'_>>,
    async_save: bool,
) -> Option<Value> {
    let clean_channel = channel_id.trim();
    if clean_channel.is_empty() {
        return None;
    }
    let clean_guild = guild_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let clean_acct = account_id.map(str::trim).filter(|s| !s.is_empty());

    let serialized = {
        let mut st = KEEP_CURRENT_CHANNEL_STATE
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let last_same = st.last_location.as_ref().is_some_and(|prev| {
            prev.channel_id == clean_channel && prev.guild_id == clean_guild
        });
        let acct_same = match clean_acct {
            Some(acct) => st.by_account.get(acct).is_some_and(|prev| {
                prev.channel_id == clean_channel && prev.guild_id == clean_guild
            }),
            None => true,
        };
        if async_save && last_same && acct_same {
            return None;
        }
        let loc = SavedChannelLocation {
            guild_id: clean_guild,
            channel_id: clean_channel.to_owned(),
            saved_at_ms: now_ms,
        };
        st.last_location = Some(loc.clone());
        if let Some(acct) = clean_acct {
            if !st.by_account.contains_key(acct) {
                st.enforce_caps(MAX_PERSISTED_ENTRIES.saturating_sub(1));
            }
            st.by_account.insert(acct.to_owned(), loc);
        }
        serde_json::to_value(&*st).ok()
    };
    if let (Some(c), Some(val)) = (ctx, serialized.as_ref()) {
        if async_save {
            c.save_store_async(val.clone());
        } else {
            c.save_store(val);
        }
    }
    serialized
}

/// Persists the currently active guild/channel location (globally and optionally per account).
pub fn keep_current_channel_record(
    account_id: Option<&str>,
    guild_id: Option<&str>,
    channel_id: &str,
    now_ms: u64,
    ctx: Option<&PluginContext<'_>>,
) {
    let _ = record_channel_inner(account_id, guild_id, channel_id, now_ms, ctx, false);
}

/// Returns the saved channel location to navigate back to on `READY` / account switch.
pub fn keep_current_channel_restore(account_id: Option<&str>) -> Option<SavedChannelLocation> {
    let st = KEEP_CURRENT_CHANNEL_STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(acct) = account_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(loc) = st.by_account.get(acct) {
            return Some(loc.clone());
        }
    }
    st.last_location.clone()
}
