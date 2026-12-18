//! End-to-end FFI test for 1-arg `try_global::<PlatformState>`, `Platform::active_window` focus
//! selection, `WeakEntity<Workspace>` weak-count release, and `in_window` fail-closed behavior.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::app;
use super::jobs;
use super::tests::{reset_hooks_to_real, set_forced_platform, EnvGuard, ACTIONS_TEST_LOCK};
use super::tests_ffi_heap::{with_fake_app, wrapper_addrs};

static FAKE_PLATFORM_STATE_ADDR: AtomicUsize = AtomicUsize::new(0);
static FAKE_ACTIVE_WIN_VER: AtomicUsize = AtomicUsize::new(0);
static FAKE_ACTIVE_WIN_IDX: AtomicUsize = AtomicUsize::new(0);
static FAKE_IN_WINDOW_RESULT: AtomicUsize = AtomicUsize::new(0);
static FAKE_CHANNEL_CALLED: AtomicUsize = AtomicUsize::new(0);
static FAKE_WORKSPACE_PTR: AtomicUsize = AtomicUsize::new(0);
static FAKE_WEAK_COUNTS: [AtomicUsize; 2] = [AtomicUsize::new(1), AtomicUsize::new(2)];
static FAKE_PANE_PTRS: AtomicUsize = AtomicUsize::new(0);

extern "C" fn fake_try_global_platform_state(_app: usize) -> usize {
    FAKE_PLATFORM_STATE_ADDR.load(Ordering::Acquire)
}

#[repr(C)]
struct FakeActiveWin([u32; 4]);
fn fake_platform_active_window(_plat: usize) -> FakeActiveWin {
    FakeActiveWin([
        FAKE_ACTIVE_WIN_VER.load(Ordering::Acquire) as u32,
        FAKE_ACTIVE_WIN_IDX.load(Ordering::Acquire) as u32,
        0,
        0,
    ])
}

#[repr(C)]
struct FakeWeakWs([usize; 4]);
fn fake_window_workspace(entry: usize, _app: usize) -> FakeWeakWs {
    FAKE_WEAK_COUNTS[1].fetch_add(1, Ordering::AcqRel);
    // SAFETY: `entry` points into the test's `entries` buffer with `WindowId` at `+0xE8`.
    let idx = unsafe { *((entry + 0xe8 + 4) as *const u32) };
    let lo_hi = 1usize | ((idx as usize) << 32);
    FakeWeakWs([lo_hi, FAKE_WEAK_COUNTS.as_ptr() as usize, 0, 0])
}

fn fake_entity_read(_map: usize, _lo: usize, _hi: usize) -> (usize, usize) {
    (FAKE_WORKSPACE_PTR.load(Ordering::Acquire), 0x1000)
}

#[repr(C)]
struct FakeVec([usize; 3]);
fn fake_list_panes(_host: usize) -> FakeVec {
    // cap = 0 so `PanesVecGuard` does not deallocate stack memory.
    FakeVec([0, FAKE_PANE_PTRS.load(Ordering::Acquire), 1])
}

extern "C" fn fake_pane_in_window(_pane: usize, _win: usize, _app: usize) -> u8 {
    FAKE_IN_WINDOW_RESULT.load(Ordering::Acquire) as u8
}

fn fake_pane_channel(_pane: usize, _app: usize) -> (usize, usize) {
    FAKE_CHANNEL_CALLED.fetch_add(1, Ordering::AcqRel);
    (1, 130_000_000_000_000_003)
}

