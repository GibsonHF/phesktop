//! Lazy native detours for composer, picker, super-reaction, quick-reaction, and hover-bar hooks.
//!
//! Each detour attaches strictly on demand when its owning plugin is active, publishes its
//! trampoline with `Ordering::Release` before patching the prologue, and reads plugin settings
//! exclusively from lock-free atomics (zero disk I/O or mutex locks on hot paths).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use phencord_sigscan::ComposerHookSigs;

use crate::plugins::api::HookCaps;
use crate::plugins::chat_input::{
    effective_burst_playing_count, handle_gif_picker_url, handle_sticker_picker_id,
    is_gif_paste_active, is_no_masked_url_paste_active, is_sticker_paste_active,
    quick_reaction_count_override, super_reaction_config,
};
use crate::plugins::ui_rendering_b::show_all_buttons_config;

use super::install_plugin_hooks::attach_once;
use super::retry::SyncOutcome;

/// `Poll::Ready(Ok(()))` discriminant written into `sret` for `chat_send_gif_link` (`u32`) and
/// `chat_send_sticker_now` (`u64` zero-extended `0x0000_0000_FFFF_FFFF`).
const POLL_READY_OK: u64 = u32::MAX as u64;
const MAX_GIF_URL_LEN: usize = 4096;
const STICKER_ID_OFF: usize = 0x28;
const CHAT_PANE_PICKER_CLOSED: u32 = 2;
const CHAT_PANE_INTENTION_REACTION: u64 = 1;
const TAKE_ITER_COUNT_OFF: usize = 0x20;
const HOVER_BAR_SHOW_QUICK_REACTIONS_OFF: usize = 0x19;

static ORIG_GIF_PICKER_SEND: AtomicUsize = AtomicUsize::new(0);
static GIF_PICKER_STATE_OFF: AtomicUsize = AtomicUsize::new(0);
static GIF_URL_OFF: AtomicUsize = AtomicUsize::new(0);
static ORIG_STICKER_PICKER_SEND: AtomicUsize = AtomicUsize::new(0);
static STICKER_PICKER_STATE_OFF: AtomicUsize = AtomicUsize::new(0);
static ORIG_MASKED_URL_PASTE: AtomicUsize = AtomicUsize::new(0);
static ORIG_BURST_PLAYING_COUNT: AtomicUsize = AtomicUsize::new(0);
static ORIG_OPEN_EMOJI_PICKER: AtomicUsize = AtomicUsize::new(0);
static TOGGLE_BURST_FN: AtomicUsize = AtomicUsize::new(0);
static CHAT_PANE_PICKER_OFF: AtomicUsize = AtomicUsize::new(0);
static CHAT_PANE_INTENTION_OFF: AtomicUsize = AtomicUsize::new(0);
static CHAT_PANE_BURST_OFF: AtomicUsize = AtomicUsize::new(0);
static TOGGLE_BURST_TAKES_PICKER: AtomicBool = AtomicBool::new(false);
static ORIG_QUICK_REACTIONS_TAKE: AtomicUsize = AtomicUsize::new(0);
static ORIG_HOVER_BAR_SHIFT: AtomicUsize = AtomicUsize::new(0);

type PickerPollFn = unsafe extern "C" fn(*mut u64, *const u8, *mut c_void) -> *mut u64;
type MaskedPasteFn =
    unsafe extern "C" fn(*mut i64, *const u8, usize, *const u8, usize) -> *mut i64;
type BurstPlayingCountFn = unsafe extern "C" fn(usize, usize, usize) -> usize;
type OpenEmojiPickerFn =
    unsafe extern "C" fn(*mut u8, usize, usize, f32, f32, usize, usize, *mut c_void, *mut c_void);
type ToggleBurstFn = unsafe extern "C" fn(*mut u8, *mut c_void, *mut c_void);
type QuickReactionsTakeFn = unsafe extern "C" fn(*mut u8, *mut u8) -> *mut u8;
type HoverBarShiftFn = unsafe extern "C" fn(*mut u8, *const u8, u8, u8, u8) -> *mut u8;

