//! Active account window, `Workspace` entity, and visible `ChatPane` resolution.
//!
//! Uses non-panicking `try_global::<PlatformState>` (1 arg), GPUI `Platform::active_window` focus
//! matching, canary-guarded `OutBuf` buffers, `WeakEntity<Workspace>` weak-count release, and
//! fails closed when no pane confirms `in_window`.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::abi::{self, OutBuf};
use super::app::{self, PaneLayout, ResolvedActions};

#[derive(Clone, Copy)]
struct LiveEntry {
    entry_addr: usize,
    win_handle_ptr: *const u8,
    window_ptr: usize,
    win_ver: u32,
    win_idx: u32,
}

#[derive(Clone, Copy)]
pub(super) struct LiveWorkspace {
    pub ws_ptr: usize,
    pub window_ptr: usize,
}

#[derive(Clone, Copy)]
pub(super) struct LivePane {
    pub pane_obj: usize,
    pub pane_vt: usize,
    pub window_ptr: usize,
}

pub(super) fn read_usize_le(buf: &[u8], off: usize) -> usize {
    let bytes: [u8; std::mem::size_of::<usize>()] =
        buf[off..off + std::mem::size_of::<usize>()].try_into().unwrap();
    usize::from_le_bytes(bytes)
}

/// Looks up the live `*mut Window` matching `WindowId { version, idx }` in `App::windows`.
///
/// # Safety
/// Must be called on Discord's UI thread inside an `App` update wrapper with a valid `app_ptr`
/// and scanner-derived `windows_slot_layout`.
unsafe fn resolve_window(
    app_ptr: usize,
    a: &ResolvedActions,
    win_ver: u32,
    win_idx: u32,
) -> Option<usize> {
    if win_idx == 0 {
        return None;
    }
    let (ptr_off, len_off, slot_size) = a.windows_slot_layout()?;
    // SAFETY: `App::windows` is a live `SlotMap` (`ptr` at `ptr_off`, `len` at `len_off`, 16-byte
    // slots `{ *mut Window (+0), version: u32 (+8) }`), verified by `windows_slot_layout()`.
    unsafe {
        let ptr = *((app_ptr + ptr_off) as *const usize);
        let len = *((app_ptr + len_off) as *const usize);
        if ptr == 0 || (win_idx as usize) >= len {
            return None;
        }
        let slot = ptr + (win_idx as usize) * slot_size;
        let window_ptr = *(slot as *const usize);
        let slot_ver = *((slot + 8) as *const u32);
        (window_ptr != 0 && slot_ver == win_ver).then_some(window_ptr)
    }
}

/// Selects the active account entry in `PlatformState` using non-panicking `try_global` (1 arg)
/// and GPUI's `Platform::active_window` focus query. Fails closed if multiple
/// live account windows exist and none matches the focused window.
///
/// # Safety
/// Must be called on Discord's UI thread inside an `App` update wrapper with scanner-verified
/// `platform_state`, `platform_state_layout`, and `windows_slot_layout`.
unsafe fn resolve_active_entry(app_ptr: usize, a: &ResolvedActions) -> Option<LiveEntry> {
    let plat_fn = a.platform_state?;
    let (ptr_off, len_off, stride, win_off) = a.platform_state_layout()?;

    // SAFETY: `plat_fn` is non-panicking `App::try_global::<PlatformState>(app) -> usize` (1 arg,
    // verified by 16-byte `TypeId` in sigscan; Win `0x7dfc757`, Mac `0x49b505c`), returning 0 when
    // absent. Offsets `ptr_off`, `len_off`, `stride`, and `win_off` are code-derived by sigscan.
    unsafe {
        let try_reg: unsafe extern "C" fn(usize) -> usize = std::mem::transmute(plat_fn);
        let reg = try_reg(app_ptr);
        if reg == 0 {
            return None;
        }
        let entries_ptr = *((reg + ptr_off) as *const usize);
        let entries_len = *((reg + len_off) as *const usize);
        if entries_ptr == 0 || entries_len == 0 {
            return None;
        }

        let mut live = Vec::with_capacity(entries_len.min(16));
        for i in 0..entries_len.min(16) {
            let entry_addr = entries_ptr + i * stride;
            let win_ver = *((entry_addr + win_off) as *const u32);
            let win_idx = *((entry_addr + win_off + 4) as *const u32);
            if let Some(window_ptr) = resolve_window(app_ptr, a, win_ver, win_idx) {
                live.push(LiveEntry {
                    entry_addr,
                    win_handle_ptr: (entry_addr + win_off) as *const u8,
                    window_ptr,
                    win_ver,
                    win_idx,
                });
            }
        }
        if live.is_empty() {
            return None;
        }
        if let Some((active_ver, active_idx)) = app::active_window_id(app_ptr, a) {
            if let Some(&matched) = live
                .iter()
                .find(|e| e.win_ver == active_ver && e.win_idx == active_idx)
            {
                return Some(matched);
            }
        }
        if live.len() == 1 {
            return Some(live[0]);
        }
        app::warn_once(
            app::WARN_AMBIGUOUS_ACCOUNT,
            "actions: multiple live account windows without a focused match; failing closed",
        );
        None
    }
}

