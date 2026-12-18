//! In-process unit tests for `detour_jump_gate`, `read_attachment_filename`,
//! `replace_map_filename`, `handle_upload_slot`, and shared `HookCaps::CLIENT_GATES` lazy attach.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use phencord_common::PhencordConfig;
use phencord_hook::memory::TrampolinePage;
use phencord_sigscan::locate_plugins::{ComposerHookSigs, MessageGateSigs};
use phencord_sigscan::PluginHookSigs;
use serde_json::json;

use crate::plugin_bus::composer_hooks::tests::DETOUR_TEST_LOCK;
use crate::plugin_bus::install::tests::RELOCATABLE_BUSY_STUB;
use crate::plugin_bus::retry::{clear_caps_retry, wait_worker_idle};
use crate::plugin_bus::{
    attached_caps, composer_hooks, ensure_caps, init_plugin_hooks, set_active_caps, ATTACHED_CAPS,
    PLUGIN_HOOK_TARGETS,
};
use crate::plugins::api::{HookCaps, PluginContext};
use crate::plugins::find_spec;

use super::super::install::{BUS_HEALTH_REPORTED, DESIRED_CAPS};
use super::*;

static ORIG_JUMP_CALLS: AtomicUsize = AtomicUsize::new(0);
static DEFER_CALLS: AtomicUsize = AtomicUsize::new(0);
static DEFER_ARGS: LazyLock<Mutex<(usize, usize, usize)>> = LazyLock::new(Mutex::default);

static CAPTURED_KEY: LazyLock<Mutex<String>> = LazyLock::new(Mutex::default);
static CAPTURED_VAL: LazyLock<Mutex<String>> = LazyLock::new(Mutex::default);
static MAP_INSERT_CALLS: AtomicUsize = AtomicUsize::new(0);
static DROP_OPT_VAL_CALLS: AtomicUsize = AtomicUsize::new(0);
static UPLOAD_ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
struct FakeString([u64; 4]);

#[repr(C)]
struct FakeValue([u64; 10]);

const FAKE_KEY_TAG: u64 = 0x1111_2222_3333_4444;
const FAKE_VAL_TAG: u64 = 0x5555_6666_7777_8888;
const FAKE_OLD_TAG: u64 = 0x9999_AAAA_BBBB_CCCC;
const FAKE_MAP_REPLACED_TAG: u64 = 0xCAFE_BABE_DEAD_BEEF;

unsafe extern "C" fn fake_orig_jump_gate(
    _dialog_host: usize,
    _decision: usize,
    _confirm_data: usize,
    _confirm_vt: usize,
    _app: usize,
) -> u8 {
    ORIG_JUMP_CALLS.fetch_add(1, Ordering::AcqRel);
    0
}

unsafe extern "C" fn fake_defer_confirm(app: usize, data: usize, vt: usize) {
    DEFER_CALLS.fetch_add(1, Ordering::AcqRel);
    *DEFER_ARGS.lock().unwrap_or_else(PoisonError::into_inner) = (app, data, vt);
}

unsafe extern "C" fn fake_str_from(ptr: usize, len: usize) -> FakeString {
    // SAFETY: Caller passes valid UTF-8 `(ptr, len)` from `replace_map_filename`.
    let slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
    *CAPTURED_KEY.lock().unwrap_or_else(PoisonError::into_inner) =
        String::from_utf8_lossy(slice).into_owned();
    FakeString([FAKE_KEY_TAG, ptr as u64, len as u64, 0])
}

unsafe extern "C" fn fake_val_from_str(ptr: usize, len: usize) -> FakeValue {
    // SAFETY: Caller passes valid UTF-8 `(ptr, len)` from `replace_map_filename`.
    let slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
    *CAPTURED_VAL.lock().unwrap_or_else(PoisonError::into_inner) =
        String::from_utf8_lossy(slice).into_owned();
    let mut out = [0u64; 10];
    out[0] = FAKE_VAL_TAG;
    out[1] = ptr as u64;
    out[2] = len as u64;
    FakeValue(out)
}