#[test]
fn probe_focused_window_and_in_window_fail_closed() {
    let _lock = ACTIONS_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _env = EnvGuard::full();
    reset_hooks_to_real();
    set_forced_platform(Some(true));

    // Build Platform vtable with slot +0xA0 = fake_platform_active_window, align = 8 at +0x10.
    let mut plat_vt = [0usize; 0xB0 / 8];
    plat_vt[2] = 8;
    plat_vt[0xA0 / 8] = fake_platform_active_window as *const () as usize;
    let plat_rc = [1usize, 1, 0, 0];

    // Build App::windows SlotMap with 3 slots (index 1 = winA, index 2 = winB).
    let win_a = [0xAAusize; 2];
    let win_b = [0xBBusize; 2];
    let windows_slots: [[usize; 2]; 3] = [
        [0, 0],
        [win_a.as_ptr() as usize, 11],
        [win_b.as_ptr() as usize, 22],
    ];

    // Two PlatformState entries (stride 0x138, WindowId at +0xE8).
    let mut entries = vec![0u8; 2 * 0x138];
    entries[0xE8..0xEC].copy_from_slice(&11u32.to_le_bytes());
    entries[0xEC..0xF0].copy_from_slice(&1u32.to_le_bytes());
    entries[0x138 + 0xE8..0x138 + 0xEC].copy_from_slice(&22u32.to_le_bytes());
    entries[0x138 + 0xEC..0x138 + 0xF0].copy_from_slice(&2u32.to_le_bytes());
    let reg = [0usize, entries.as_ptr() as usize, 2usize];
    FAKE_PLATFORM_STATE_ADDR.store(reg.as_ptr() as usize, Ordering::Release);

    // ChatPane + Host vtables.
    let mut host_vt = [0usize; 0x48 / 8];
    host_vt[0x38 / 8] = fake_list_panes as *const () as usize;
    let mut pane_vt = [0usize; 0x130 / 8];
    pane_vt[2] = 8;
    pane_vt[0x40 / 8] = fake_pane_channel as *const () as usize;
    pane_vt[0x88 / 8] = fake_pane_in_window as *const () as usize;
    let pane_rc = [1usize, 1, 0, 0];
    let pane_pair = [pane_rc.as_ptr() as usize, pane_vt.as_ptr() as usize];
    let pane_elem_ptrs = [pane_pair.as_ptr() as usize];
    FAKE_PANE_PTRS.store(pane_elem_ptrs.as_ptr() as usize, Ordering::Release);

    let mut ws_mem = vec![0usize; 0xE00 / 8];
    ws_mem[0xD28 / 8] = 0x10000;
    ws_mem[0xD30 / 8] = host_vt.as_ptr() as usize;
    FAKE_WORKSPACE_PTR.store(ws_mem.as_ptr() as usize, Ordering::Release);

    let mut a = wrapper_addrs();
    a.platform_state = Some(fake_try_global_platform_state as *const () as usize);
    a.window_workspace = Some(fake_window_workspace as *const () as usize);
    a.entity_map_read = Some(fake_entity_read as *const () as usize);
    app::set_addrs_for_tests(Some(a));

    with_fake_app(true, |app_ptr| {
        // SAFETY: `with_fake_app` allocated 0x900 bytes.
        unsafe {
            *((app_ptr + 0x108) as *mut usize) = windows_slots.as_ptr() as usize;
            *((app_ptr + 0x110) as *mut usize) = windows_slots.len();
            *((app_ptr + 0x308) as *mut usize) = plat_rc.as_ptr() as usize;
            *((app_ptr + 0x310) as *mut usize) = plat_vt.as_ptr() as usize;
        }

        // 1. Two live account windows with NO focused window -> fails closed (`None`).
        FAKE_ACTIVE_WIN_VER.store(0, Ordering::Release);
        FAKE_ACTIVE_WIN_IDX.store(0, Ordering::Release);
        FAKE_IN_WINDOW_RESULT.store(1, Ordering::Release);
        FAKE_CHANNEL_CALLED.store(0, Ordering::Release);
        let got = Arc::new(Mutex::new(Some(999u64)));
        let g1 = got.clone();
        assert!(super::visible_channel(move |ch| *g1.lock().unwrap() = ch));
        jobs::on_ui_thread();
        assert_eq!(*got.lock().unwrap(), None, "ambiguous multi-account must fail closed");
        assert_eq!(FAKE_CHANNEL_CALLED.load(Ordering::Acquire), 0);

        // 2. Focused window = entry #2, but `in_window` returns 0 -> fails closed (`None`),
        //    never falls back to unconfirmed pane, AND releases WeakEntity weak count!
        FAKE_ACTIVE_WIN_VER.store(22, Ordering::Release);
        FAKE_ACTIVE_WIN_IDX.store(2, Ordering::Release);
        FAKE_IN_WINDOW_RESULT.store(0, Ordering::Release);
        let weak_before = FAKE_WEAK_COUNTS[1].load(Ordering::Acquire);
        let g2 = got.clone();
        assert!(super::visible_channel(move |ch| *g2.lock().unwrap() = ch));
        jobs::on_ui_thread();
        assert_eq!(*got.lock().unwrap(), None, "unconfirmed pane must fail closed");
        assert_eq!(FAKE_CHANNEL_CALLED.load(Ordering::Acquire), 0);
        assert_eq!(
            FAKE_WEAK_COUNTS[1].load(Ordering::Acquire),
            weak_before,
            "WeakEntity<Workspace> weak count must be released"
        );

        // 3. Focused window = entry #2 AND `in_window` returns 1 -> reads channel cleanly!
        FAKE_IN_WINDOW_RESULT.store(1, Ordering::Release);
        let g3 = got.clone();
        assert!(super::visible_channel(move |ch| *g3.lock().unwrap() = ch));
        jobs::on_ui_thread();
        assert_eq!(*got.lock().unwrap(), Some(130_000_000_000_000_003));
        assert_eq!(FAKE_CHANNEL_CALLED.load(Ordering::Acquire), 1);
    });
    reset_hooks_to_real();
}
