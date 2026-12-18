//! Live Discord `App` pointer, one-shot runtime sanity gate, GPUI `App` update wrapper,
//! Discord heap allocator helpers, and signed-in account / active-window lookups.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{PoisonError, RwLock};
use std::thread::ThreadId;

use phencord_sigscan::ActionSigs;

use crate::gpui::SharedString;

use super::abi::{self, OutBuf};
use super::addrs::{self, APP_SANITY};

pub(super) use super::addrs::{
    addrs_if_ready, platform_actions_enabled, warn_once, PaneLayout, ResolvedActions,
    WARN_AMBIGUOUS_ACCOUNT, WARN_CLIPBOARD, WARN_COMPOSER_INSERT, WARN_COMPOSER_MENTION,
    WARN_COMPOSER_REPLACE, WARN_COMPOSER_TEXT, WARN_CONFIRM, WARN_FETCH_ATTACHMENT,
    WARN_MARK_CHANNEL_READ, WARN_MARK_GUILDS_READ, WARN_NAVIGATE, WARN_NOTIFY_VIEW,
    WARN_NO_APP_PTR, WARN_NO_VISIBLE_PANE, WARN_OFF_UI_THREAD, WARN_OPEN_URL, WARN_REST,
    WARN_SAVE_TO_DOWNLOADS, WARN_SET_STATUS, WARN_STORE_READ, WARN_TOAST, WARN_UNSUPPORTED, WARN_VISIBLE_CHANNEL,
};
#[cfg(test)]
pub(super) use super::addrs::{app_sanity_state_for_tests, set_addrs_for_tests};

/// Offset from `&App` back to `&AppCell` (`App - 0x70`).
const APP_CELL_BACK_OFF: usize = 0x70;
/// Offset from `&App` back to `RcBox<AppCell>` (`App - 0x80`; `App::this` weak self points here).
pub(super) const APP_RC_BOX_BACK_OFF: usize = 0x80;
/// Offset from `&App` back to the `RefCell` borrow flag (`App - 8`, `i64`: `0` free, `-1` mut).
const BORROW_FLAG_BACK_OFF: usize = 8;
/// `ArcInner` / `RcBox` header size: `strong: usize` + `weak: usize`.
const RC_HEADER_BYTES: usize = 16;

static APP_PTR: AtomicUsize = AtomicUsize::new(0);
static UI_THREAD_SET: AtomicBool = AtomicBool::new(false);
const BAIL_LOG_LIMIT: u8 = 3;
const BAIL_SLOTS: usize = 6;
static BAIL_LOGS: [AtomicU8; BAIL_SLOTS] = [const { AtomicU8::new(0) }; BAIL_SLOTS];

pub(super) const BAIL_NO_UPDATE_WRAPPER: usize = 0;
pub(super) const BAIL_NO_APP: usize = 1;
pub(super) const BAIL_BORROWED: usize = 2;
pub(super) const BAIL_MISSING_FN: usize = 3;
pub(super) const BAIL_SANITY: usize = 4;
pub(super) const BAIL_OWNER_INACTIVE: usize = 5;

pub(super) fn note_bail(slot: usize, msg: &str) {
    if BAIL_LOGS[slot].fetch_add(1, Ordering::Relaxed) < BAIL_LOG_LIMIT {
        log::info!("actions: {msg}");
    }
}

static DRAIN_LOGS: AtomicU8 = AtomicU8::new(0);

pub(super) fn note_drain(pending: usize) {
    if DRAIN_LOGS.fetch_add(1, Ordering::Relaxed) < BAIL_LOG_LIMIT {
        log::info!(
            "actions: draining {pending} queued job(s) on {:?}",
            std::thread::current().id()
        );
    }
}

static UI_THREAD_ID: RwLock<Option<ThreadId>> = RwLock::new(None);

/// Registers validated live addresses from sigscan during loader bootstrap.
///
/// # Safety
/// Every RVA in `sigs` must come from a `ScanReport` of the current process image at `base_live`.
pub(super) unsafe fn init(base_live: usize, sigs: &ActionSigs) {
    addrs::store_from_sigs(base_live, sigs);
}