/// Resolves `&AnyWindowHandle` of the active account window for `notice::confirm`.
///
/// # Safety
/// Must be called on Discord's UI thread inside an `App` update wrapper; the returned pointer
/// borrows Discord's `PlatformState` entry only for the duration of the current update.
pub(super) unsafe fn resolve_active_window_handle(
    app_ptr: usize,
    a: &ResolvedActions,
) -> Option<*const u8> {
    // SAFETY: forwarded to `resolve_active_entry` under the same UI-thread & update preconditions.
    unsafe { resolve_active_entry(app_ptr, a).map(|e| e.win_handle_ptr) }
}

/// Resolves the live `*mut Window` pointer of the active account window (never slot 0).
///
/// # Safety
/// Must be called on Discord's UI thread inside an `App` update wrapper with scanner-verified
/// `platform_state`, `platform_state_layout`, and `windows_slot_layout`.
pub(super) unsafe fn resolve_active_window_ptr(
    app_ptr: usize,
    a: &ResolvedActions,
) -> Option<usize> {
    // SAFETY: forwarded to `resolve_active_entry` under the same UI-thread & update preconditions.
    unsafe { resolve_active_entry(app_ptr, a).map(|e| e.window_ptr) }
}

/// Releases the weak reference cloned into a `WeakEntity<Workspace>` out-buffer (`[8..16]`).
///
/// # Safety
/// `weak_ptr` must be the `Weak<RwLock<EntityRefCounts>>` inner pointer returned by
/// `window_workspace` (or `0` / `usize::MAX` for empty/dangling), called while `App` is alive so
/// `strong_count > 0` and `weak_count >= 2` before decrement.
pub(super) unsafe fn release_weak_entity_ref(weak_ptr: usize) {
    if weak_ptr < 0x10000 || weak_ptr == usize::MAX {
        return;
    }
    // SAFETY: `window_workspace` increments `[weak_ptr + 8]` atomically (`lock inc`, Win `0x3bfedb`,
    // Mac `0x3e8afa4`). Because `App` holds the live strong reference to `EntityRefCounts` for the
    // lifetime of the process, `weak_count >= 2` before this `fetch_sub(1, Release)`, so the count
    // never drops to 0 and no deallocation is triggered.
    unsafe {
        (*(weak_ptr.wrapping_add(8) as *const AtomicUsize)).fetch_sub(1, Ordering::Release);
    }
}

/// Decodes the `WeakEntity<Workspace>` sret payload:
/// - `2.0.101081` (`tagged_option == false`): `{ id_lo: u32 (+0), id_hi: u32 (+4), weak_ptr: usize (+8) }`.
/// - `2.0.101686+` (`tagged_option == true`): `Option<WeakEntity>` `{ tag: u64 (+0), id_lo: u32 (+8), id_hi: u32 (+12), weak_ptr: usize (+16) }`.
pub(super) fn decode_weak_workspace(data: &[u8], tagged_option: bool) -> Option<(u32, u32, usize)> {
    if tagged_option {
        if data.len() < 24 {
            return None;
        }
        let tag = u64::from_le_bytes(data[0..8].try_into().ok()?);
        if tag != 1 {
            return None;
        }
        let id_lo = u32::from_le_bytes(data[8..12].try_into().ok()?);
        let id_hi = u32::from_le_bytes(data[12..16].try_into().ok()?);
        let weak_ptr = read_usize_le(data, 16);
        Some((id_lo, id_hi, weak_ptr))
    } else {
        if data.len() < 16 {
            return None;
        }
        let id_lo = u32::from_le_bytes(data[0..4].try_into().ok()?);
        let id_hi = u32::from_le_bytes(data[4..8].try_into().ok()?);
        let weak_ptr = read_usize_le(data, 8);
        Some((id_lo, id_hi, weak_ptr))
    }
}

/// Extracts `(id_lo, id_hi)` from `window_workspace`'s sret buffer, releasing the strong/weak ref
/// strictly ONLY when the inner `Option<WeakEntity>` is `Some` (`id_lo != 0`).
fn consume_weak_workspace(
    data: &[u8],
    takes_window_id: bool,
    release: impl FnOnce(usize),
) -> Option<(u32, u32)> {
    let (id_lo, id_hi, weak_ptr) = decode_weak_workspace(data, takes_window_id)?;
    if id_lo == 0 {
        return None;
    }
    release(weak_ptr);
    Some((id_lo, id_hi))
}

