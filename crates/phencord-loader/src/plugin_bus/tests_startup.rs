//! Regression tests for startup event loss (Bug A): FakeNitro bus sync must not reset other
//! active plugins' `ACTIVE_*` flags, reversible code patches, or system-badge state, nor drop
//! `READY` events. Every test drives the real `plugins::init_at_boot` and `plugins::apply_config`
//! entry points without manual `ensure_caps` mirroring.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, MutexGuard, PoisonError};

use phencord_common::PhencordConfig;
use phencord_hook::memory::TrampolinePage;
use phencord_sigscan::{CodePatch, PluginHookSigs};

use crate::plugins::api::HookCaps;
use crate::plugins::fakenitro::set_hooked_at_boot_for_tests;
use crate::plugins::notifications_state::relationship_notifier_take_notices;
use crate::system_badge::{
    last_sync_active_for_tests, reset_sync_active_for_tests, saw_sync_false_for_tests,
};

use super::install::ensure_caps;
use super::gateway::detour_gateway_dispatch;
use super::{
    PluginHookTargets, ACTIVE_CALL_IDLE, ACTIVE_EDIT, ACTIVE_EXPERIMENTS, ACTIVE_GATEWAY,
    ACTIVE_INCOMING, ACTIVE_LOADING_QUOTES, ACTIVE_OUTGOING, ACTIVE_STREAMER_MODE, ACTIVE_TYPING,
    ATTACHED_CAPS, LOADING_QUOTE_BRANCH_PATCHED, ORIG_GATEWAY_DISPATCH, PLUGIN_HOOK_TARGETS,
    TYPING_DOTS_ANIM_PATCHED,
};

const FAKENITRO_BUS_CAPS: HookCaps = HookCaps(
    HookCaps::OUTGOING_MESSAGE.0 | HookCaps::EDIT_MESSAGE.0 | HookCaps::INCOMING_MESSAGE.0,
);

#[cfg(target_arch = "aarch64")]
const RETURN_ZERO_PROBE: &[u8] = &[0x00, 0x00, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6];
#[cfg(target_arch = "aarch64")]
const RETURN_ONE_PATCH: &[u8] = &[0x20, 0x00, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6];
#[cfg(target_arch = "x86_64")]
const RETURN_ZERO_PROBE: &[u8] = &[0xb0, 0x00, 0xc3];
#[cfg(target_arch = "x86_64")]
const RETURN_ONE_PATCH: &[u8] = &[0xb0, 0x01, 0xc3];

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn fake_gateway_orig(
    _observers: usize,
    _len: usize,
    _state: usize,
    _event: *const u8,
    _event_len: usize,
    _payload: *const u8,
    _payload_len: usize,
    _extra0: usize,
    _extra1: usize,
) {
}

struct StartupEnv {
    _lock: MutexGuard<'static, ()>,
    _global: MutexGuard<'static, ()>,
    saved_patches: Vec<(usize, Vec<u8>)>,
    probe_pages: Vec<TrampolinePage>,
}

impl StartupEnv {
    fn acquire() -> Self {
        let lock = crate::plugins::api::THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let global = crate::plugins::notifications_state::GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        set_hooked_at_boot_for_tests(false);
        crate::plugins::reset_for_tests();
        // Pin a desktop platform so platform-gated plugins (`relationshipNotifier`,
        // `noSystemBadge.discordDesktop`) stay active when these tests run on Linux CI;
        // `Drop` clears this override via `plugins::reset_for_tests()`.
        crate::plugins::set_platform_for_tests(Some(
            crate::plugins::TargetPlatform::MACOS_ARM64,
        ));
        reset_sync_active_for_tests();
        Self {
            _lock: lock,
            _global: global,
            saved_patches: Vec::new(),
            probe_pages: Vec::new(),
        }
    }