const USER_SPACE_END: usize = 0x0000_8000_0000_0000;

fn plausible_app_ptr(raw: usize) -> bool {
    (0x10000..USER_SPACE_END).contains(&raw) && raw.is_multiple_of(8)
}

/// Records the live `&App` pointer and UI thread id on every frame from the theme accessor
/// detours, logging the first recorded pointer together with the hook that supplied it.
pub(crate) fn record_app_ptr(app: *const c_void, source: &str) {
    let raw = app as usize;
    if !plausible_app_ptr(raw) {
        return;
    }
    if !UI_THREAD_SET.load(Ordering::Relaxed) {
        *UI_THREAD_ID.write().unwrap_or_else(PoisonError::into_inner) =
            Some(std::thread::current().id());
        UI_THREAD_SET.store(true, Ordering::Release);
        crate::native_input::remember_ui_thread();
    }
    let previous = APP_PTR.load(Ordering::Relaxed);
    if previous != raw {
        APP_PTR.store(raw, Ordering::Release);
    }
    if previous == 0 {
        log::info!(
            "actions: recorded App pointer {raw:#x} from {source} on {:?}",
            std::thread::current().id()
        );
    }
    super::jobs::on_frame_tick();
}

/// Records the `&App` pointer from a settings hook only while no theme accessor has supplied one.
pub(crate) fn record_app_ptr_if_unknown(app: *const c_void, source: &str) {
    if APP_PTR.load(Ordering::Acquire) == 0 {
        record_app_ptr(app, source);
    }
}

pub(super) fn app_ptr() -> Option<usize> {
    let raw = APP_PTR.load(Ordering::Acquire);
    (raw >= 0x10000).then_some(raw)
}

pub(super) fn is_on_ui_thread() -> bool {
    if !UI_THREAD_SET.load(Ordering::Acquire) {
        return false;
    }
    UI_THREAD_ID
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some_and(|tid| tid == std::thread::current().id())
}

/// Reads Discord's `AppCell` `RefCell` borrow flag at `[App - 8]`. `0` = free, `-1` = mutably borrowed.
pub(super) fn borrow_flag(app: usize) -> i64 {
    #[cfg(test)]
    if let Some(flag) = super::tests::fake_borrow_flag() {
        return flag;
    }
    if app < 0x10000 {
        return -1;
    }
    // SAFETY: `App` lives inside `RcBox<AppCell>` for the lifetime of the process; the `RefCell`
    // borrow flag is the `i64` immediately preceding `App` (`App - 8`).
    unsafe { *((app - BORROW_FLAG_BACK_OFF) as *const i64) }
}

/// One-shot runtime sanity check of the live `&App` pointer:
/// verifies that `App::this` at `[App + app_weak_self_off]` points back to `RcBox<AppCell>`
/// (`App - 0x80`) and that `pending_updates` is plausible before the first Discord call.
///
/// # Safety
/// Must be called on Discord's UI thread while `[App - 8] == 0` with scanner-verified offsets.
unsafe fn verify_app_ptr_once(app: usize, addrs: &ResolvedActions) -> bool {
    match APP_SANITY.load(Ordering::Acquire) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    let (Some(weak_off), Some(pending_off)) = (addrs.app_weak_self_off, addrs.pending_updates_off)
    else {
        APP_SANITY.store(2, Ordering::Release);
        return false;
    };
    // SAFETY: Caller verified UI thread and `[App - 8] == 0`; `weak_off` and `pending_off` were
    // derived from Discord's `App` methods by sigscan.
    let (weak_self, pending) = unsafe {
        let ws = *((app + weak_off) as *const usize);
        let p = *((app + pending_off) as *const u64);
        (ws, p)
    };
    let expected_rc_box = app.wrapping_sub(APP_RC_BOX_BACK_OFF);
    if weak_self != expected_rc_box || pending >= 1024 {
        APP_SANITY.store(2, Ordering::Release);
        log::error!(
            "actions: App pointer sanity gate failed (app={app:#x}, weak_self={weak_self:#x}, expected_rc_box={expected_rc_box:#x}, pending={pending}); actions disabled"
        );
        return false;
    }
    APP_SANITY.store(1, Ordering::Release);
    log::info!(
        "actions: App pointer sanity gate passed (app={app:#x}, weak_self_off={weak_off:#x})"
    );
    true
}

