//! Resolved live action addresses, code-derived layout validators, macOS arm64 enable switch,
//! and once-per-field/once-per-action warning deduplication.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{PoisonError, RwLock};

use phencord_sigscan::ActionSigs;

/// Expected `App::windows` slot stride in bytes (`{ *mut Window (+0), version: u32 (+8) }`).
const EXPECTED_WINDOW_SLOT_SIZE: usize = 16;

/// Master switch enabling the verified macOS arm64 actions runtime (Intel Mac remains gated off).
pub(crate) const ACTIONS_ENABLED_ON_MACOS: bool = true;

pub(super) const WARN_UNSUPPORTED: u64 = 1 << 0;
pub(super) const WARN_UNINIT: u64 = 1 << 1;
pub(super) const WARN_TOAST: u64 = 1 << 2;
pub(super) const WARN_CONFIRM: u64 = 1 << 3;
pub(super) const WARN_CLIPBOARD: u64 = 1 << 4;
pub(super) const WARN_OPEN_URL: u64 = 1 << 5;
pub(super) const WARN_NAVIGATE: u64 = 1 << 6;
pub(super) const WARN_VISIBLE_CHANNEL: u64 = 1 << 7;
pub(super) const WARN_COMPOSER_INSERT: u64 = 1 << 8;
pub(super) const WARN_COMPOSER_REPLACE: u64 = 1 << 9;
pub(super) const WARN_COMPOSER_TEXT: u64 = 1 << 10;
pub(super) const WARN_COMPOSER_MENTION: u64 = 1 << 11;
pub(super) const WARN_NOTIFY_VIEW: u64 = 1 << 12;
pub(super) const WARN_OFF_UI_THREAD: u64 = 1 << 13;
pub(super) const WARN_NO_VISIBLE_PANE: u64 = 1 << 14;
pub(super) const WARN_AMBIGUOUS_ACCOUNT: u64 = 1 << 15;
pub(super) const WARN_STORE_READ: u64 = 1 << 16;
pub(super) const WARN_REST: u64 = 1 << 17;
pub(super) const WARN_MARK_CHANNEL_READ: u64 = 1 << 18;
pub(super) const WARN_MARK_GUILDS_READ: u64 = 1 << 19;
pub(super) const WARN_SET_STATUS: u64 = 1 << 20;
pub(super) const WARN_FETCH_ATTACHMENT: u64 = 1 << 21;
pub(super) const WARN_SAVE_TO_DOWNLOADS: u64 = 1 << 22;
pub(super) const WARN_NO_APP_PTR: u64 = 1 << 23;

/// Validated `ChatPane` and `Workspace` vtable slots derived from the running Discord binary.
#[derive(Clone, Copy, Debug)]
pub(super) struct PaneLayout {
    pub entity_map_off: usize,
    pub workspace_panes_off: usize,
    pub panes_host_list_slot: usize,
    pub channel_slot: usize,
    pub in_window_slot: usize,
    pub insert_slot: usize,
    pub get_text_slot: usize,
    pub replace_slot: usize,
}

