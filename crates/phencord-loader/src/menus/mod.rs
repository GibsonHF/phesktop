//! Shared native context-menu runtime across Discord Phoenix's two menu pipelines, plus lazy
//! search-query serializer and floating-motion fade hooks.
//!
//! Strictly lazy zero-overhead invariant: [`init`] records resolved RVAs only and attaches **0**
//! hooks. Each hook group (Pipeline 1, Pipeline 2, Search serializer, Floating motion) attaches
//! on demand only when an active plugin registers for it.

#![cfg_attr(
    not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )),
    allow(dead_code)
)]

mod alloc;
mod extras;
mod layout;
mod pipeline1;
mod pipeline2;
#[forbid(unsafe_code)]
mod registry;
mod targets;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_extra;
#[cfg(test)]
mod tests_linux_layout;

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use phencord_sigscan::MenuSigs;

use crate::plugins::api::menus::{
    MenuContributor, MenuKind, SearchQueryPolicy, SearchQuerySnapshot,
};

#[cfg(test)]
use crate::plugins::api::menus::MenuItemSpec;
#[cfg(test)]
use crate::plugins::api::menus::MenuTarget;

const HOOK_BIT_P1: u8 = 1 << 0;
const HOOK_BIT_P2: u8 = 1 << 1;
const HOOK_BIT_SEARCH: u8 = 1 << 2;
const HOOK_BIT_MOTION: u8 = 1 << 3;

#[derive(Clone, Copy, Default)]
pub(super) struct MenuAddrs {
    pub(super) convert_app_menu: usize,
    pub(super) msg_menu_items: usize,
    pub(super) guild_menu_items: usize,
    pub(super) channel_menu_items: usize,
    pub(super) role_menu_items: usize,
    pub(super) role_settings_menu_items: usize,
    pub(super) search_result_menu: usize,
    pub(super) alloc: usize,
    pub(super) dealloc: usize,
    pub(super) hosted_menu_render: usize,
    pub(super) search_query_serialize: usize,
    pub(super) motion_enter: usize,
    pub(super) motion_exit: usize,
}

static ADDRS: OnceLock<MenuAddrs> = OnceLock::new();
static ATTACH_LOCK: Mutex<()> = Mutex::new(());
static ATTACHED_MASK: AtomicU8 = AtomicU8::new(0);

#[cfg(test)]
static REQUESTED_HOOK_MASK_FOR_TESTS: AtomicU8 = AtomicU8::new(0);

/// Records live menu, search, and floating-motion addresses without attaching any hooks.
///
/// # Safety
/// `sigs` must come from a verified `ScanReport` for the current Discord Phoenix process mapped at
/// `base_live`.
pub(crate) unsafe fn init(base_live: usize, sigs: &MenuSigs) {
    let live = |rva: Option<u64>| rva.map_or(0, |r| base_live.wrapping_add(r as usize));
    let resolved = MenuAddrs {
        convert_app_menu: live(sigs.convert_app_menu_rva),
        msg_menu_items: live(sigs.msg_menu_items_rva),
        guild_menu_items: live(sigs.guild_menu_items_rva),
        channel_menu_items: live(sigs.channel_menu_items_rva),
        role_menu_items: live(sigs.role_menu_items_rva),
        role_settings_menu_items: live(sigs.role_settings_menu_items_rva),
        search_result_menu: live(sigs.search_result_menu_rva),
        alloc: live(sigs.alloc_rva),
        dealloc: live(sigs.dealloc_rva),
        hosted_menu_render: live(sigs.hosted_menu_render_rva),
        search_query_serialize: live(sigs.search_query_serialize_rva),
        motion_enter: live(sigs.motion_enter_rva),
        motion_exit: live(sigs.motion_exit_rva),
    };
    if resolved.alloc != 0 && resolved.dealloc != 0 {
        // SAFETY: `alloc` and `dealloc` are Discord's `__rust_alloc` and `__rust_dealloc`.
        unsafe { layout::set_allocator(resolved.alloc, resolved.dealloc) };
    }
    layout::set_layout_strides(
        sigs.menu_item_stride,
        sigs.hosted_item_stride,
        sigs.msg_target_msg_off,
    );
    let _ = ADDRS.set(resolved);
}