/// Runs `f(app, addrs)` inside Discord's real GPUI `App` update wrapper:
/// verifies UI thread, checks `[App - 8] == 0`, runs one-shot `App` weak-self sanity check, calls
/// `AppCell::borrow_mut`, increments `pending_updates`, invokes `f`, calls `finish_update`, and
/// drops the borrow guard even if `f` panics.
pub(super) fn with_app_update<R>(f: impl FnOnce(usize, &ResolvedActions) -> R) -> Option<R> {
    let addrs = addrs_if_ready()?;
    if !addrs.has_update_wrapper() {
        note_bail(
            BAIL_NO_UPDATE_WRAPPER,
            "App update skipped (update wrapper addresses or offsets unresolved)",
        );
        return None;
    }
    if !is_on_ui_thread() {
        warn_once(
            WARN_OFF_UI_THREAD,
            "actions: refused App update off Discord UI thread",
        );
        return None;
    }
    let Some(app) = app_ptr() else {
        note_bail(BAIL_NO_APP, "App update skipped (App pointer not recorded)");
        return None;
    };
    let flag = borrow_flag(app);
    if flag != 0 {
        note_bail(
            BAIL_BORROWED,
            &format!("App update skipped (borrow flag at App-8 is {flag}, app={app:#x})"),
        );
        return None;
    }
    #[cfg(test)]
    if super::tests::intercept_update_wrapper() {
        return Some(f(app, &addrs));
    }
    let (Some(borrow_fn), Some(finish_fn), Some(drop_fn), Some(pending_off), Some(loc)) = (
        addrs.app_borrow_mut,
        addrs.app_finish_update,
        addrs.app_guard_drop,
        addrs.pending_updates_off,
        addrs.location,
    ) else {
        note_bail(BAIL_MISSING_FN, "App update skipped (wrapper function missing)");
        return None;
    };

    // SAFETY: Verified on Discord's UI thread with `[App - 8] == 0`, scanner-validated wrapper
    // addresses and offsets, and one-shot `App::this == App - 0x80` sanity check.
    unsafe {
        if !verify_app_ptr_once(app, &addrs) {
            note_bail(BAIL_SANITY, "App update skipped (sanity gate failed)");
            return None;
        }
        let (borrowed_app, flag_ptr) = abi::call_ret2_2(borrow_fn, app - APP_CELL_BACK_OFF, loc);
        let pending_ptr = (borrowed_app + pending_off) as *mut u64;
        *pending_ptr = (*pending_ptr).wrapping_add(1);

        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(borrowed_app, &addrs)));

        let finish: unsafe extern "C" fn(usize) = std::mem::transmute(finish_fn);
        finish(borrowed_app);

        let guard = [borrowed_app, flag_ptr];
        let drop_guard: unsafe extern "C" fn(*const [usize; 2]) = std::mem::transmute(drop_fn);
        drop_guard(&guard);

        match res {
            Ok(v) => Some(v),
            Err(_) => {
                log::error!("actions: panic inside App update wrapper (guard released)");
                None
            }
        }
    }
}

/// Rust `String` / `Vec<T>` layout inside Discord's heap (`{ cap, ptr, len }`).
#[repr(C)]
pub(super) struct DiscordString {
    pub cap: usize,
    pub ptr: *mut u8,
    pub len: usize,
}

impl DiscordString {
    pub(super) const fn empty() -> Self {
        Self {
            cap: 0,
            ptr: ptr::dangling_mut(),
            len: 0,
        }
    }
}

/// Allocates `size` bytes with `align` from Discord's own `__rust_alloc`.
///
/// # Safety
/// `addrs.alloc` must point to Discord's `__rust_alloc(size, align) -> *mut u8` and `align` must
/// be a non-zero power of two.
pub(super) unsafe fn discord_alloc(
    addrs: &ResolvedActions,
    size: usize,
    align: usize,
) -> Option<*mut u8> {
    let f = addrs.alloc?;
    if size == 0 {
        return Some(align as *mut u8);
    }
    // SAFETY: `f` is Discord's `__rust_alloc(size, align)` verified by sigscan.
    let p = unsafe {
        let alloc: unsafe extern "C" fn(usize, usize) -> *mut u8 = std::mem::transmute(f);
        alloc(size, align)
    };
    (!p.is_null()).then_some(p)
}