/// Resolves the active `Workspace` entity pointer and its owning `Window` pointer.
///
/// # Safety
/// Must be called on Discord's UI thread inside an `App` update wrapper with scanner-verified
/// `platform_state`, `window_workspace`, `entity_map_read`, and layout constants.
pub(super) unsafe fn resolve_workspace(
    app_ptr: usize,
    a: &ResolvedActions,
    entity_map_off: usize,
) -> Option<LiveWorkspace> {
    let ws_fn = a.window_workspace?;
    let entity_read_fn = a.entity_map_read?;

    // SAFETY: UI thread inside App update wrapper; `entry` is a live `PlatformState` entry.
    unsafe {
        let entry = resolve_active_entry(app_ptr, a)?;
        let mut weak_ws = OutBuf::<0x40>::new();
        if a.window_workspace_takes_window_id {
            abi::call_sret_3(
                ws_fn,
                weak_ws.as_mut_ptr(),
                entry.win_ver as usize,
                entry.win_idx as usize,
                app_ptr,
            );
        } else {
            abi::call_sret_2(ws_fn, weak_ws.as_mut_ptr(), entry.entry_addr, app_ptr);
        }
        if !weak_ws.check_canary("window_workspace") {
            return None;
        }
        let (id_lo, id_hi) = consume_weak_workspace(
            &weak_ws.data,
            a.window_workspace_takes_window_id,
            |weak_ptr| release_weak_entity_ref(weak_ptr),
        )?;
        let (ws_ptr, ws_vt) = abi::call_ret2_3(
            entity_read_fn,
            app_ptr + entity_map_off,
            id_lo as usize,
            id_hi as usize,
        );
        (ws_ptr != 0 && ws_vt != 0).then_some(LiveWorkspace {
            ws_ptr,
            window_ptr: entry.window_ptr,
        })
    }
}

/// RAII guard freeing the Discord-allocated `Vec<&Rc<dyn ChatPane>>` buffer on drop.
struct PanesVecGuard {
    addrs: ResolvedActions,
    cap: usize,
    ptr: *mut u8,
}

impl Drop for PanesVecGuard {
    fn drop(&mut self) {
        if self.cap != 0 && !self.ptr.is_null() {
            // SAFETY: `ptr` came from Discord's `Vec<&Rc<dyn ChatPane>>` (`elem = 8, align = 8`).
            unsafe {
                app::discord_dealloc(&self.addrs, self.ptr, self.cap.saturating_mul(8), 8);
            }
        }
    }
}

/// Calls `f` with the visible `ChatPane` confirmed by `in_window`, releasing the panes `Vec` on
/// exit. Fails closed (logs once, returns `None`) if no pane confirms `in_window`.
///
/// # Safety
/// Must be called on Discord's UI thread inside an `App` update wrapper with validated `layout`.
pub(super) unsafe fn with_visible_pane<R>(
    app_ptr: usize,
    a: &ResolvedActions,
    layout: PaneLayout,
    f: impl FnOnce(LivePane) -> R,
) -> Option<R> {
    // SAFETY: Caller holds the App update wrapper on the UI thread.
    let ws = unsafe { resolve_workspace(app_ptr, a, layout.entity_map_off)? };

    // SAFETY: `[ws + workspace_panes_off]` is a trait-object pair `{ host_data, host_vt }` whose
    // `host_data` is passed directly as `self` (verified Win `0x70baf19`, Mac `0x3f7a778`) to
    // `host_vt + panes_host_list_slot`, which writes a Discord-allocated `Vec<&Rc<dyn ChatPane>>`.
    unsafe {
        let host_data = *((ws.ws_ptr + layout.workspace_panes_off) as *const usize);
        let host_vt = *((ws.ws_ptr + layout.workspace_panes_off + 8) as *const usize);
        if host_data == 0 || host_vt == 0 {
            return None;
        }
        let list_fn = *((host_vt + layout.panes_host_list_slot) as *const usize);
        if list_fn == 0 {
            return None;
        }
        let mut panes_buf = OutBuf::<0x30>::new();
        abi::call_sret_1(list_fn, panes_buf.as_mut_ptr(), host_data);
        if !panes_buf.check_canary("panes_host_list") {
            return None;
        }
        let cap = read_usize_le(&panes_buf.data, 0);
        let ptr = read_usize_le(&panes_buf.data, 8) as *mut u8;
        let len = read_usize_le(&panes_buf.data, 16);
        let _guard = PanesVecGuard {
            addrs: *a,
            cap,
            ptr,
        };
        if len == 0 || ptr.is_null() {
            return None;
        }

        let elem_ptrs = std::slice::from_raw_parts(ptr.cast::<usize>(), len.min(64));
        for &pp in elem_ptrs {
            if pp == 0 {
                continue;
            }
            let rc_ptr = *(pp as *const usize);
            let pane_vt = *((pp + 8) as *const usize);
            if rc_ptr == 0 || pane_vt == 0 {
                continue;
            }
            let align = *((pane_vt + 0x10) as *const usize);
            let obj_off = (align.saturating_sub(1) & !0xF) + 0x10;
            let pane_obj = rc_ptr.wrapping_add(obj_off);
            let in_win_fn = *((pane_vt + layout.in_window_slot) as *const usize);
            if in_win_fn == 0 {
                continue;
            }
            let in_win: unsafe extern "C" fn(usize, usize, usize) -> u8 =
                std::mem::transmute(in_win_fn);
            if (in_win(pane_obj, ws.window_ptr, app_ptr) & 1) != 0 {
                return Some(f(LivePane {
                    pane_obj,
                    pane_vt,
                    window_ptr: ws.window_ptr,
                }));
            }
        }
        app::warn_once(
            app::WARN_NO_VISIBLE_PANE,
            "actions: no visible chat pane confirmed active window; failing closed",
        );
        None
    }
}

