//! Resolved live addresses and layout offsets for Discord REST, `State` store, ops, and files.

#![forbid(unsafe_code)]

use std::sync::{PoisonError, RwLock};

use phencord_sigscan::ActionSigs;

use super::addrs::ResolvedActions;

/// Maximum accepted byte size for a Discord async op future state machine.
pub(super) const MAX_OP_FUTURE_BYTES: usize = 0x1000;

/// Live runtime addresses and offsets for REST, `State` store, ops, and file actions.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ResolvedStoreActions {
    // REST
    pub request: Option<usize>,
    pub options_default: Option<usize>,
    pub options_drop: Option<usize>,
    pub boxed_future_drop: Option<usize>,
    pub response_drop: Option<usize>,
    pub json_parse: Option<usize>,
    pub json_value_drop: Option<usize>,
    pub http_error_drop: Option<usize>,
    pub client_spawn: Option<usize>,
    pub join_handle_drop: Option<usize>,
    pub client_http_off: Option<usize>,
    pub client_store_off: Option<usize>,
    // Store
    pub read_lock: Option<usize>,
    pub read_unlock: Option<usize>,
    pub read_lock_takes_client: bool,
    pub user_get: Option<usize>,
    pub channel_get: Option<usize>,
    pub guild_get: Option<usize>,
    pub guild_bucket_stride: usize,
    pub channel_map_entries_off: Option<usize>,
    pub current_user_off: Option<usize>,
    pub users_off: Option<usize>,
    pub channels_off: Option<usize>,
    pub guilds_off: Option<usize>,
    pub read_states_off: Option<usize>,
    pub relationships_off: Option<usize>,
    pub voice_guilds_off: Option<usize>,
    // Ops & files
    pub save_to_downloads: Option<usize>,
    pub fetch_attachment: Option<usize>,
    pub mark_channel_read_spawn: Option<usize>,
    pub mark_channel_read_detach: Option<usize>,
    pub mark_channel_read_fut_size: Option<usize>,
    pub mark_guilds_read_spawn: Option<usize>,
    pub mark_guilds_read_detach: Option<usize>,
    pub mark_guilds_read_fut_size: Option<usize>,
    pub mark_guilds_read_wrap: Option<usize>,
    pub mark_guilds_read_inner_size: Option<usize>,
    pub pick_status: Option<usize>,
    pub status_label: Option<usize>,
}

impl ResolvedStoreActions {
    pub(super) fn from_sigs(base_live: usize, s: &ActionSigs) -> Self {
        let live = |rva: Option<u64>| rva.map(|r| base_live.wrapping_add(r as usize));
        let (r, st, o) = (&s.rest, &s.store, &s.ops);
        Self {
            request: live(r.request_rva),
            options_default: live(r.options_default_rva),
            options_drop: live(r.options_drop_rva),
            boxed_future_drop: live(r.boxed_future_drop_rva),
            response_drop: live(r.response_drop_rva),
            json_parse: live(r.json_parse_rva),
            json_value_drop: live(r.json_value_drop_rva),
            http_error_drop: live(r.http_error_drop_rva),
            client_spawn: live(r.client_spawn_rva),
            join_handle_drop: live(r.join_handle_drop_rva),
            client_http_off: r.client_http_off,
            client_store_off: r.client_store_off,
            read_lock: live(st.read_lock_rva),
            read_unlock: live(st.read_unlock_rva),
            read_lock_takes_client: st.read_lock_takes_client,
            user_get: live(st.user_get_rva),
            channel_get: live(st.channel_get_rva),
            guild_get: live(st.guild_get_rva),
            guild_bucket_stride: st.guild_bucket_stride.unwrap_or(0x3C0),
            channel_map_entries_off: st.channel_map_entries_off,
            current_user_off: st.current_user_off,
            users_off: st.users_off,
            channels_off: st.channels_off,
            guilds_off: st.guilds_off,
            read_states_off: st.read_states_off,
            relationships_off: st.relationships_off,
            voice_guilds_off: st.voice_guilds_off,
            save_to_downloads: live(o.save_to_downloads_rva),
            fetch_attachment: live(o.fetch_attachment_rva),
            mark_channel_read_spawn: live(o.mark_channel_read_spawn_rva),
            mark_channel_read_detach: live(o.mark_channel_read_detach_rva),
            mark_channel_read_fut_size: o.mark_channel_read_fut_size,
            mark_guilds_read_spawn: live(o.mark_guilds_read_spawn_rva),
            mark_guilds_read_detach: live(o.mark_guilds_read_detach_rva),
            mark_guilds_read_fut_size: o.mark_guilds_read_fut_size,
            mark_guilds_read_wrap: live(o.mark_guilds_read_wrap_rva),
            mark_guilds_read_inner_size: o.mark_guilds_read_inner_size,
            pick_status: live(o.pick_status_rva),
            status_label: live(o.status_label_rva),
        }
    }