/// Live runtime addresses and code-derived layout constants resolved from `ActionSigs` + `base_live`.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ResolvedActions {
    pub app_borrow_mut: Option<usize>,
    pub app_finish_update: Option<usize>,
    pub app_guard_drop: Option<usize>,
    pub pending_updates_off: Option<usize>,
    pub location: Option<usize>,
    pub entity_map_read: Option<usize>,
    pub app_notify: Option<usize>,
    pub try_global_accounts: Option<usize>,
    pub first_account: Option<usize>,
    #[allow(dead_code)]
    pub shared_client: Option<usize>,
    pub account_key: Option<usize>,
    pub deep_link: Option<usize>,
    pub platform_state: Option<usize>,
    pub window_workspace: Option<usize>,
    pub window_workspace_takes_window_id: bool,
    pub entry_window_off: Option<usize>,
    pub composer_mention: Option<usize>,
    pub workspace_panes_off: Option<usize>,
    pub toast: Option<usize>,
    pub confirm: Option<usize>,
    pub clipboard_new_string: Option<usize>,
    pub write_to_clipboard: Option<usize>,
    pub task_detach: Option<usize>,
    pub open_url: Option<usize>,
    pub alloc: Option<usize>,
    pub dealloc: Option<usize>,
    // Code-derived layout constants validated against the running Discord binary.
    pub entity_map_off: Option<usize>,
    pub app_windows_ptr_off: Option<usize>,
    pub app_windows_len_off: Option<usize>,
    pub app_windows_slot_size: Option<usize>,
    pub app_weak_self_off: Option<usize>,
    pub app_platform_off: Option<usize>,
    pub platform_active_window_slot: Option<usize>,
    pub platform_state_ptr_off: Option<usize>,
    pub platform_state_len_off: Option<usize>,
    pub platform_state_entry_stride: Option<usize>,
    pub panes_host_list_slot: Option<usize>,
    pub chat_pane_channel_slot: Option<usize>,
    pub chat_pane_in_window_slot: Option<usize>,
    pub chat_pane_insert_slot: Option<usize>,
    pub chat_pane_get_text_slot: Option<usize>,
    pub chat_pane_replace_slot: Option<usize>,
}

fn valid_slot(slot: Option<usize>) -> Option<usize> {
    let s = slot?;
    (0x18..=0x400).contains(&s).then_some(s).filter(|v| v % 8 == 0)
}

fn valid_offset(off: Option<usize>, max: usize) -> Option<usize> {
    let o = off?;
    (o > 0 && o <= max && o % 8 == 0).then_some(o)
}

impl ResolvedActions {
    pub(super) fn from_sigs(base_live: usize, s: &ActionSigs) -> Self {
        let live = |rva: Option<u64>| rva.map(|r| base_live.wrapping_add(r as usize));
        Self {
            app_borrow_mut: live(s.app_borrow_mut_rva),
            app_finish_update: live(s.app_finish_update_rva),
            app_guard_drop: live(s.app_guard_drop_rva),
            pending_updates_off: s.pending_updates_off,
            location: live(s.location_rva),
            entity_map_read: live(s.entity_map_read_rva),
            app_notify: live(s.app_notify_rva),
            try_global_accounts: live(s.try_global_accounts_rva),
            first_account: live(s.first_account_rva),
            shared_client: live(s.shared_client_rva),
            account_key: live(s.account_key_rva),
            deep_link: live(s.deep_link_rva),
            platform_state: live(s.platform_state_rva),
            window_workspace: live(s.window_workspace_rva),
            window_workspace_takes_window_id: s.window_workspace_takes_window_id,
            entry_window_off: s.entry_window_off,
            composer_mention: live(s.composer_mention_rva),
            workspace_panes_off: s.workspace_panes_off,
            toast: live(s.toast_rva),
            confirm: live(s.confirm_rva),
            clipboard_new_string: live(s.clipboard_new_string_rva),
            write_to_clipboard: live(s.write_to_clipboard_rva),
            task_detach: live(s.task_detach_rva),
            open_url: live(s.open_url_rva),
            alloc: live(s.alloc_rva),
            dealloc: live(s.dealloc_rva),
            entity_map_off: s.entity_map_off,
            app_windows_ptr_off: s.app_windows_ptr_off,
            app_windows_len_off: s.app_windows_len_off,
            app_windows_slot_size: s.app_windows_slot_size,
            app_weak_self_off: s.app_weak_self_off,
            app_platform_off: s.app_platform_off,
            platform_active_window_slot: s.platform_active_window_slot,
            platform_state_ptr_off: s.platform_state_ptr_off,
            platform_state_len_off: s.platform_state_len_off,
            platform_state_entry_stride: s.platform_state_entry_stride,
            panes_host_list_slot: s.panes_host_list_slot,
            chat_pane_channel_slot: s.chat_pane_channel_slot,
            chat_pane_in_window_slot: s.chat_pane_in_window_slot,
            chat_pane_insert_slot: s.chat_pane_insert_slot,
            chat_pane_get_text_slot: s.chat_pane_get_text_slot,
            chat_pane_replace_slot: s.chat_pane_replace_slot,
        }
    }