/// Lazily attaches only the composer/client-gate detours whose owning plugins are active.
///
/// # Safety
/// `base_live` must be the live process base VA and every RVA in `sigs` must have been verified
/// against that image via `init_plugin_hooks`.
pub(super) unsafe fn sync_composer_hooks(
    base_live: usize,
    sigs: &ComposerHookSigs,
    effective_needed: HookCaps,
    outcome: &mut SyncOutcome,
) -> HookCaps {
    let mut attached = HookCaps::NONE;

    if effective_needed.contains(HookCaps::PICKER_SEND) {
        if is_gif_paste_active() {
            if let (Some(site), Some(gif_url_off)) = (sigs.gif_picker_send, sigs.gif_url_off) {
                GIF_PICKER_STATE_OFF.store(site.state_offset as usize, Ordering::Release);
                GIF_URL_OFF.store(gif_url_off, Ordering::Release);
                // SAFETY: `site.rva` is the verified `chat_send_gif_link` `sret` `Future::poll`.
                if unsafe {
                    attach_once(
                        base_live,
                        Some(site.rva),
                        detour_gif_picker_send as *const () as usize,
                        &ORIG_GIF_PICKER_SEND,
                        true,
                        outcome,
                    )
                } {
                    attached = attached.union(HookCaps::PICKER_SEND);
                }
            }
        }
        if is_sticker_paste_active() {
            if let Some(site) = sigs.sticker_picker_send {
                STICKER_PICKER_STATE_OFF.store(site.state_offset as usize, Ordering::Release);
                // SAFETY: `site.rva` is the verified `chat_send_sticker_now` `sret` `Future::poll`.
                if unsafe {
                    attach_once(
                        base_live,
                        Some(site.rva),
                        detour_sticker_picker_send as *const () as usize,
                        &ORIG_STICKER_PICKER_SEND,
                        true,
                        outcome,
                    )
                } {
                    attached = attached.union(HookCaps::PICKER_SEND);
                }
            }
        }
    }

    if effective_needed.contains(HookCaps::CLIENT_GATES) {
        if is_no_masked_url_paste_active() {
            // SAFETY: `masked_url_paste_rva` is the verified `sret` paste formatter.
            if unsafe {
                attach_once(
                    base_live,
                    sigs.masked_url_paste_rva,
                    detour_masked_url_paste as *const () as usize,
                    &ORIG_MASKED_URL_PASTE,
                    true,
                    outcome,
                )
            } {
                attached = attached.union(HookCaps::CLIENT_GATES);
            }
        }
        if super_reaction_config().enabled {
            // SAFETY: `burst_playing_count_rva` is the verified 3-arg concurrent burst counter.
            if unsafe {
                attach_once(
                    base_live,
                    sigs.burst_playing_count_rva,
                    detour_burst_playing_count as *const () as usize,
                    &ORIG_BURST_PLAYING_COUNT,
                    false,
                    outcome,
                )
            } {
                attached = attached.union(HookCaps::CLIENT_GATES);
            }
            if let (
                Some(open_rva),
                Some(toggle_rva),
                Some(picker_off),
                Some(intention_off),
                Some(burst_off),
            ) = (
                sigs.open_emoji_picker_rva,
                sigs.toggle_burst_rva,
                sigs.chat_pane_picker_off,
                sigs.chat_pane_intention_off,
                sigs.chat_pane_burst_off,
            ) {
                CHAT_PANE_PICKER_OFF.store(picker_off, Ordering::Release);
                CHAT_PANE_INTENTION_OFF.store(intention_off, Ordering::Release);
                CHAT_PANE_BURST_OFF.store(burst_off, Ordering::Release);
                TOGGLE_BURST_TAKES_PICKER.store(sigs.toggle_burst_takes_picker, Ordering::Release);
                TOGGLE_BURST_FN
                    .store(base_live.wrapping_add(toggle_rva as usize), Ordering::Release);
                // SAFETY: `open_rva` is the verified `ChatPaneView::open_emoji_picker` entry.
                if unsafe {
                    attach_once(
                        base_live,
                        Some(open_rva),
                        detour_open_emoji_picker as *const () as usize,
                        &ORIG_OPEN_EMOJI_PICKER,
                        false,
                        outcome,
                    )
                } {
                    attached = attached.union(HookCaps::CLIENT_GATES);
                }
            }
        }
        if quick_reaction_count_override().is_some() {
            // SAFETY: `quick_reactions_take_rva` is the verified `sret` `Take::collect` entry.
            if unsafe {
                attach_once(
                    base_live,
                    sigs.quick_reactions_take_rva,
                    detour_quick_reactions_take as *const () as usize,
                    &ORIG_QUICK_REACTIONS_TAKE,
                    true,
                    outcome,
                )
            } {
                attached = attached.union(HookCaps::CLIENT_GATES);
            }
        }
        if show_all_buttons_config().enabled {
            // SAFETY: `hover_bar_shift_rva` is the verified `sret` hover-bar visibility resolver.
            if unsafe {
                attach_once(
                    base_live,
                    sigs.hover_bar_shift_rva,
                    detour_hover_bar_shift as *const () as usize,
                    &ORIG_HOVER_BAR_SHIFT,
                    true,
                    outcome,
                )
            } {
                attached = attached.union(HookCaps::CLIENT_GATES);
            }
        }
    }

    attached
}