    pub(super) fn has_rest(&self, core: &ResolvedActions) -> bool {
        core.has_update_wrapper()
            && core.try_global_accounts.is_some()
            && core.first_account.is_some()
            && core.location.is_some()
            && core.alloc.is_some()
            && core.dealloc.is_some()
            && self.request.is_some()
            && self.options_drop.is_some()
            && self.boxed_future_drop.is_some()
            && self.response_drop.is_some()
            && self.json_parse.is_some()
            && self.json_value_drop.is_some()
            && self.http_error_drop.is_some()
            && self.client_spawn.is_some()
            && self.join_handle_drop.is_some()
            && self.client_http_off.is_some()
    }

    pub(super) fn has_store_read(&self, core: &ResolvedActions) -> bool {
        core.has_update_wrapper()
            && core.try_global_accounts.is_some()
            && core.first_account.is_some()
            && core.location.is_some()
            && self.client_store_off.is_some()
            && self.read_lock.is_some()
            && self.read_unlock.is_some()
            && self.current_user_off.is_some()
            && self.user_get.is_some()
            && self.channel_get.is_some()
            && self.guild_get.is_some()
            && self.users_off.is_some()
            && self.channels_off.is_some()
            && self.guilds_off.is_some()
            && self.read_states_off.is_some()
            && self.relationships_off.is_some()
            && self.voice_guilds_off.is_some()
    }

    pub(super) fn has_mark_channel(&self, core: &ResolvedActions) -> bool {
        core.has_update_wrapper()
            && core.try_global_accounts.is_some()
            && core.first_account.is_some()
            && core.account_key.is_some()
            && core.location.is_some()
            && self.mark_channel_read_spawn.is_some()
            && self.mark_channel_read_detach.is_some()
            && self
                .mark_channel_read_fut_size
                .is_some_and(|sz| (0x20..=MAX_OP_FUTURE_BYTES).contains(&sz))
    }

    pub(super) fn has_mark_guilds(&self, core: &ResolvedActions) -> bool {
        core.has_update_wrapper()
            && core.try_global_accounts.is_some()
            && core.first_account.is_some()
            && core.account_key.is_some()
            && core.location.is_some()
            && core.alloc.is_some()
            && self.mark_guilds_read_spawn.is_some()
            && self.mark_guilds_read_detach.is_some()
            && self
                .mark_guilds_read_fut_size
                .is_some_and(|sz| (0x40..=MAX_OP_FUTURE_BYTES).contains(&sz))
            && self.guilds_future_layout_is_valid()
    }

    fn guilds_future_layout_is_valid(&self) -> bool {
        match (self.mark_guilds_read_wrap, self.mark_guilds_read_inner_size) {
            (None, None) => true,
            (Some(_), Some(inner)) => {
                inner >= 0x20
                    && inner.is_multiple_of(8)
                    && self.mark_guilds_read_fut_size.is_some_and(|sz| inner + 8 < sz)
            }
            _ => false,
        }
    }