    fn install_reversible_patch_probes(&mut self) -> (usize, usize) {
        // Dedicated executable pages guarantee distinct addresses even under release-mode ICF.
        let typing_page = TrampolinePage::from_code(RETURN_ZERO_PROBE).expect("alloc typing probe");
        let quote_page = TrampolinePage::from_code(RETURN_ZERO_PROBE).expect("alloc quote probe");
        let typing_addr = typing_page.as_ptr() as usize;
        let quote_addr = quote_page.as_ptr() as usize;
        assert_ne!(typing_addr, quote_addr);
        self.probe_pages.push(typing_page);
        self.probe_pages.push(quote_page);
        let typing_orig = RETURN_ZERO_PROBE.to_vec();
        let quote_orig = RETURN_ZERO_PROBE.to_vec();
        assert_ne!(typing_orig, RETURN_ONE_PATCH);
        assert_ne!(quote_orig, RETURN_ONE_PATCH);
        self.saved_patches.push((typing_addr, typing_orig.clone()));
        self.saved_patches.push((quote_addr, quote_orig.clone()));

        let sigs = PluginHookSigs {
            typing_dots_anim_patch: Some(CodePatch {
                rva: typing_addr as u64,
                orig_bytes: typing_orig,
                patch_bytes: RETURN_ONE_PATCH.to_vec(),
            }),
            loading_quote_branch_patch: Some(CodePatch {
                rva: quote_addr as u64,
                orig_bytes: quote_orig,
                patch_bytes: RETURN_ONE_PATCH.to_vec(),
            }),
            ..PluginHookSigs::default()
        };
        *PLUGIN_HOOK_TARGETS
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(PluginHookTargets {
            base_live: 0,
            sigs,
        });
        (typing_addr, quote_addr)
    }
}

impl Drop for StartupEnv {
    fn drop(&mut self) {
        ORIG_GATEWAY_DISPATCH.store(0, Ordering::Release);
        for &(addr, ref orig) in &self.saved_patches {
            // SAFETY: Restoring the original probe prologue bytes recorded before the test.
            let _ = unsafe { phencord_hook::patch_bytes(addr, orig) };
        }
        TYPING_DOTS_ANIM_PATCHED.store(false, Ordering::Release);
        LOADING_QUOTE_BRANCH_PATCHED.store(false, Ordering::Release);
        ATTACHED_CAPS.fetch_and(!HookCaps::TYPING_ANIMATION.0, Ordering::AcqRel);
        *PLUGIN_HOOK_TARGETS
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        set_hooked_at_boot_for_tests(false);
        let mut off = PhencordConfig::default();
        off.fake_nitro.enabled = false;
        crate::plugins::apply_config(&off);
        crate::plugins::reset_for_tests();
        reset_sync_active_for_tests();
    }
}

fn deliver_gateway(state: usize, event: &str, payload: &str) {
    // SAFETY: `ORIG_GATEWAY_DISPATCH` holds `fake_gateway_orig`; slices live across the call.
    unsafe {
        detour_gateway_dispatch(
            0,
            0,
            state,
            event.as_ptr(),
            event.len(),
            payload.as_ptr(),
            payload.len(),
            0,
            0,
        );
    }
}

fn boot_config_with_gateway_and_patches() -> PhencordConfig {
    let mut cfg = PhencordConfig::default();
    cfg.fake_nitro.enabled = true;
    for id in [
        "relationshipNotifier",
        "memberCount",
        "serverInfo",
        "streamerModeOnStream",
        "silentTyping",
        "disableCallIdle",
        "experiments",
        "noTypingAnimation",
        "loadingQuotes",
        "noSystemBadge.discordDesktop",
    ] {
        cfg.plugins.insert(id.to_owned(), true);
    }
    cfg
}