    pub(super) fn has_update_wrapper(&self) -> bool {
        self.app_borrow_mut.is_some()
            && self.app_finish_update.is_some()
            && self.app_guard_drop.is_some()
            && valid_offset(self.pending_updates_off, 0x2000).is_some()
            && valid_offset(self.app_weak_self_off, 0x1000).is_some()
            && self.location.is_some()
    }

    /// Validated `(ptr_off, len_off, slot_size)` for `App::windows` (`slot_size == 16`).
    pub(super) fn windows_slot_layout(&self) -> Option<(usize, usize, usize)> {
        let ptr_off = valid_offset(self.app_windows_ptr_off, 0x1000)?;
        let len_off = valid_offset(self.app_windows_len_off, 0x1000)?;
        let slot_size = self.app_windows_slot_size?;
        if slot_size != EXPECTED_WINDOW_SLOT_SIZE || len_off != ptr_off + 8 {
            return None;
        }
        Some((ptr_off, len_off, slot_size))
    }

    /// Validated `(ptr_off, len_off, entry_stride, entry_window_off)` for `PlatformState`.
    pub(super) fn platform_state_layout(&self) -> Option<(usize, usize, usize, usize)> {
        let ptr_off = valid_offset(self.platform_state_ptr_off, 0x100)?;
        let len_off = valid_offset(self.platform_state_len_off, 0x100)?;
        let stride = self.platform_state_entry_stride?;
        let win_off = valid_offset(self.entry_window_off, 0x800)?;
        if len_off != ptr_off + 8
            || !(0x40..=0x800).contains(&stride)
            || stride % 8 != 0
            || win_off + 8 > stride
        {
            return None;
        }
        Some((ptr_off, len_off, stride, win_off))
    }

    /// Validated `(app_platform_off, active_window_slot)` for `Platform::active_window`.
    pub(super) fn active_window_layout(&self) -> Option<(usize, usize)> {
        let plat_off = valid_offset(self.app_platform_off, 0x1000)?;
        let slot = valid_slot(self.platform_active_window_slot)?;
        Some((plat_off, slot))
    }

    /// Validated `ChatPane` and `Workspace` offsets/vtable slots; fails closed if any is missing
    /// or shifted into an invalid/duplicate slot.
    pub(super) fn pane_layout(&self) -> Option<PaneLayout> {
        let entity_map_off = valid_offset(self.entity_map_off, 0x400)?;
        let workspace_panes_off = valid_offset(self.workspace_panes_off, 0x4000)?;
        let panes_host_list_slot = valid_slot(self.panes_host_list_slot)?;
        let channel_slot = valid_slot(self.chat_pane_channel_slot)?;
        let in_window_slot = valid_slot(self.chat_pane_in_window_slot)?;
        let insert_slot = valid_slot(self.chat_pane_insert_slot)?;
        let get_text_slot = valid_slot(self.chat_pane_get_text_slot)?;
        let replace_slot = valid_slot(self.chat_pane_replace_slot)?;
        let slots = [
            channel_slot,
            in_window_slot,
            insert_slot,
            get_text_slot,
            replace_slot,
        ];
        for i in 0..slots.len() {
            for j in (i + 1)..slots.len() {
                if slots[i] == slots[j] {
                    return None;
                }
            }
        }
        Some(PaneLayout {
            entity_map_off,
            workspace_panes_off,
            panes_host_list_slot,
            channel_slot,
            in_window_slot,
            insert_slot,
            get_text_slot,
            replace_slot,
        })
    }

    /// Whether all action addresses required for `actions::toast` resolved.
    pub(super) fn has_toast_actions(&self) -> bool {
        self.has_update_wrapper()
            && self.try_global_accounts.is_some()
            && self.first_account.is_some()
            && self.account_key.is_some()
            && self.toast.is_some()
            && self.alloc.is_some()
    }