unsafe extern "C" fn fake_map_insert(
    map_ptr: usize,
    key_ptr: usize,
    val_ptr: usize,
) -> FakeValue {
    MAP_INSERT_CALLS.fetch_add(1, Ordering::AcqRel);
    // SAFETY: `key_ptr`, `val_ptr`, and `map_ptr` are valid aligned buffers passed by `replace_map_filename`.
    unsafe {
        assert_eq!(*(key_ptr as *const u64), FAKE_KEY_TAG);
        assert_eq!(*(val_ptr as *const u64), FAKE_VAL_TAG);
        *(map_ptr as *mut u64) = FAKE_MAP_REPLACED_TAG;
    }
    let mut displaced = [0u64; 10];
    displaced[0] = FAKE_OLD_TAG;
    FakeValue(displaced)
}

unsafe extern "C" fn fake_drop_opt_val(old_ptr: *mut u8) {
    // SAFETY: `old_ptr` points to `old_buf` initialized by `fake_map_insert`.
    let tag = unsafe { *(old_ptr as *const u64) };
    assert_eq!(tag, FAKE_OLD_TAG);
    DROP_OPT_VAL_CALLS.fetch_add(1, Ordering::AcqRel);
}

unsafe extern "C" fn fake_orig_upload_slot(
    sret: *mut u8,
    _attachment: *const u8,
    _id_ptr: *const u8,
    _id_len: usize,
) -> *mut u8 {
    UPLOAD_ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
    // SAFETY: `sret` is a writable 80-byte test buffer.
    unsafe { *(sret as *mut u64) = 0x1234 };
    sret
}

fn toggle_plugin(id: &str, cfg: &PhencordConfig, enable: bool) {
    let spec = find_spec(id).expect("spec");
    let ctx = PluginContext::new(spec, cfg);
    for p in crate::plugins::message_pipeline::plugins()
        .into_iter()
        .chain(crate::plugins::chat_input::plugins())
    {
        if p.spec().id == id {
            if enable {
                p.on_enable(&ctx);
            } else {
                p.on_disable(&ctx);
            }
            return;
        }
    }
    panic!("missing plugin {id}");
}

struct MessageGatesResetGuard;

impl Drop for MessageGatesResetGuard {
    fn drop(&mut self) {
        let cfg = PhencordConfig::default();
        for id in ["noUnblockToJump", "anonymiseFileNames"] {
            toggle_plugin(id, &cfg, false);
        }
        ACTIVE_CLIENT_GATES.store(false, Ordering::Release);
        ORIG_JUMP_GATE.store(0, Ordering::Release);
        JUMP_CONFIRM_DEFER_FN.store(0, Ordering::Release);
        ORIG_FORUM_POST_TO_VALUE.store(0, Ordering::Release);
        ORIG_UPLOAD_SLOT_REQ.store(0, Ordering::Release);
        ORIG_UPLOAD_SLOT_REQ_ALT.store(0, Ordering::Release);
        UPLOAD_FILENAME_OFF.store(0, Ordering::Release);
        UPLOAD_STRING_FROM_FN.store(0, Ordering::Release);
        UPLOAD_VALUE_FROM_STR_FN.store(0, Ordering::Release);
        UPLOAD_MAP_INSERT_FN.store(0, Ordering::Release);
        UPLOAD_DROP_OPT_VAL_FN.store(0, Ordering::Release);
        UPLOAD_INSERT_RETURNS_FULL.store(false, Ordering::Release);
        UPLOAD_DROP_IS_BARE_VALUE.store(false, Ordering::Release);
    }
}

struct ClientGatesBusGuard;

impl Drop for ClientGatesBusGuard {
    fn drop(&mut self) {
        let cfg = PhencordConfig::default();
        for id in ["noUnblockToJump", "noMaskedUrlPaste"] {
            toggle_plugin(id, &cfg, false);
        }
        clear_caps_retry();
        DESIRED_CAPS.store(0, Ordering::Release);
        *PLUGIN_HOOK_TARGETS
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        let _ = wait_worker_idle(Duration::from_secs(3));
        ATTACHED_CAPS.store(0, Ordering::Release);
        BUS_HEALTH_REPORTED.store(false, Ordering::Release);
        composer_hooks::reset_for_tests();
        set_active_caps(HookCaps::NONE);
    }
}