#[test]
fn fakenitro_bus_sync_keeps_other_active_flags_and_delivers_early_ready() {
    let _env = StartupEnv::acquire();
    ORIG_GATEWAY_DISPATCH.store(fake_gateway_orig as *const () as usize, Ordering::Release);

    // Production boot order: `plugins::init_at_boot`, followed by `fakenitro::install`'s partial
    // `ensure_caps(FAKENITRO_BUS_CAPS)`.
    let cfg = boot_config_with_gateway_and_patches();
    crate::plugins::init_at_boot(&cfg);
    assert!(ACTIVE_GATEWAY.load(Ordering::Acquire), "init_at_boot did not raise ACTIVE_GATEWAY");
    assert_eq!(last_sync_active_for_tests(), Some(true));
    assert!(!saw_sync_false_for_tests());

    ensure_caps(FAKENITRO_BUS_CAPS);

    assert!(ACTIVE_GATEWAY.load(Ordering::Acquire), "ACTIVE_GATEWAY was wiped");
    assert!(ACTIVE_TYPING.load(Ordering::Acquire), "ACTIVE_TYPING was wiped");
    assert!(ACTIVE_CALL_IDLE.load(Ordering::Acquire), "ACTIVE_CALL_IDLE was wiped");
    assert!(ACTIVE_EXPERIMENTS.load(Ordering::Acquire), "ACTIVE_EXPERIMENTS was wiped");
    assert!(ACTIVE_LOADING_QUOTES.load(Ordering::Acquire), "ACTIVE_LOADING_QUOTES was wiped");
    assert!(ACTIVE_STREAMER_MODE.load(Ordering::Acquire), "ACTIVE_STREAMER_MODE was wiped");
    assert!(ACTIVE_OUTGOING.load(Ordering::Acquire));
    assert!(ACTIVE_EDIT.load(Ordering::Acquire));
    assert!(ACTIVE_INCOMING.load(Ordering::Acquire));
    assert_eq!(last_sync_active_for_tests(), Some(true));
    assert!(
        !saw_sync_false_for_tests(),
        "FakeNitro partial ensure_caps passed false to system_badge::sync_active"
    );

    // A `READY` arriving inside the 400 ms startup window (before `apply_all_user_config`) must
    // still record the signed-in account and reach every enabled gateway plugin.
    let ready = serde_json::json!({
        "user": { "id": "42" },
        "users": [{ "id": "777", "username": "alice", "global_name": "Alice" }],
        "guilds": [{
            "id": "100",
            "name": "Startup Guild",
            "member_count": 120,
            "approximate_presence_count": 19,
            "channels": [],
            "voice_states": []
        }],
        "relationships": [{ "id": "777", "type": 1, "user_id": "777" }],
        "presences": [{
            "user": { "id": "777" },
            "status": "online",
            "client_status": { "desktop": "online" }
        }]
    })
    .to_string();
    deliver_gateway(0x10, "READY", &ready);

    assert_eq!(crate::plugins::api::current_user_id(), Some(42));
    assert_eq!(crate::plugins::signed_in_accounts(), [42]);
    let si = crate::plugins::permissions_rpc_dev::live_server_info_snapshot();
    assert_eq!(si.len(), 1);
    assert_eq!(si[0].name, "Startup Guild");
    let mc = crate::plugins::ui_rendering_a::live_member_counts_snapshot(true);
    assert_eq!(mc.len(), 1);
    assert_eq!(mc[0].0, "Startup Guild");

    deliver_gateway(0x10, "RELATIONSHIP_REMOVE", r#"{"id":"777"}"#);
    let notices = relationship_notifier_take_notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].name, "Alice");

    // `streamerModeOnStream` also needed `READY.user.id` (42) to recognize its own stream.
    deliver_gateway(0x10, "STREAM_CREATE", r#"{"stream_key":"guild:100:500:42"}"#);
    let mut streamer_toggled = false;
    crate::plugins::voice_audio::apply_streamer_mode_request(|enable| {
        streamer_toggled = enable;
        false
    });
    assert!(streamer_toggled, "streamerModeOnStream missed READY.user.id");
}