    /// Whether all action addresses and layouts required by `viewRaw` (`copy_text` + `toast`) resolved.
    pub(super) fn has_view_raw_actions(&self) -> bool {
        self.has_toast_actions()
            && self.clipboard_new_string.is_some()
            && self.write_to_clipboard.is_some()
            && self.task_detach.is_some()
    }

    /// Whether all action addresses and layouts required by `keepCurrentChannel` (`navigate` + `visible_channel`) resolved.
    pub(super) fn has_keep_current_channel_actions(&self) -> bool {
        self.has_update_wrapper()
            && self.deep_link.is_some()
            && self.platform_state.is_some()
            && self.window_workspace.is_some()
            && self.entity_map_read.is_some()
            && self.dealloc.is_some()
            && self.windows_slot_layout().is_some()
            && self.platform_state_layout().is_some()
            && self.pane_layout().is_some()
    }

    /// Whether all action addresses and layouts required by `composer_insert` resolved.
    pub(super) fn has_composer_insert_actions(&self) -> bool {
        self.has_update_wrapper()
            && self.platform_state.is_some()
            && self.window_workspace.is_some()
            && self.entity_map_read.is_some()
            && self.dealloc.is_some()
            && self.windows_slot_layout().is_some()
            && self.platform_state_layout().is_some()
            && self.pane_layout().is_some()
    }

    /// Whether all action addresses and layouts required by `composer_text` resolved.
    pub(super) fn has_composer_text_actions(&self) -> bool {
        self.has_composer_insert_actions()
    }

    /// Whether all action addresses and layouts required by `composer_mention` resolved.
    pub(super) fn has_composer_mention_actions(&self) -> bool {
        self.has_update_wrapper()
            && self.platform_state.is_some()
            && self.window_workspace.is_some()
            && self.entity_map_read.is_some()
            && self.entity_map_off.is_some()
            && self.windows_slot_layout().is_some()
            && self.platform_state_layout().is_some()
            && self.composer_mention.is_some()
    }
}

/// Returns `true` when `sigs` contains every action address needed for `actions::toast`.
pub(crate) fn has_toast_sigs(sigs: &ActionSigs) -> bool {
    ResolvedActions::from_sigs(0, sigs).has_toast_actions()
}

/// Returns `true` when `sigs` contains every action address/layout needed by `viewRaw`.
pub(crate) fn has_view_raw_sigs(sigs: &ActionSigs) -> bool {
    ResolvedActions::from_sigs(0, sigs).has_view_raw_actions()
}

/// Returns `true` when `sigs` contains every action address/layout needed by `keepCurrentChannel`.
pub(crate) fn has_keep_current_channel_sigs(sigs: &ActionSigs) -> bool {
    ResolvedActions::from_sigs(0, sigs).has_keep_current_channel_actions()
}

/// Returns `true` when `sigs` contains every action address/layout needed by `composer_insert`.
pub(crate) fn has_composer_insert_sigs(sigs: &ActionSigs) -> bool {
    ResolvedActions::from_sigs(0, sigs).has_composer_insert_actions()
}

/// Returns `true` when `sigs` contains every action address/layout needed by `composer_text`.
pub(crate) fn has_composer_text_sigs(sigs: &ActionSigs) -> bool {
    ResolvedActions::from_sigs(0, sigs).has_composer_text_actions()
}

/// Returns `true` when `sigs` contains every action address/layout needed by `composer_mention`.
pub(crate) fn has_composer_mention_sigs(sigs: &ActionSigs) -> bool {
    ResolvedActions::from_sigs(0, sigs).has_composer_mention_actions()
}

static ADDRS: RwLock<Option<ResolvedActions>> = RwLock::new(None);
/// One-shot runtime sanity verdict for `APP_PTR`: `0` = unchecked, `1` = passed, `2` = failed.
pub(super) static APP_SANITY: AtomicU8 = AtomicU8::new(0);
/// Bitmask guarding once-per-field/once-per-action warnings.
static WARNED_BITS: AtomicU64 = AtomicU64::new(0);

/// Logs `msg` at most once per process for `bit`.
pub(super) fn warn_once(bit: u64, msg: &str) {
    if (WARNED_BITS.fetch_or(bit, Ordering::AcqRel) & bit) == 0 {
        log::warn!("{msg}");
    }
}