#[test]
fn detour_jump_gate_bypasses_non_allowed_decisions_and_forwards_allowed_or_disabled() {
    let _theme_lock = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _det = DETOUR_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _reset = MessageGatesResetGuard;
    let cfg = PhencordConfig::default();

    ORIG_JUMP_GATE.store(fake_orig_jump_gate as *const () as usize, Ordering::Release);
    JUMP_CONFIRM_DEFER_FN.store(fake_defer_confirm as *const () as usize, Ordering::Release);
    ORIG_JUMP_CALLS.store(0, Ordering::Release);
    DEFER_CALLS.store(0, Ordering::Release);

    let mut decision_allowed: u64 = 0x8000_0000_0000_0000;
    let mut decision_blocked: u64 = 0x8000_0000_0000_0001;
    let mut decision_spam: u64 = 0;
    let mut confirm_data: u64 = 1;
    let mut confirm_vt: u64 = 2;
    let mut app: u64 = 3;

    // 1. Disabled: forwards blocked decision to original dialog.
    let rc = unsafe {
        detour_jump_gate(
            0x20000,
            (&raw mut decision_blocked) as usize,
            (&raw mut confirm_data) as usize,
            (&raw mut confirm_vt) as usize,
            (&raw mut app) as usize,
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(ORIG_JUMP_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(DEFER_CALLS.load(Ordering::Acquire), 0);

    // 2. Enabled + Allowed tag (`0x8000_0000_0000_0000`): forwards to original without deferring.
    ACTIVE_CLIENT_GATES.store(true, Ordering::Release);
    toggle_plugin("noUnblockToJump", &cfg, true);
    let rc_allowed = unsafe {
        detour_jump_gate(
            0x20000,
            (&raw mut decision_allowed) as usize,
            (&raw mut confirm_data) as usize,
            (&raw mut confirm_vt) as usize,
            (&raw mut app) as usize,
        )
    };
    assert_eq!(rc_allowed, 0);
    assert_eq!(ORIG_JUMP_CALLS.load(Ordering::Acquire), 2);
    assert_eq!(DEFER_CALLS.load(Ordering::Acquire), 0);

    // 3. Enabled + Blocked (`..01`) and Spam (`0`): bypasses modal and invokes defer_confirm_cb.
    for dec_ptr in [
        (&raw mut decision_blocked) as usize,
        (&raw mut decision_spam) as usize,
    ] {
        let rc_bypass = unsafe {
            detour_jump_gate(
                0x20000,
                dec_ptr,
                (&raw mut confirm_data) as usize,
                (&raw mut confirm_vt) as usize,
                (&raw mut app) as usize,
            )
        };
        assert_eq!(rc_bypass, 1);
    }
    assert_eq!(ORIG_JUMP_CALLS.load(Ordering::Acquire), 2);
    assert_eq!(DEFER_CALLS.load(Ordering::Acquire), 2);
    assert_eq!(
        *DEFER_ARGS.lock().unwrap_or_else(PoisonError::into_inner),
        (
            (&raw mut app) as usize,
            (&raw mut confirm_data) as usize,
            (&raw mut confirm_vt) as usize,
        )
    );
}

#[test]
fn read_attachment_filename_uses_cap_ptr_len_layout_and_rejects_corrupt_fields() {
    let _det = DETOUR_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _reset = MessageGatesResetGuard;

    const OFF: usize = 0x1e8;
    UPLOAD_FILENAME_OFF.store(OFF, Ordering::Release);

    let mut backing = String::with_capacity(64);
    backing.push_str("secret.txt");
    let mut pending = vec![0u8; OFF + 32];
    let write_triplet = |buf: &mut [u8], words: [usize; 3]| {
        // SAFETY: `OFF + 24 <= buf.len()`.
        unsafe {
            (buf.as_mut_ptr().add(OFF) as *mut [usize; 3]).write_unaligned(words);
        }
    };

    // Valid `{ cap, ptr, len }` with `cap > len` decodes cleanly.
    write_triplet(
        &mut pending,
        [backing.capacity(), backing.as_ptr() as usize, backing.len()],
    );
    assert_eq!(
        unsafe { read_attachment_filename(pending.as_ptr()) }.as_deref(),
        Some("secret.txt")
    );

    // Swapped `{ ptr, cap, len }` or `len > cap` or `len == 0` or null base fail closed.
    write_triplet(
        &mut pending,
        [backing.as_ptr() as usize, backing.capacity(), backing.len()],
    );
    assert_eq!(unsafe { read_attachment_filename(pending.as_ptr()) }, None);

    write_triplet(
        &mut pending,
        [4, backing.as_ptr() as usize, backing.len()],
    );
    assert_eq!(unsafe { read_attachment_filename(pending.as_ptr()) }, None);

    write_triplet(&mut pending, [backing.capacity(), backing.as_ptr() as usize, 0]);
    assert_eq!(unsafe { read_attachment_filename(pending.as_ptr()) }, None);
    assert_eq!(unsafe { read_attachment_filename(std::ptr::null()) }, None);
}

#[test]
fn replace_map_filename_and_handle_upload_slot_insert_new_name_and_drop_displaced_value() {
    let _theme_lock = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _det = DETOUR_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _reset = MessageGatesResetGuard;

    const OFF: usize = 0x1e8;
    UPLOAD_FILENAME_OFF.store(OFF, Ordering::Release);
    UPLOAD_STRING_FROM_FN.store(fake_str_from as *const () as usize, Ordering::Release);
    UPLOAD_VALUE_FROM_STR_FN.store(fake_val_from_str as *const () as usize, Ordering::Release);
    UPLOAD_MAP_INSERT_FN.store(fake_map_insert as *const () as usize, Ordering::Release);
    UPLOAD_DROP_OPT_VAL_FN.store(fake_drop_opt_val as *const () as usize, Ordering::Release);
    ORIG_UPLOAD_SLOT_REQ.store(fake_orig_upload_slot as *const () as usize, Ordering::Release);

    CAPTURED_KEY.lock().unwrap_or_else(PoisonError::into_inner).clear();
    CAPTURED_VAL.lock().unwrap_or_else(PoisonError::into_inner).clear();
    MAP_INSERT_CALLS.store(0, Ordering::Release);
    DROP_OPT_VAL_CALLS.store(0, Ordering::Release);
    UPLOAD_ORIG_CALLS.store(0, Ordering::Release);

    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("anonymiseFileNames", "anonymiseByDefault", json!(true));
    cfg.set_plugin_setting("anonymiseFileNames", "method", json!("1"));
    cfg.set_plugin_setting("anonymiseFileNames", "consistent", json!("anon_file"));
    toggle_plugin("anonymiseFileNames", &cfg, true);

    let mut orig_name = String::with_capacity(64);
    orig_name.push_str("private_notes.txt");
    let mut pending = vec![0u8; OFF + 32];
    // SAFETY: `OFF + 24 <= pending.len()`.
    unsafe {
        (pending.as_mut_ptr().add(OFF) as *mut [usize; 3]).write_unaligned([
            orig_name.capacity(),
            orig_name.as_ptr() as usize,
            orig_name.len(),
        ]);
    }
    let mut map_buf = [0u64; 10];
    let ret = unsafe {
        detour_upload_slot_req(
            map_buf.as_mut_ptr().cast::<u8>(),
            pending.as_ptr(),
            b"0".as_ptr(),
            1,
        )
    };
    assert_eq!(ret, map_buf.as_mut_ptr().cast::<u8>());
    assert_eq!(UPLOAD_ORIG_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(MAP_INSERT_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(DROP_OPT_VAL_CALLS.load(Ordering::Acquire), 1);
    assert_eq!(map_buf[0], FAKE_MAP_REPLACED_TAG);
    assert_eq!(
        *CAPTURED_KEY.lock().unwrap_or_else(PoisonError::into_inner),
        "filename"
    );
    assert_eq!(
        *CAPTURED_VAL.lock().unwrap_or_else(PoisonError::into_inner),
        "anon_file.txt"
    );
}

#[test]
fn sibling_client_gates_plugin_neither_eagerly_attaches_nor_blocks_jump_gate() {
    let _theme_lock = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _det = DETOUR_TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(
        wait_worker_idle(Duration::from_secs(3)),
        "prior retry worker did not settle"
    );
    let _reset = MessageGatesResetGuard;
    let _bus_reset = ClientGatesBusGuard;

    let masked_page = TrampolinePage::from_code(&RELOCATABLE_BUSY_STUB).expect("alloc page");
    let jump_page = TrampolinePage::from_code(&RELOCATABLE_BUSY_STUB).expect("alloc page");
    let defer_page = TrampolinePage::from_code(&RELOCATABLE_BUSY_STUB).expect("alloc page");

    let sigs = PluginHookSigs {
        composer: ComposerHookSigs {
            masked_url_paste_rva: Some(masked_page.as_ptr() as u64),
            ..ComposerHookSigs::default()
        },
        message_gates: MessageGateSigs {
            jump_gate_rva: Some(jump_page.as_ptr() as u64),
            jump_confirm_defer_rva: Some(defer_page.as_ptr() as u64),
            ..MessageGateSigs::default()
        },
        ..PluginHookSigs::default()
    };
    // SAFETY: RVAs point to live `TrampolinePage` stubs with `base_live = 0`.
    unsafe { init_plugin_hooks(0, &sigs) };

    let cfg = PhencordConfig::default();

    // 1. Enabling sibling `noMaskedUrlPaste` sets `ATTACHED_CAPS |= CLIENT_GATES` without eagerly
    //    attaching `ORIG_JUMP_GATE`.
    toggle_plugin("noMaskedUrlPaste", &cfg, true);
    ensure_caps(HookCaps::CLIENT_GATES);
    assert!(attached_caps().contains(HookCaps::CLIENT_GATES));
    assert_eq!(
        ORIG_JUMP_GATE.load(Ordering::Acquire),
        0,
        "enabling sibling CLIENT_GATES plugin must NOT eagerly attach jump_gate"
    );

    // 2. Enabling `noUnblockToJump` afterward STILL attaches `ORIG_JUMP_GATE` even though
    //    `ATTACHED_CAPS` already has `CLIENT_GATES` set.
    toggle_plugin("noUnblockToJump", &cfg, true);
    ensure_caps(HookCaps::CLIENT_GATES);
    assert_ne!(
        ORIG_JUMP_GATE.load(Ordering::Acquire),
        0,
        "noUnblockToJump must attach jump_gate even after a sibling already marked CLIENT_GATES attached"
    );
    assert_eq!(
        JUMP_CONFIRM_DEFER_FN.load(Ordering::Acquire),
        defer_page.as_ptr() as usize
    );
}

#[test]
fn drop_displaced_insert_value_handles_insert_full_and_bare_value_drop() {
    static SEEN_TAG: AtomicUsize = AtomicUsize::new(0);
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn record_drop(ptr: *mut u8) {
        // SAFETY: Test passes a valid pointer into the local `old_buf` array.
        let tag = unsafe { *(ptr as *const u64) };
        SEEN_TAG.store(tag as usize, Ordering::SeqCst);
        CALLS.fetch_add(1, Ordering::SeqCst);
    }

    // 1. `2.0.101686`: `insert_full -> (usize index = 1, Some(Value::String = 0x8000..0003))`
    //    with bare `drop_in_place::<Value>` must pass `&old_buf[1]` (never the index at `[0]`).
    let mut full_some = [0u64; 12];
    full_some[0] = 1; // leading usize index (would be misclassified as Value::Object!)
    full_some[1] = 0x8000_0000_0000_0003;
    SEEN_TAG.store(0, Ordering::SeqCst);
    CALLS.store(0, Ordering::SeqCst);
    // SAFETY: `full_some` is initialized for `(usize, Option<Value>)` and `record_drop` only reads word 0.
    unsafe { drop_displaced_insert_value(&mut full_some, true, true, record_drop) };
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(SEEN_TAG.load(Ordering::SeqCst), 0x8000_0000_0000_0003);

    // 2. `2.0.101686`: `insert_full -> (usize index = 2, None = u64::MAX)` with bare
    //    `drop_in_place::<Value>` must skip dropping entirely.
    let mut full_none = [0u64; 12];
    full_none[0] = 2;
    full_none[1] = u64::MAX;
    CALLS.store(0, Ordering::SeqCst);
    // SAFETY: `full_none` is initialized for `(usize, Option<Value>)`.
    unsafe { drop_displaced_insert_value(&mut full_none, true, true, record_drop) };
    assert_eq!(CALLS.load(Ordering::SeqCst), 0);

    // 3. `2.0.101081`: `Map::insert -> Option<Value>` at `+0` with `drop_in_place::<Option<Value>>`
    //    passes `&old_buf[0]` directly (even for `None`).
    let mut opt_buf = [0u64; 12];
    opt_buf[0] = u64::MAX;
    CALLS.store(0, Ordering::SeqCst);
    // SAFETY: `opt_buf` holds `Option<Value>` at `+0`.
    unsafe { drop_displaced_insert_value(&mut opt_buf, false, false, record_drop) };
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(SEEN_TAG.load(Ordering::SeqCst), u64::MAX as usize);
}