#[test]
fn fakenitro_bus_sync_does_not_restore_reversible_patches_and_apply_config_toggles_them() {
    let mut env = StartupEnv::acquire();
    let (typing_addr, quote_addr) = env.install_reversible_patch_probes();

    let mut cfg = boot_config_with_gateway_and_patches();
    crate::plugins::init_at_boot(&cfg);

    // SAFETY: Both addresses point to live executable probe pages held by `env` for this test.
    let typing_fn: extern "C" fn() -> u8 = unsafe { std::mem::transmute(typing_addr) };
    // SAFETY: Same as above.
    let quote_fn: extern "C" fn() -> u8 = unsafe { std::mem::transmute(quote_addr) };
    assert_eq!(typing_fn(), 1, "typing anim patch must be active after init_at_boot");
    assert_eq!(quote_fn(), 1, "loading quote patch must be active after init_at_boot");
    assert!(TYPING_DOTS_ANIM_PATCHED.load(Ordering::Acquire));
    assert!(LOADING_QUOTE_BRANCH_PATCHED.load(Ordering::Acquire));
    assert!(HookCaps(ATTACHED_CAPS.load(Ordering::Acquire)).contains(HookCaps::TYPING_ANIMATION));

    // FakeNitro asking for its 3 shared message caps must not restore either reversible patch.
    ensure_caps(FAKENITRO_BUS_CAPS);
    assert_eq!(typing_fn(), 1, "FakeNitro sync restored typing_dots_anim_patch");
    assert_eq!(quote_fn(), 1, "FakeNitro sync restored loading_quote_branch_patch");
    assert!(TYPING_DOTS_ANIM_PATCHED.load(Ordering::Acquire));
    assert!(LOADING_QUOTE_BRANCH_PATCHED.load(Ordering::Acquire));
    assert!(HookCaps(ATTACHED_CAPS.load(Ordering::Acquire)).contains(HookCaps::TYPING_ANIMATION));

    // Disabling ONLY via `apply_config` must restore both patches and clear `ACTIVE_LOADING_QUOTES`
    // while keeping `ACTIVE_GATEWAY` active.
    cfg.plugins.insert("noTypingAnimation".to_owned(), false);
    cfg.plugins.insert("loadingQuotes".to_owned(), false);
    crate::plugins::apply_config(&cfg);

    assert_eq!(typing_fn(), 0, "apply_config did not restore typing_dots_anim_patch");
    assert_eq!(quote_fn(), 0, "apply_config did not restore loading_quote_branch_patch");
    assert!(!TYPING_DOTS_ANIM_PATCHED.load(Ordering::Acquire));
    assert!(!LOADING_QUOTE_BRANCH_PATCHED.load(Ordering::Acquire));
    assert!(!ACTIVE_LOADING_QUOTES.load(Ordering::Acquire));
    assert!(ACTIVE_GATEWAY.load(Ordering::Acquire), "active gateway plugin must remain active");

    // Re-enabling ONLY via `apply_config` must re-apply both patches.
    cfg.plugins.insert("noTypingAnimation".to_owned(), true);
    cfg.plugins.insert("loadingQuotes".to_owned(), true);
    crate::plugins::apply_config(&cfg);

    assert_eq!(typing_fn(), 1, "apply_config did not re-apply typing_dots_anim_patch");
    assert_eq!(quote_fn(), 1, "apply_config did not re-apply loading_quote_branch_patch");
    assert!(TYPING_DOTS_ANIM_PATCHED.load(Ordering::Acquire));
    assert!(LOADING_QUOTE_BRANCH_PATCHED.load(Ordering::Acquire));
    assert!(ACTIVE_LOADING_QUOTES.load(Ordering::Acquire));
}

#[test]
fn disabling_one_plugin_via_apply_config_clears_only_its_active_flag() {
    let _env = StartupEnv::acquire();

    let mut cfg = PhencordConfig::default();
    cfg.fake_nitro.enabled = false;
    cfg.plugins.insert("relationshipNotifier".to_owned(), true);
    cfg.plugins.insert("silentTyping".to_owned(), true);
    cfg.plugins.insert("noSystemBadge.discordDesktop".to_owned(), true);
    crate::plugins::init_at_boot(&cfg);

    assert!(ACTIVE_GATEWAY.load(Ordering::Acquire));
    assert!(ACTIVE_TYPING.load(Ordering::Acquire));
    assert_eq!(last_sync_active_for_tests(), Some(true));

    cfg.plugins.insert("silentTyping".to_owned(), false);
    cfg.plugins.insert("noSystemBadge.discordDesktop".to_owned(), false);
    crate::plugins::apply_config(&cfg);

    assert!(crate::plugins::is_active("relationshipNotifier"));
    assert!(!crate::plugins::is_active("silentTyping"));
    assert!(ACTIVE_GATEWAY.load(Ordering::Acquire), "ACTIVE_GATEWAY must stay true");
    assert!(!ACTIVE_TYPING.load(Ordering::Acquire), "ACTIVE_TYPING must clear after disable");
    assert_eq!(last_sync_active_for_tests(), Some(false));
}