    pub(super) fn has_set_status(&self, core: &ResolvedActions) -> bool {
        core.has_update_wrapper()
            && core.try_global_accounts.is_some()
            && core.first_account.is_some()
            && self.pick_status.is_some()
            && self.status_label.is_some()
    }

    pub(super) fn has_fetch_attachment(&self, core: &ResolvedActions) -> bool {
        core.has_update_wrapper()
            && core.platform_state.is_some()
            && core.platform_state_layout().is_some()
            && core.windows_slot_layout().is_some()
            && core.alloc.is_some()
            && core.dealloc.is_some()
            && self.fetch_attachment.is_some()
    }
}

/// Returns `true` when `sigs` contains every field required by `actions::rest`.
pub(crate) fn has_rest_sigs(sigs: &ActionSigs) -> bool {
    let core = ResolvedActions::from_sigs(0, sigs);
    ResolvedStoreActions::from_sigs(0, sigs).has_rest(&core)
}

/// Returns `true` when `sigs` contains every field required by `actions::read`.
pub(crate) fn has_store_sigs(sigs: &ActionSigs) -> bool {
    let core = ResolvedActions::from_sigs(0, sigs);
    ResolvedStoreActions::from_sigs(0, sigs).has_store_read(&core)
}

/// Returns `true` when `sigs` contains every field required by `actions::set_status`.
pub(crate) fn has_set_status_sigs(sigs: &ActionSigs) -> bool {
    let core = ResolvedActions::from_sigs(0, sigs);
    ResolvedStoreActions::from_sigs(0, sigs).has_set_status(&core)
}

/// Returns `true` when `sigs` contains every field required by `actions::fetch_attachment`.
pub(crate) fn has_fetch_attachment_sigs(sigs: &ActionSigs) -> bool {
    let core = ResolvedActions::from_sigs(0, sigs);
    ResolvedStoreActions::from_sigs(0, sigs).has_fetch_attachment(&core)
}

static STORE_ADDRS: RwLock<Option<ResolvedStoreActions>> = RwLock::new(None);

/// Stores validated live store/REST/ops addresses resolved at bootstrap (enabled on `Windows x64`,
/// and `macOS arm64` when `ACTIONS_ENABLED_ON_MACOS` is true; and `Linux x86_64`; fail-closed on Intel Mac
/// and Windows arm64).
pub(super) fn store_from_sigs(base_live: usize, sigs: &ActionSigs) {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if !super::addrs::ACTIONS_ENABLED_ON_MACOS {
        *STORE_ADDRS.write().unwrap_or_else(PoisonError::into_inner) = None;
        log::info!(
            "actions: store/REST/ops disabled on macOS arm64 (rest={}/12, store={}/12, ops={}/10 scanned)",
            sigs.rest.resolved_count(),
            sigs.store.resolved_count(),
            sigs.ops.resolved_count(),
        );
        return;
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
    )))]
    {
        let _ = (base_live, sigs);
        *STORE_ADDRS.write().unwrap_or_else(PoisonError::into_inner) = None;
    }
    #[cfg(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
    ))]
    {
        let resolved = ResolvedStoreActions::from_sigs(base_live, sigs);
        *STORE_ADDRS.write().unwrap_or_else(PoisonError::into_inner) = Some(resolved);
        log::info!(
            "actions: store/REST/ops initialized (rest={}/12, store={}/12, ops={}/10)",
            sigs.rest.resolved_count(),
            sigs.store.resolved_count(),
            sigs.ops.resolved_count(),
        );
    }
}

pub(super) fn store_addrs() -> Option<ResolvedStoreActions> {
    *STORE_ADDRS.read().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
pub(super) fn set_store_addrs_for_tests(val: Option<ResolvedStoreActions>) {
    *STORE_ADDRS.write().unwrap_or_else(PoisonError::into_inner) = val;
}
