//! The Gateway observer for incoming plugins: it is attached for them and reads only the `READY`
//! account, against a fake trampoline.

use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::sync::{MutexGuard, PoisonError};

use phencord_common::PhencordConfig;

use crate::plugins::api::HookCaps;

use super::install::{ensure_caps, hooks_for};
use super::gateway::{detour_gateway_dispatch, ready_account};
use super::{ACTIVE_ACCOUNTS, ACTIVE_GATEWAY, ORIG_GATEWAY_DISPATCH};

thread_local! {
    static FORWARDED: Cell<u32> = const { Cell::new(0) };
}

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn fake_dispatch(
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
    FORWARDED.with(|n| n.set(n.get() + 1));
}

/// Holds the lock of every test that changes plugin and account state, and resets both ways.
struct Env {
    _lock: MutexGuard<'static, ()>,
}

impl Env {
    fn acquire() -> Self {
        let lock = crate::plugins::api::THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        crate::plugins::reset_for_tests();
        Self { _lock: lock }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        ORIG_GATEWAY_DISPATCH.store(0, Ordering::Release);
        super::set_active_caps(HookCaps::NONE);
        ACTIVE_ACCOUNTS.store(false, Ordering::Release);
        crate::plugins::apply_config(&PhencordConfig::default());
        crate::plugins::reset_for_tests();
    }
}

/// Shows the `READY` of `account` on `connection` to the Gateway observer as Discord would, with
/// the flags `ensure_caps` raises for the plugins that are on. The caller holds the plugin test lock.
pub fn observe_ready_for_tests(connection: usize, account: u64) {
    let gateway_plugins = crate::plugins::has_active_cap(HookCaps::GATEWAY);
    ensure_caps(if gateway_plugins {
        HookCaps::GATEWAY
    } else {
        HookCaps::NONE
    });
    ORIG_GATEWAY_DISPATCH.store(fake_dispatch as *const () as usize, Ordering::Release);
    deliver(connection, "READY", &format!(r#"{{"user":{{"id":"{account}"}}}}"#));
    ORIG_GATEWAY_DISPATCH.store(0, Ordering::Release);
    super::set_active_caps(HookCaps::NONE);
    ACTIVE_ACCOUNTS.store(false, Ordering::Release);
}

fn deliver(state: usize, event: &str, payload: &str) {
    // SAFETY: `ORIG_GATEWAY_DISPATCH` holds `fake_dispatch`; the slices live across the call.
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

#[test]
fn incoming_plugins_get_the_gateway_observer_but_fakenitro_alone_does_not() {
    let _env = Env::acquire();
    let fakenitro = HookCaps::OUTGOING_MESSAGE
        .union(HookCaps::EDIT_MESSAGE)
        .union(HookCaps::INCOMING_MESSAGE);
    assert!(!hooks_for(fakenitro, false).contains(HookCaps::GATEWAY));
    assert!(hooks_for(HookCaps::INCOMING_MESSAGE, true).contains(HookCaps::GATEWAY));

    // `FakeNitro` asks for the message hooks while no native plugin is on: no account is needed.
    ensure_caps(fakenitro);
    assert!(!ACTIVE_ACCOUNTS.load(Ordering::Acquire));

    let mut cfg = PhencordConfig::default();
    cfg.fake_nitro.enabled = crate::plugins::fakenitro::was_hooked_at_boot();
    crate::plugins::init_at_boot(&cfg);
    cfg.plugins.insert("messageLatency".to_owned(), true);
    crate::plugins::apply_config(&cfg);
    ensure_caps(fakenitro);
    assert!(ACTIVE_ACCOUNTS.load(Ordering::Acquire));
    assert!(!ACTIVE_GATEWAY.load(Ordering::Acquire), "no gateway plugin is on");
}

#[test]
fn gateway_observer_keeps_only_ready_accounts_while_only_incoming_plugins_are_on() {
    let _env = Env::acquire();
    ORIG_GATEWAY_DISPATCH.store(fake_dispatch as *const () as usize, Ordering::Release);
    FORWARDED.with(|n| n.set(0));
    ACTIVE_GATEWAY.store(false, Ordering::Release);
    ACTIVE_ACCOUNTS.store(false, Ordering::Release);

    // Nothing is read while no incoming plugin is on.
    deliver(0x10, "READY", r#"{"user":{"id":"41"}}"#);
    assert!(crate::plugins::signed_in_accounts().is_empty());

    ACTIVE_ACCOUNTS.store(true, Ordering::Release);
    deliver(0x10, "MESSAGE_CREATE", r#"{"user":{"id":"99"},"author":{"id":"99"}}"#);
    deliver(0x10, "READY_SUPPLEMENTAL", r#"{"user":{"id":"98"}}"#);
    assert!(crate::plugins::signed_in_accounts().is_empty());

    deliver(
        0x10,
        "READY",
        r#"{"v":9,"user":{"id":"42","username":"me"},"guilds":[{"id":"1","members":[{"user":{"id":"7"}}]}]}"#,
    );
    assert_eq!(crate::plugins::signed_in_accounts(), [42]);
    assert_eq!(crate::plugins::api::current_user_id(), Some(42));

    // A second account on its own connection is own too; the first `READY` stays the default.
    deliver(0x20, "READY", r#"{"user":{"id":"43"}}"#);
    let mut accounts = crate::plugins::signed_in_accounts();
    accounts.sort_unstable();
    assert_eq!(accounts, [42, 43]);
    assert_eq!(crate::plugins::api::current_user_id(), Some(42));

    // Discord's own observers always run.
    assert_eq!(FORWARDED.with(Cell::get), 5);
}

#[test]
fn gateway_observer_skips_a_ready_over_16_mib() {
    let _env = Env::acquire();
    ORIG_GATEWAY_DISPATCH.store(fake_dispatch as *const () as usize, Ordering::Release);
    FORWARDED.with(|n| n.set(0));
    ACTIVE_GATEWAY.store(false, Ordering::Release);
    ACTIVE_ACCOUNTS.store(true, Ordering::Release);
    let pad = "x".repeat(16 * 1024 * 1024);
    deliver(0x10, "READY", &format!(r#"{{"user":{{"id":"42"}},"pad":"{pad}"}}"#));
    assert!(crate::plugins::signed_in_accounts().is_empty());
    assert_eq!(FORWARDED.with(Cell::get), 1, "Discord's own observers still run");
}

#[test]
fn ready_account_reads_the_user_id_and_nothing_else() {
    assert_eq!(ready_account(br#"{"user":{"id":"42"},"users":[{"id":"7"}]}"#), Some(42));
    assert_eq!(ready_account(br#"{"guilds":[],"user":{"id":42}}"#), Some(42));
    assert_eq!(ready_account(br#"{"user":{"id":"0"}}"#), None);
    assert_eq!(ready_account(br#"{"users":[{"id":"7"}]}"#), None);
    assert_eq!(ready_account(br#"{"user":{"id":"42"}"#), None);
}