const MAX_TRACKED_WINDOWS: usize = 256;

unsafe fn slots_hold_window(ptr: usize, len: usize, slot_size: usize, window: usize) -> bool {
    if ptr == 0 || window == 0 {
        return false;
    }
    (0..len.min(MAX_TRACKED_WINDOWS))
        .any(|idx| unsafe { *((ptr + idx * slot_size) as *const usize) } == window)
}

pub(crate) fn tracks_windows() -> bool {
    app::app_ptr().is_some()
        && app::addrs_if_ready().is_some_and(|a| a.windows_slot_layout().is_some())
}

pub(crate) fn window_is_live(window: usize) -> bool {
    let (Some(app_ptr), Some(addrs)) = (app::app_ptr(), app::addrs_if_ready()) else {
        return false;
    };
    let Some((ptr_off, len_off, slot_size)) = addrs.windows_slot_layout() else {
        return false;
    };
    unsafe {
        let ptr = *((app_ptr + ptr_off) as *const usize);
        let len = *((app_ptr + len_off) as *const usize);
        slots_hold_window(ptr, len, slot_size, window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consume_weak_workspace_skips_release_when_id_lo_is_zero() {
        let sentinel = 0xDEAD_BEEF_CAFE_0008usize;

        // `2.0.101686`: outer `Some` (`data[0]=1`), inner `None` (`id_lo=0`), stale non-null `weak_ptr`.
        let mut buf16 = [0u8; 0x20];
        buf16[0] = 1;
        buf16[16..24].copy_from_slice(&sentinel.to_le_bytes());
        let mut released = None;
        assert_eq!(consume_weak_workspace(&buf16, true, |p| released = Some(p)), None);
        assert_eq!(released, None, "must not release stale weak_ptr when id_lo == 0");

        // `2.0.101686` valid inner `Some`: releases `weak_ptr` and returns `(id_lo, id_hi)`.
        buf16[8..12].copy_from_slice(&42u32.to_le_bytes());
        buf16[12..16].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(consume_weak_workspace(&buf16, true, |p| released = Some(p)), Some((42, 7)));
        assert_eq!(released, Some(sentinel));

        // `2.0.101081`: `id_lo == 0` with non-null `weak_ptr` must also skip release.
        let mut buf10 = [0u8; 0x10];
        buf10[8..16].copy_from_slice(&sentinel.to_le_bytes());
        released = None;
        assert_eq!(consume_weak_workspace(&buf10, false, |p| released = Some(p)), None);
        assert_eq!(released, None);
    }

    #[test]
    fn slots_hold_window_matches_only_live_slots() {
        let slots: [[usize; 2]; 3] = [[0, 0], [0x7000, 1], [0x8000, 2]];
        let ptr = slots.as_ptr() as usize;
        unsafe {
            assert!(slots_hold_window(ptr, 3, 16, 0x7000));
            assert!(slots_hold_window(ptr, 3, 16, 0x8000));
            assert!(!slots_hold_window(ptr, 3, 16, 0x9000));
            assert!(!slots_hold_window(ptr, 2, 16, 0x8000));
            assert!(!slots_hold_window(ptr, 3, 16, 0));
            assert!(!slots_hold_window(0, 3, 16, 0x7000));
        }
    }
}