fn ensure_hook_bits(want: u8) {
    #[cfg(test)]
    REQUESTED_HOOK_MASK_FOR_TESTS.fetch_or(want, Ordering::Release);

    let missing = want & !ATTACHED_MASK.load(Ordering::Acquire);
    if missing == 0 {
        return;
    }
    let Some(addrs) = ADDRS.get() else {
        return;
    };
    let _guard = ATTACH_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let current = ATTACHED_MASK.load(Ordering::Acquire);
    let mut next = current;

    if (want & HOOK_BIT_P1) != 0 && (current & HOOK_BIT_P1) == 0 {
        // SAFETY: `addrs` came from `init` with verified live Discord process addresses.
        if unsafe { pipeline1::attach(addrs) } {
            next |= HOOK_BIT_P1;
        }
    }
    if (want & HOOK_BIT_P2) != 0 && (current & HOOK_BIT_P2) == 0 {
        // SAFETY: `addrs` came from `init` with verified live Discord process addresses.
        if unsafe { pipeline2::attach(addrs) } {
            next |= HOOK_BIT_P2;
        }
    }
    if (want & HOOK_BIT_SEARCH) != 0 && (current & HOOK_BIT_SEARCH) == 0 {
        // SAFETY: `addrs` came from `init` with verified live Discord process addresses.
        if unsafe { extras::attach_search(addrs) } {
            next |= HOOK_BIT_SEARCH;
        }
    }
    if (want & HOOK_BIT_MOTION) != 0 && (current & HOOK_BIT_MOTION) == 0 {
        // SAFETY: `addrs` came from `init` with verified live Discord process addresses.
        if unsafe { extras::attach_motion(addrs) } {
            next |= HOOK_BIT_MOTION;
        }
    }
    ATTACHED_MASK.store(next, Ordering::Release);
}

/// Registers (or replaces) the context-menu contributor for `plugin_id` and lazily attaches the
/// required pipeline hook(s).
pub(crate) fn register_contributor(
    plugin_id: &'static str,
    kinds: &[MenuKind],
    contributor: MenuContributor,
) {
    let (needs_p1, needs_p2) = registry::register_contributor(plugin_id, kinds, contributor);
    let mut want = 0u8;
    if needs_p1 {
        want |= HOOK_BIT_P1;
    }
    if needs_p2 {
        want |= HOOK_BIT_P2;
    }
    if want != 0 {
        ensure_hook_bits(want);
    }
}

/// Removes all menu contributors, pending click slots, search policies, and motion overrides
/// owned by `plugin_id`.
pub(crate) fn unregister_plugin(plugin_id: &'static str) {
    registry::unregister_plugin(plugin_id);
}

/// Sets or clears a search-query serialization policy owned by `plugin_id`.
pub(crate) fn set_search_query_policy(plugin_id: &'static str, policy: Option<SearchQueryPolicy>) {
    if registry::set_search_query_policy(plugin_id, policy) {
        ensure_hook_bits(HOOK_BIT_SEARCH);
    }
}

/// Returns the most recently observed search query snapshot, if any.
pub(crate) fn last_search_snapshot() -> Option<SearchQuerySnapshot> {
    registry::last_search_snapshot()
}

/// Enables or disables floating overlay/modal fade suppression for `plugin_id`.
pub(crate) fn set_motion_fade_disabled(plugin_id: &'static str, disabled: bool) {
    if registry::set_motion_fade_disabled(plugin_id, disabled) {
        ensure_hook_bits(HOOK_BIT_MOTION);
    }
}

#[cfg(test)]
pub(crate) fn collect_items_for_tests(target: &MenuTarget) -> Vec<MenuItemSpec> {
    registry::collect_items_for_tests(target)
}

#[cfg(test)]
pub(crate) fn collect_prepared_for_tests(
    target: &MenuTarget,
    existing_ids: &std::collections::HashSet<String>,
    existing_labels: &std::collections::HashSet<String>,
) -> Vec<registry::PreparedMenuItem> {
    registry::collect_prepared_items(target, existing_ids, existing_labels)
}

#[cfg(test)]
pub(crate) fn is_motion_fade_disabled_for_tests() -> bool {
    registry::is_motion_fade_disabled()
}

#[cfg(test)]
pub(crate) fn effective_search_policy_for_tests() -> SearchQueryPolicy {
    registry::effective_search_policy()
}

#[cfg(test)]
pub(crate) fn requested_hook_mask_for_tests() -> u8 {
    REQUESTED_HOOK_MASK_FOR_TESTS.load(Ordering::Acquire)
}

#[cfg(test)]
pub(crate) fn reset_for_tests() {
    registry::reset_for_tests();
    targets::reset_targets_for_tests();
    layout::reset_layout_strides_for_tests();
    REQUESTED_HOOK_MASK_FOR_TESTS.store(0, Ordering::Release);
}