#[test]
fn fakenitro_apply_config_toggles_message_bus_caps_while_preserving_other_plugins() {
    let _env = StartupEnv::acquire();
    set_hooked_at_boot_for_tests(true);

    let mut cfg = PhencordConfig::default();
    cfg.fake_nitro.enabled = true;
    // `messageLogger` holds `INCOMING_MESSAGE` (not outgoing/edit); `memberCount` holds `GATEWAY`.
    cfg.plugins.insert("messageLogger".to_owned(), true);
    cfg.plugins.insert("memberCount".to_owned(), true);
    crate::plugins::init_at_boot(&cfg);

    // Re-applying with FakeNitro enabled + hooked at boot keeps all three message bus flags.
    crate::plugins::apply_config(&cfg);
    assert!(ACTIVE_OUTGOING.load(Ordering::Acquire), "FakeNitro outgoing cap missing");
    assert!(ACTIVE_EDIT.load(Ordering::Acquire), "FakeNitro edit cap missing");
    assert!(ACTIVE_INCOMING.load(Ordering::Acquire), "FakeNitro/plugin incoming cap missing");
    assert!(ACTIVE_GATEWAY.load(Ordering::Acquire));

    // Disabling FakeNitro clears `ACTIVE_OUTGOING` and `ACTIVE_EDIT`, while `ACTIVE_INCOMING`
    // stays raised because `messageLogger` still requires it.
    cfg.fake_nitro.enabled = false;
    crate::plugins::apply_config(&cfg);
    assert!(!ACTIVE_OUTGOING.load(Ordering::Acquire), "ACTIVE_OUTGOING stayed on after FakeNitro disable");
    assert!(!ACTIVE_EDIT.load(Ordering::Acquire), "ACTIVE_EDIT stayed on after FakeNitro disable");
    assert!(ACTIVE_INCOMING.load(Ordering::Acquire), "messageLogger INCOMING cap was cleared");
    assert!(ACTIVE_GATEWAY.load(Ordering::Acquire), "memberCount GATEWAY cap was cleared");

    // Re-enabling FakeNitro restores `ACTIVE_OUTGOING` and `ACTIVE_EDIT`.
    cfg.fake_nitro.enabled = true;
    crate::plugins::apply_config(&cfg);
    assert!(ACTIVE_OUTGOING.load(Ordering::Acquire), "ACTIVE_OUTGOING was not restored");
    assert!(ACTIVE_EDIT.load(Ordering::Acquire), "ACTIVE_EDIT was not restored");
    assert!(ACTIVE_INCOMING.load(Ordering::Acquire));
    assert!(ACTIVE_GATEWAY.load(Ordering::Acquire));
}

#[test]
fn real_config_changes_never_expose_active_gateway_gap() {
    let _env = StartupEnv::acquire();
    let mut cfg = boot_config_with_gateway_and_patches();
    cfg.fake_nitro.enabled = false;
    crate::plugins::init_at_boot(&cfg);
    assert!(ACTIVE_GATEWAY.load(Ordering::Acquire));

    let stop = Arc::new(AtomicBool::new(false));
    let reader_ready = Arc::new(AtomicBool::new(false));
    let gaps = Arc::new(AtomicUsize::new(0));
    let stop_r = Arc::clone(&stop);
    let ready_r = Arc::clone(&reader_ready);
    let gaps_r = Arc::clone(&gaps);

    let reader = std::thread::spawn(move || {
        ready_r.store(true, Ordering::Release);
        let mut iter = 0u32;
        while !stop_r.load(Ordering::Acquire) {
            if !ACTIVE_GATEWAY.load(Ordering::Acquire)
                || !crate::plugins::has_active_cap(HookCaps::GATEWAY)
                || (iter & 0xf == 0 && !crate::plugins::is_active("memberCount"))
            {
                gaps_r.fetch_add(1, Ordering::Relaxed);
            }
            iter = iter.wrapping_add(1);
            std::hint::spin_loop();
        }
    });
    while !reader_ready.load(Ordering::Acquire) {
        std::thread::yield_now();
    }

    for round in 0..200 {
        let toggle = round % 2 == 0;
        cfg.plugins.insert("silentTyping".to_owned(), toggle);
        cfg.plugins.insert("clearURLs".to_owned(), !toggle);
        cfg.plugins.insert("messageLogger".to_owned(), toggle);
        crate::plugins::apply_config(&cfg);
        // Also interleave a partial FakeNitro bus sync, just like startup.
        ensure_caps(FAKENITRO_BUS_CAPS);
    }
    // Tight partial-sync burst so even a nanosecond clear-then-set gap in `ensure_caps` is
    // deterministically caught by the concurrent reader.
    for _ in 0..25_000 {
        ensure_caps(FAKENITRO_BUS_CAPS);
    }

    stop.store(true, Ordering::Release);
    reader.join().expect("reader thread");
    assert_eq!(
        gaps.load(Ordering::Relaxed),
        0,
        "an already-active gateway plugin was observed as inactive during config updates"
    );
}
