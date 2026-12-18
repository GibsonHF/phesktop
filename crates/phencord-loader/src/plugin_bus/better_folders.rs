#![cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    allow(dead_code)
)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_sigscan::PluginHookSigs;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use super::retry::SyncOutcome;

static WANTED: AtomicBool = AtomicBool::new(false);
static CLOSE_OTHERS: AtomicBool = AtomicBool::new(false);

static ORIG_TOGGLE: AtomicUsize = AtomicUsize::new(0);
static SILENT_SET: AtomicUsize = AtomicUsize::new(0);
static COLLAPSE_ALL: AtomicUsize = AtomicUsize::new(0);

type ToggleFn = unsafe extern "C" fn(usize, u64, u8) -> u8;
type SilentSetFn = unsafe extern "C" fn(usize, u64, u8);
type CollapseAllFn = unsafe extern "C" fn(usize);

pub(crate) fn configure(wanted: bool, close_others: bool) {
    CLOSE_OTHERS.store(close_others, Ordering::Release);
    WANTED.store(wanted, Ordering::Release);
}

fn opened_by_toggle(was_expanded: u8, now_expanded: u8) -> bool {
    was_expanded == 0 && now_expanded != 0
}

unsafe fn close_other_folders(ctx: usize, keep: u64) {
    let silent_set = SILENT_SET.load(Ordering::Acquire);
    let collapse_all = COLLAPSE_ALL.load(Ordering::Acquire);
    if ctx == 0 || silent_set == 0 || collapse_all == 0 {
        return;
    }
    unsafe {
        let collapse_all = std::mem::transmute::<usize, CollapseAllFn>(collapse_all);
        let silent_set = std::mem::transmute::<usize, SilentSetFn>(silent_set);
        collapse_all(ctx);
        silent_set(ctx, keep, 1);
    }
}

pub(super) unsafe extern "C" fn detour_toggle(ctx: usize, folder_id: u64, was_expanded: u8) -> u8 {
    let tramp = ORIG_TOGGLE.load(Ordering::Acquire);
    let orig = unsafe { std::mem::transmute::<usize, ToggleFn>(tramp) };
    let now_expanded = unsafe { orig(ctx, folder_id, was_expanded) };
    if WANTED.load(Ordering::Acquire)
        && CLOSE_OTHERS.load(Ordering::Acquire)
        && opened_by_toggle(was_expanded, now_expanded)
    {
        unsafe { close_other_folders(ctx, folder_id) };
    }
    now_expanded
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) unsafe fn sync_better_folders_hook(
    base_live: usize,
    ph: &PluginHookSigs,
    outcome: &mut SyncOutcome,
) {
    let Some(sigs) = ph.better_folders else {
        return;
    };
    if !WANTED.load(Ordering::Acquire) || ORIG_TOGGLE.load(Ordering::Acquire) != 0 {
        return;
    }
    SILENT_SET.store(
        base_live.wrapping_add(sigs.silent_set_rva as usize),
        Ordering::Release,
    );
    COLLAPSE_ALL.store(
        base_live.wrapping_add(sigs.collapse_all_rva as usize),
        Ordering::Release,
    );
    let attached = unsafe {
        super::install_plugin_hooks::attach_once(
            base_live,
            Some(sigs.toggle_rva),
            detour_toggle as *const () as usize,
            &ORIG_TOGGLE,
            false,
            outcome,
        )
    };
    if attached {
        log::info!(
            "plugin_bus: attached better folders hook (toggle={:#x}, silent_set={:#x}, collapse_all={:#x})",
            sigs.toggle_rva,
            sigs.silent_set_rva,
            sigs.collapse_all_rva
        );
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "tests_better_folders.rs"]
mod tests;