/// Frees a buffer previously allocated by Discord's `__rust_alloc` with the matching layout.
///
/// # Safety
/// `p` must have been allocated by Discord's allocator with exact `(size, align)` and must not be
/// used after this call.
pub(super) unsafe fn discord_dealloc(
    addrs: &ResolvedActions,
    p: *mut u8,
    size: usize,
    align: usize,
) {
    if p.is_null() || size == 0 {
        return;
    }
    if let Some(f) = addrs.dealloc {
        // SAFETY: `f` is Discord's `__rust_dealloc(ptr, size, align)`; caller guarantees matching layout.
        unsafe {
            let dealloc: unsafe extern "C" fn(*mut u8, usize, usize) = std::mem::transmute(f);
            dealloc(p, size, align);
        }
    }
}

/// Allocates a `String` owned by Discord's allocator (`{ cap, ptr, len }`).
///
/// # Safety
/// `addrs.alloc` must point to Discord's `__rust_alloc`; ownership of the returned buffer must be
/// transferred to Discord or freed via [`discord_dealloc`].
pub(super) unsafe fn discord_string_from_str(
    addrs: &ResolvedActions,
    s: &str,
) -> Option<DiscordString> {
    if s.is_empty() {
        return Some(DiscordString::empty());
    }
    // SAFETY: allocates `s.len()` bytes with align 1 from Discord's allocator.
    let ptr = unsafe { discord_alloc(addrs, s.len(), 1)? };
    // SAFETY: `ptr` is non-null with `s.len()` writable bytes.
    unsafe { ptr::copy_nonoverlapping(s.as_ptr(), ptr, s.len()) };
    Some(DiscordString {
        cap: s.len(),
        ptr,
        len: s.len(),
    })
}

/// Builds an owned GPUI `SharedString` that Discord can safely store and drop later (inline up to
/// 23 bytes, otherwise an `Arc<str>` allocated from Discord's allocator with size rounded to 8).
///
/// # Safety
/// `addrs.alloc` must point to Discord's `__rust_alloc`; ownership of any heap-backed `Arc<str>`
/// must be transferred to Discord.
pub(super) unsafe fn discord_shared_string(
    addrs: &ResolvedActions,
    s: &str,
) -> Option<SharedString> {
    if let Some(inline) = SharedString::from_inline(s) {
        return Some(inline);
    }
    let total = (RC_HEADER_BYTES + s.len()).next_multiple_of(8);
    // SAFETY: allocates `ArcInner<str>` with align 8 from Discord's allocator.
    let p = unsafe { discord_alloc(addrs, total, 8)? };
    // SAFETY: `p` has `total` writable bytes aligned to 8 (`strong`, `weak`, then UTF-8 bytes).
    unsafe {
        p.cast::<usize>().write(1);
        p.add(8).cast::<usize>().write(1);
        ptr::copy_nonoverlapping(s.as_ptr(), p.add(RC_HEADER_BYTES), s.len());
    }
    Some(SharedString::from_arc_parts(p, s.len()))
}

/// Allocates `RcBox<u64> { strong: 1, weak: 1, value }` from Discord's allocator (24 bytes, align 8).
///
/// # Safety
/// `addrs.alloc` must point to Discord's `__rust_alloc`; ownership must be transferred to Discord
/// with a matching `Rc<dyn Fn(...)>` vtable (`size = 8, align = 8`).
pub(super) unsafe fn discord_rc_box_u64(addrs: &ResolvedActions, value: u64) -> Option<*mut u8> {
    // SAFETY: allocates 24 bytes aligned to 8 from Discord's allocator.
    let p = unsafe { discord_alloc(addrs, 24, 8)? };
    // SAFETY: `p` has 24 writable bytes aligned to 8.
    unsafe {
        p.cast::<usize>().write(1);
        p.add(8).cast::<usize>().write(1);
        p.add(16).cast::<u64>().write(value);
    }
    Some(p)
}