/// Returns whether the actions runtime is enabled on this OS + architecture (`Windows x64`, and
/// `macOS arm64` when [`ACTIONS_ENABLED_ON_MACOS`] is true, and `Linux x86_64`; off on Intel Mac, Windows arm64).
pub(super) fn platform_actions_enabled() -> bool {
    let os_enabled = cfg!(all(target_os = "windows", target_arch = "x86_64"))
        || cfg!(all(target_os = "linux", target_arch = "x86_64"))
        || (cfg!(all(target_os = "macos", target_arch = "aarch64")) && ACTIONS_ENABLED_ON_MACOS);
    #[cfg(test)]
    {
        if let Some(forced) = super::tests::forced_platform_supported() {
            return forced;
        }
        if super::tests::has_fake_post() {
            return true;
        }
    }
    os_enabled
}

/// Returns resolved addresses if actions are enabled on this OS and initialized, logging at most
/// once when disabled or uninitialized.
pub(super) fn addrs_if_ready() -> Option<ResolvedActions> {
    if !platform_actions_enabled() {
        warn_once(
            WARN_UNSUPPORTED,
            "actions: disabled on this platform; actions are logged no-ops",
        );
        return None;
    }
    if APP_SANITY.load(Ordering::Acquire) == 2 {
        return None;
    }
    let Some(a) = *ADDRS.read().unwrap_or_else(PoisonError::into_inner) else {
        warn_once(
            WARN_UNINIT,
            "actions: scanner addresses not initialized; actions are no-ops",
        );
        return None;
    };
    Some(a)
}

/// Stores validated live addresses resolved by `app::init`.
pub(super) fn store_from_sigs(base_live: usize, sigs: &ActionSigs) {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if !ACTIONS_ENABLED_ON_MACOS {
        *ADDRS.write().unwrap_or_else(PoisonError::into_inner) = None;
        log::info!(
            "actions: disabled on macOS arm64 ({}/25 core, {}/{} total scanned)",
            sigs.core_resolved_count(),
            sigs.resolved_count(),
            ActionSigs::TOTAL_FIELDS,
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
        *ADDRS.write().unwrap_or_else(PoisonError::into_inner) = None;
        log::info!("actions: disabled on this platform/architecture");
    }
    #[cfg(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
    ))]
    {
        let resolved = ResolvedActions::from_sigs(base_live, sigs);
        let inlined_opts = sigs.rest.options_default_rva.is_none()
            && sigs.rest.request_rva.is_some()
            && sigs.rest.options_drop_rva.is_some();
        let missing: Vec<&'static str> = sigs
            .all_fields()
            .into_iter()
            .filter_map(|(name, val)| {
                (val.is_none() && !(inlined_opts && name == "rest.options_default_rva"))
                    .then_some(name)
            })
            .collect();
        if !missing.is_empty() {
            log::warn!(
                "actions: missing {} scan field(s): {}",
                missing.len(),
                missing.join(", ")
            );
        }
        *ADDRS.write().unwrap_or_else(PoisonError::into_inner) = Some(resolved);
        log::info!(
            "actions: initialized ({}/25 core, {}/{} total, wrapper={}, panes={})",
            sigs.core_resolved_count(),
            sigs.resolved_count(),
            ActionSigs::TOTAL_FIELDS,
            resolved.has_update_wrapper(),
            resolved.pane_layout().is_some(),
        );
    }
}

#[cfg(test)]
pub(super) fn set_addrs_for_tests(val: Option<ResolvedActions>) {
    *ADDRS.write().unwrap_or_else(PoisonError::into_inner) = val;
}

#[cfg(test)]
pub(super) fn reset_addrs_for_tests() {
    APP_SANITY.store(0, Ordering::Release);
    WARNED_BITS.store(0, Ordering::Release);
    set_addrs_for_tests(None);
}

#[cfg(test)]
pub(super) fn app_sanity_state_for_tests() -> u8 {
    APP_SANITY.load(Ordering::Acquire)
}
