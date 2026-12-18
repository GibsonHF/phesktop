use std::sync::atomic::Ordering;
use std::sync::{MutexGuard, PoisonError};

use phencord_common::PhencordConfig;
use phencord_hook::x64::MidContext;
use phencord_sigscan::{EventReg, GatewayEventLayout};

use crate::plugins::api::HookCaps;

use super::gateway::{gateway_event_hook, GATEWAY_EVENT_LAYOUT};
use super::{ACTIVE_ACCOUNTS, ACTIVE_GATEWAY};

#[repr(C)]
struct FakeFrame {
    ctx: MidContext,
    red_zone: [u8; 128],
    host_stack: [u64; 8],
}

const OLD_LAYOUT: GatewayEventLayout = GatewayEventLayout {
    name_ptr: EventReg::R13,
    name_len: EventReg::R14,
    observer_count: EventReg::Rbx,
    client_slot: 0x18,
};

const NEW_LAYOUT: GatewayEventLayout = GatewayEventLayout {
    name_ptr: EventReg::Rbx,
    name_len: EventReg::R13,
    observer_count: EventReg::R14,
    client_slot: 0x10,
};

struct Env {
    _lock: MutexGuard<'static, ()>,
}

impl Env {
    fn acquire() -> Self {
        let lock = crate::plugins::api::THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        crate::plugins::reset_for_tests();
        ACTIVE_GATEWAY.store(false, Ordering::Release);
        ACTIVE_ACCOUNTS.store(true, Ordering::Release);
        set_layout(Some(OLD_LAYOUT));
        Self { _lock: lock }
    }
}

fn set_layout(layout: Option<GatewayEventLayout>) {
    *GATEWAY_EVENT_LAYOUT
        .write()
        .unwrap_or_else(PoisonError::into_inner) = layout;
}

impl Drop for Env {
    fn drop(&mut self) {
        set_layout(None);
        super::set_active_caps(HookCaps::NONE);
        ACTIVE_ACCOUNTS.store(false, Ordering::Release);
        crate::plugins::apply_config(&PhencordConfig::default());
        crate::plugins::reset_for_tests();
    }
}

fn fire(client: u64, event: &str, payload: &str) -> u64 {
    fire_with(&OLD_LAYOUT, client, event, payload).rbx
}

fn fire_with(layout: &GatewayEventLayout, client: u64, event: &str, payload: &str) -> MidContext {
    let mut frame = FakeFrame {
        ctx: MidContext {
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            r11: 0,
            r10: 0,
            r9: 0,
            r8: 0,
            rdi: 0,
            rsi: 0,
            rbp: 0,
            rbx: 0,
            rdx: payload.len() as u64,
            rcx: 0,
            rax: payload.as_ptr() as u64,
            rflags: 0,
        },
        red_zone: [0; 128],
        host_stack: [0; 8],
    };
    for (reg, value) in [
        (layout.name_ptr, event.as_ptr() as u64),
        (layout.name_len, event.len() as u64),
        (layout.observer_count, 3),
    ] {
        match reg {
            EventReg::Rbx => frame.ctx.rbx = value,
            EventReg::R12 => frame.ctx.r12 = value,
            EventReg::R13 => frame.ctx.r13 = value,
            EventReg::R14 => frame.ctx.r14 = value,
            EventReg::R15 => frame.ctx.r15 = value,
        }
    }
    frame.host_stack[(layout.client_slot / 8) as usize] = client;
    assert_eq!(
        frame.ctx.rsp(),
        std::ptr::addr_of!(frame.host_stack) as u64
    );
    gateway_event_hook(&mut frame.ctx);
    frame.ctx
}

#[test]
fn mid_hook_reads_the_account_per_client_and_leaves_the_observer_count_alone() {
    let _env = Env::acquire();

    assert_eq!(fire(0xa0, "READY", r#"{"user":{"id":"51"}}"#), 3);
    assert_eq!(fire(0xb0, "READY", r#"{"user":{"id":"52"}}"#), 3);
    assert_eq!(fire(0xa0, "TYPING_START", r#"{"user_id":"9"}"#), 3);

    let mut accounts = crate::plugins::signed_in_accounts();
    accounts.sort_unstable();
    assert_eq!(accounts, [51, 52]);
}

#[test]
fn mid_hook_ignores_empty_payloads() {
    let _env = Env::acquire();
    assert_eq!(fire(0xa0, "READY", ""), 3);
    assert!(crate::plugins::signed_in_accounts().is_empty());
}

#[test]
fn mid_hook_follows_the_registers_and_client_slot_of_the_layout() {
    let _env = Env::acquire();
    set_layout(Some(NEW_LAYOUT));

    let ctx = fire_with(&NEW_LAYOUT, 0xc0, "READY", r#"{"user":{"id":"61"}}"#);
    assert_eq!(ctx.r14, 3);
    assert_eq!(crate::plugins::signed_in_accounts(), [61]);
}

#[test]
fn mid_hook_does_nothing_without_a_layout() {
    let _env = Env::acquire();
    set_layout(None);

    fire_with(&OLD_LAYOUT, 0xa0, "READY", r#"{"user":{"id":"51"}}"#);
    assert!(crate::plugins::signed_in_accounts().is_empty());
}