/// Resolves `&Shared` of the first signed-in account, or `None` if signed out.
///
/// # Safety
/// Must be called on Discord's UI thread inside an `App` update wrapper with scanner-verified
/// `try_global_accounts` and `first_account` pointers.
pub(super) unsafe fn first_account_shared(app: usize, addrs: &ResolvedActions) -> Option<usize> {
    let try_global = addrs.try_global_accounts?;
    let first_acct = addrs.first_account?;
    // SAFETY: `try_global` and `first_account` were located by sigscan and return 0 when absent.
    unsafe {
        let tg: unsafe extern "C" fn(usize) -> usize = std::mem::transmute(try_global);
        let accounts = tg(app);
        if accounts == 0 {
            return None;
        }
        let fa: unsafe extern "C" fn(usize) -> usize = std::mem::transmute(first_acct);
        let shared = fa(accounts);
        (shared != 0).then_some(shared)
    }
}

/// Queries GPUI's currently focused `WindowId { version, idx }` via `Platform::active_window`
/// (`[App + app_platform_off]` -> `Rc<dyn Platform>` -> vtable slot `platform_active_window_slot`).
///
/// # Safety
/// Must be called on Discord's UI thread inside an `App` update wrapper with scanner-verified
/// `app_platform_off` and `platform_active_window_slot`.
pub(super) unsafe fn active_window_id(app: usize, addrs: &ResolvedActions) -> Option<(u32, u32)> {
    let (plat_off, slot) = addrs.active_window_layout()?;
    // SAFETY: `[App + plat_off]` is `Rc<dyn Platform>` `{ rc_ptr, vtable }`; verified against
    // `App::active_window` (`0x9a43e28` Win, `0x69baaa0` Mac). Slot returns `Copy`
    // `Option<AnyWindowHandle>` via `sret` (`[0..4] = version`, `[4..8] = idx`; `0` = `None`).
    unsafe {
        let rc_ptr = *((app + plat_off) as *const usize);
        let plat_vt = *((app + plat_off + 8) as *const usize);
        if rc_ptr == 0 || plat_vt == 0 {
            return None;
        }
        let align = *((plat_vt + 0x10) as *const usize);
        let obj_off = (align.saturating_sub(1) & !0xF) + 0x10;
        let plat_obj = rc_ptr.wrapping_add(obj_off);
        let active_fn = *((plat_vt + slot) as *const usize);
        if active_fn == 0 {
            return None;
        }
        let mut out = OutBuf::<0x40>::new();
        abi::call_sret_1(active_fn, out.as_mut_ptr(), plat_obj);
        if !out.check_canary("Platform::active_window") {
            return None;
        }
        let ver = u32::from_le_bytes(out.data[0..4].try_into().unwrap());
        let idx = u32::from_le_bytes(out.data[4..8].try_into().unwrap());
        (ver != 0 && idx != 0).then_some((ver, idx))
    }
}

#[cfg(test)]
pub(super) fn set_app_ptr_for_tests(ptr: usize) {
    APP_PTR.store(ptr, Ordering::Release);
    if ptr != 0 {
        *UI_THREAD_ID.write().unwrap_or_else(PoisonError::into_inner) =
            Some(std::thread::current().id());
        UI_THREAD_SET.store(true, Ordering::Release);
        crate::native_input::remember_ui_thread();
    } else {
        *UI_THREAD_ID.write().unwrap_or_else(PoisonError::into_inner) = None;
        UI_THREAD_SET.store(false, Ordering::Release);
    }
}

#[cfg(test)]
pub(super) fn set_ui_thread_for_tests(tid: Option<ThreadId>) {
    *UI_THREAD_ID.write().unwrap_or_else(PoisonError::into_inner) = tid;
    UI_THREAD_SET.store(tid.is_some(), Ordering::Release);
}

#[cfg(test)]
pub(super) fn reset_runtime_for_tests() {
    addrs::reset_addrs_for_tests();
    set_app_ptr_for_tests(0);
}