/// Pure predicate deciding whether `open_emoji_picker` opened a fresh reaction picker with burst
/// off (`tag != 2 && intention == 1 && burst == 0`).
pub(crate) fn should_toggle_super_reaction_default(
    picker_tag: u32,
    intention: u64,
    burst: u8,
) -> bool {
    picker_tag != CHAT_PANE_PICKER_CLOSED
        && intention == CHAT_PANE_INTENTION_REACTION
        && burst == 0
}

/// Reads a Rust `String` (`{ cap, ptr, len }`) embedded in a live future buffer.
///
/// # Safety
/// `fut` must point to a live `chat_send_gif_link` future at state `0`, where `fut + url_off`
/// holds an initialized `String`.
unsafe fn read_future_gif_url(fut: *const u8, url_off: usize) -> Option<String> {
    if url_off == 0 {
        return None;
    }
    // SAFETY: Caller guarantees `fut + url_off..+url_off+24` is a live `String` (`cap`, `ptr`, `len`).
    let (cap, ptr, len) = unsafe {
        let base = fut.add(url_off);
        let cap = base.cast::<usize>().read_unaligned();
        let ptr = base.add(8).cast::<*const u8>().read_unaligned();
        let len = base.add(16).cast::<usize>().read_unaligned();
        (cap, ptr, len)
    };
    if ptr.is_null() || len == 0 || len > MAX_GIF_URL_LEN || len > cap {
        return None;
    }
    // SAFETY: `ptr` and `len` come from a live `String` with `0 < len <= cap`.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

unsafe extern "C" fn detour_gif_picker_send(
    out: *mut u64,
    fut: *const u8,
    cx: *mut c_void,
) -> *mut u64 {
    let tramp = ORIG_GIF_PICKER_SEND.load(Ordering::Acquire);
    if is_gif_paste_active() && !fut.is_null() && !out.is_null() {
        let state_off = GIF_PICKER_STATE_OFF.load(Ordering::Acquire);
        let url_off = GIF_URL_OFF.load(Ordering::Acquire);
        // SAFETY: `state_off` was decoded from this `Future::poll`'s own state-byte load.
        let state = unsafe { fut.add(state_off).read() };
        if state == 0 && url_off != 0 {
            // SAFETY: State `0` guarantees the captured GIF URL `String` at `+url_off` is intact.
            if let Some(url) = unsafe { read_future_gif_url(fut, url_off) } {
                let queued = crate::actions::with_plugin_scope("gifPaste", || {
                    handle_gif_picker_url(&url)
                });
                if queued {
                    // SAFETY: `out` is the caller's `Poll<Result<..>>` slot; leaving state `0`
                    // lets Discord's drop glue free all captured fields cleanly.
                    unsafe { out.write(POLL_READY_OK) };
                    return out;
                }
            }
        }
    }
    if tramp == 0 {
        return out;
    }
    // SAFETY: `tramp` is the published trampoline for `chat_send_gif_link::poll`.
    let orig: PickerPollFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding Discord's original arguments unchanged.
    unsafe { orig(out, fut, cx) }
}

unsafe extern "C" fn detour_sticker_picker_send(
    out: *mut u64,
    fut: *const u8,
    cx: *mut c_void,
) -> *mut u64 {
    let tramp = ORIG_STICKER_PICKER_SEND.load(Ordering::Acquire);
    if is_sticker_paste_active() && !fut.is_null() && !out.is_null() {
        let state_off = STICKER_PICKER_STATE_OFF.load(Ordering::Acquire);
        // SAFETY: `state_off` was decoded from this `Future::poll`'s own state-byte load.
        let state = unsafe { fut.add(state_off).read() };
        if state == 0 {
            // SAFETY: State `0` holds the captured `sticker_id: u64` at `fut + 0x28`.
            let sticker_id = unsafe { fut.add(STICKER_ID_OFF).cast::<u64>().read_unaligned() };
            let queued = crate::actions::with_plugin_scope("stickerPaste", || {
                handle_sticker_picker_id(sticker_id)
            });
            if queued {
                // SAFETY: `out` holds `Poll<Result<..>>`; leaving state `0` drops `Arc<Client>`.
                unsafe { out.write(POLL_READY_OK) };
                return out;
            }
        }
    }
    if tramp == 0 {
        return out;
    }
    // SAFETY: `tramp` is the published trampoline for `chat_send_sticker_now::poll`.
    let orig: PickerPollFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding Discord's original arguments unchanged.
    unsafe { orig(out, fut, cx) }
}

unsafe extern "C" fn detour_masked_url_paste(
    out: *mut i64,
    sel_ptr: *const u8,
    sel_len: usize,
    paste_ptr: *const u8,
    paste_len: usize,
) -> *mut i64 {
    if is_no_masked_url_paste_active() && !out.is_null() {
        // SAFETY: `out` is the `sret` `Option<String>` slot; `-1` is Discord's `None` niche.
        unsafe { out.write(-1) };
        return out;
    }
    let tramp = ORIG_MASKED_URL_PASTE.load(Ordering::Acquire);
    if tramp == 0 {
        return out;
    }
    // SAFETY: `tramp` is the published trampoline for the masked URL paste helper.
    let orig: MaskedPasteFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding Discord's original arguments unchanged.
    unsafe { orig(out, sel_ptr, sel_len, paste_ptr, paste_len) }
}

unsafe extern "C" fn detour_burst_playing_count(a0: usize, a1: usize, a2: usize) -> usize {
    let tramp = ORIG_BURST_PLAYING_COUNT.load(Ordering::Acquire);
    if tramp == 0 {
        return 0;
    }
    // SAFETY: `tramp` is the published trampoline for `count_playing_bursts`.
    let orig: BurstPlayingCountFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding Discord's original arguments unchanged.
    let actual = unsafe { orig(a0, a1, a2) };
    effective_burst_playing_count(actual, super_reaction_config())
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn detour_open_emoji_picker(
    chat_pane: *mut u8,
    a2: usize,
    a3: usize,
    x: f32,
    y: f32,
    a6: usize,
    a7: usize,
    window: *mut c_void,
    cx: *mut c_void,
) {
    let tramp = ORIG_OPEN_EMOJI_PICKER.load(Ordering::Acquire);
    if tramp == 0 {
        return;
    }
    // SAFETY: `tramp` is the published trampoline for `ChatPaneView::open_emoji_picker`.
    let orig: OpenEmojiPickerFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding Discord's original arguments unchanged.
    unsafe { orig(chat_pane, a2, a3, x, y, a6, a7, window, cx) };

    let cfg = super_reaction_config();
    if !cfg.enabled
        || !cfg.super_react_by_default
        || chat_pane.is_null()
        || window.is_null()
        || cx.is_null()
    {
        return;
    }
    let toggle_addr = TOGGLE_BURST_FN.load(Ordering::Acquire);
    let picker_off = CHAT_PANE_PICKER_OFF.load(Ordering::Acquire);
    let intention_off = CHAT_PANE_INTENTION_OFF.load(Ordering::Acquire);
    let burst_off = CHAT_PANE_BURST_OFF.load(Ordering::Acquire);
    if toggle_addr == 0 || picker_off == 0 || intention_off == 0 || burst_off == 0 {
        return;
    }
    // SAFETY: `chat_pane` is a live `&mut ChatPaneView` whose scanned picker tag (`+picker_off`),
    // intention (`+intention_off`), and burst bool (`+burst_off`) were just initialized by `orig`.
    let (tag, intention, burst) = unsafe {
        (
            chat_pane.add(picker_off).cast::<u32>().read_unaligned(),
            chat_pane.add(intention_off).cast::<u64>().read_unaligned(),
            chat_pane.add(burst_off).read(),
        )
    };
    if should_toggle_super_reaction_default(tag, intention, burst) {
        // SAFETY: `toggle_addr` is Discord's verified `toggle_burst` or `EmojiPicker` sync helper.
        let toggle: ToggleBurstFn = unsafe { std::mem::transmute(toggle_addr) };
        if TOGGLE_BURST_TAKES_PICKER.load(Ordering::Acquire) {
            // SAFETY: `cx` is a live `&mut Context<ChatPaneView>` whose first word is `&mut App`.
            let app = unsafe { cx.cast::<*mut c_void>().read_unaligned() };
            if !app.is_null() {
                // SAFETY: Exclusive UI-thread access to `chat_pane`; sets `EmojiPicker.burst = true`
                // and syncs picker state via `toggle(&mut chat_pane.picker, window, app)`.
                unsafe {
                    chat_pane.add(burst_off).write(1);
                    toggle(chat_pane.add(picker_off), window, app);
                }
            }
        } else {
            // SAFETY: Called on the UI thread with the exact live `(chat_pane, window, cx)`.
            unsafe { toggle(chat_pane, window, cx) };
        }
    }
}

unsafe extern "C" fn detour_quick_reactions_take(out: *mut u8, take_iter: *mut u8) -> *mut u8 {
    if let Some(count) = quick_reaction_count_override() {
        if !take_iter.is_null() {
            // SAFETY: `take_iter + 0x20` is `Take.n: usize` verified on Win64 and macOS arm64.
            unsafe { take_iter.add(TAKE_ITER_COUNT_OFF).cast::<usize>().write(count) };
        }
    }
    let tramp = ORIG_QUICK_REACTIONS_TAKE.load(Ordering::Acquire);
    if tramp == 0 {
        return out;
    }
    // SAFETY: `tramp` is the published trampoline for `Take::collect`.
    let orig: QuickReactionsTakeFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding Discord's original arguments unchanged.
    unsafe { orig(out, take_iter) }
}

unsafe extern "C" fn detour_hover_bar_shift(
    out: *mut u8,
    caps: *const u8,
    shift_held: u8,
    dev_mode: u8,
    flag: u8,
) -> *mut u8 {
    let cfg = show_all_buttons_config();
    let effective_shift = if cfg.enabled { 1 } else { shift_held };
    let tramp = ORIG_HOVER_BAR_SHIFT.load(Ordering::Acquire);
    if tramp == 0 {
        return out;
    }
    // SAFETY: `tramp` is the published trampoline for the hover-bar Shift visibility resolver.
    let orig: HoverBarShiftFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding Discord's original arguments with `shift_held` overridden when enabled.
    let res = unsafe { orig(out, caps, effective_shift, dev_mode, flag) };
    if cfg.enabled && !cfg.no_reactions && !out.is_null() {
        // SAFETY: `out` is the `0x20`-byte visibility struct; `+0x19` is `show_quick_reactions`.
        unsafe { out.add(HOVER_BAR_SHOW_QUICK_REACTIONS_OFF).write(1) };
    }
    res
}

#[cfg(test)]
pub(super) fn reset_for_tests() {
    ORIG_GIF_PICKER_SEND.store(0, Ordering::Release);
    GIF_PICKER_STATE_OFF.store(0, Ordering::Release);
    GIF_URL_OFF.store(0, Ordering::Release);
    ORIG_STICKER_PICKER_SEND.store(0, Ordering::Release);
    STICKER_PICKER_STATE_OFF.store(0, Ordering::Release);
    ORIG_MASKED_URL_PASTE.store(0, Ordering::Release);
    ORIG_BURST_PLAYING_COUNT.store(0, Ordering::Release);
    ORIG_OPEN_EMOJI_PICKER.store(0, Ordering::Release);
    TOGGLE_BURST_FN.store(0, Ordering::Release);
    CHAT_PANE_PICKER_OFF.store(0, Ordering::Release);
    CHAT_PANE_INTENTION_OFF.store(0, Ordering::Release);
    CHAT_PANE_BURST_OFF.store(0, Ordering::Release);
    TOGGLE_BURST_TAKES_PICKER.store(false, Ordering::Release);
    ORIG_QUICK_REACTIONS_TAKE.store(0, Ordering::Release);
    ORIG_HOVER_BAR_SHIFT.store(0, Ordering::Release);
}

#[cfg(test)]
#[path = "tests_composer_detours.rs"]
pub(crate) mod tests;
