use std::sync::atomic::Ordering;
use std::sync::{MutexGuard, PoisonError};

use phencord_common::PhencordConfig;
use phencord_hook::x64::MidContext;
use phencord_sigscan::GATEWAY_EVENT_CLIENT_SLOT;

use crate::plugins::api::HookCaps;

use super::gateway::gateway_event_hook;
use super::{ACTIVE_ACCOUNTS, ACTIVE_GATEWAY};

#[repr(C)]
struct FakeFrame {
    ctx: MidContext,
    red_zone: [u8; 128],
    host_stack: [u64; 8],
}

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
        Self { _lock: lock }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        super::set_active_caps(HookCaps::NONE);
        ACTIVE_ACCOUNTS.store(false, Ordering::Release);
        crate::plugins::apply_config(&PhencordConfig::default());
        crate::plugins::reset_for_tests();
    }
}

fn fire(client: u64, event: &str, payload: &str) -> u64 {
    let mut frame = FakeFrame {
        ctx: MidContext {
            r15: 0,
            r14: event.len() as u64,
            r13: event.as_ptr() as u64,
            r12: 0,
            r11: 0,
            r10: 0,
            r9: 0,
            r8: 0,
            rdi: 0,
            rsi: 0,
            rbp: 0,
            rbx: 3,
            rdx: payload.len() as u64,
            rcx: 0,
            rax: payload.as_ptr() as u64,
            rflags: 0,
        },
        red_zone: [0; 128],
        host_stack: [0; 8],
    };
    frame.host_stack[(GATEWAY_EVENT_CLIENT_SLOT / 8) as usize] = client;
    assert_eq!(
        frame.ctx.rsp(),
        std::ptr::addr_of!(frame.host_stack) as u64
    );
    gateway_event_hook(&mut frame.ctx);
    frame.ctx.rbx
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
