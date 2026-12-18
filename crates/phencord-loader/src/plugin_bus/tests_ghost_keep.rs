use std::sync::atomic::Ordering;
use std::sync::{MutexGuard, PoisonError};

use phencord_hook::x64::MidContext;

use super::{
    clear, ghost_alive_hook, ghost_animate_gate_hook, keep, know, replace, unkeep,
    ROW_ID_OFFSET,
};

const ROW_MESSAGE_ID_OFFSET: usize = 0x808;

fn lock() -> MutexGuard<'static, ()> {
    let guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    ROW_ID_OFFSET.store(ROW_MESSAGE_ID_OFFSET, Ordering::Release);
    guard
}

struct FakeRow(Vec<u64>);

impl FakeRow {
    fn with_id(id: u64) -> Self {
        let mut words = vec![1u64; ROW_MESSAGE_ID_OFFSET / 8 + 1];
        words[ROW_MESSAGE_ID_OFFSET / 8] = id;
        Self(words)
    }
}

fn context(ghost: &mut [u64; 6], secs: u64, nanos: u32) -> MidContext {
    MidContext {
        r15: 0,
        r14: 0,
        r13: 0,
        r12: 0,
        r11: 0,
        r10: 0,
        r9: 0,
        r8: 0,
        rdi: ghost.as_mut_ptr() as u64,
        rsi: secs,
        rbp: 0,
        rbx: 0,
        rdx: u64::from(nanos),
        rcx: 0,
        rax: 0,
        rflags: 0,
    }
}

fn ghost_of(row: &FakeRow) -> [u64; 6] {
    [100, 7, row.0.as_ptr() as u64, 0, 0, 0]
}

#[test]
fn kept_ghosts_are_restamped_to_now() {
    let _guard = lock();
    let row = FakeRow::with_id(1_234_567_890_123_456_789);
    let mut ghost = ghost_of(&row);
    replace([1_234_567_890_123_456_789], []);

    let mut ctx = context(&mut ghost, 5000, 42);
    ghost_alive_hook(&mut ctx);

    assert_eq!(ghost[0], 5000);
    assert_eq!(ghost[1] as u32, 42);
    assert_eq!(ghost[1] >> 32, 0);
    clear();
}

#[test]
fn other_ghosts_keep_their_timestamp() {
    let _guard = lock();
    let row = FakeRow::with_id(99);
    let mut ghost = ghost_of(&row);
    keep(100);

    let mut ctx = context(&mut ghost, 5000, 42);
    ghost_alive_hook(&mut ctx);

    assert_eq!((ghost[0], ghost[1]), (100, 7));
    clear();
}

#[test]
fn unkept_ghosts_keep_their_timestamp() {
    let _guard = lock();
    let row = FakeRow::with_id(99);
    let mut ghost = ghost_of(&row);
    keep(99);
    unkeep(99);

    let mut ctx = context(&mut ghost, 5000, 42);
    ghost_alive_hook(&mut ctx);

    assert_eq!((ghost[0], ghost[1]), (100, 7));
    clear();
}

#[test]
fn rows_are_not_read_before_the_id_offset_is_located() {
    let _guard = lock();
    let row = FakeRow::with_id(77);
    let mut ghost = ghost_of(&row);
    keep(77);
    ROW_ID_OFFSET.store(0, Ordering::Release);
    let mut ctx = context(&mut ghost, 5000, 42);
    ghost_alive_hook(&mut ctx);
    assert_eq!((ghost[0], ghost[1]), (100, 7));
    ROW_ID_OFFSET.store(ROW_MESSAGE_ID_OFFSET, Ordering::Release);
    clear();
}

#[test]
fn null_or_misaligned_rows_are_ignored() {
    let _guard = lock();
    keep(1);
    let mut ghost = [100, 7, 0, 0, 0, 0];
    let mut ctx = context(&mut ghost, 5000, 42);
    ghost_alive_hook(&mut ctx);
    ghost[2] = 0x20003;
    let mut ctx = context(&mut ghost, 5000, 42);
    ghost_alive_hook(&mut ctx);
    assert_eq!((ghost[0], ghost[1]), (100, 7));
    clear();
}

fn fire(ghost: &mut [u64; 6], secs: u64) -> bool {
    ghost[0] = 1;
    let mut ctx = context(ghost, secs, 0);
    ghost_alive_hook(&mut ctx);
    ghost[0] == secs
}

#[test]
fn known_ghosts_stay_for_the_grace_window_only() {
    let _guard = lock();
    let row = FakeRow::with_id(555);
    let mut ghost = ghost_of(&row);
    replace([], [555]);

    assert!(fire(&mut ghost, 1000));
    assert!(fire(&mut ghost, 1004));
    assert!(!fire(&mut ghost, 1006));
    assert!(!fire(&mut ghost, 1007));
    clear();
}

#[test]
fn confirmation_after_grace_start_keeps_the_ghost_for_good() {
    let _guard = lock();
    let row = FakeRow::with_id(777);
    let mut ghost = ghost_of(&row);
    replace([], [777]);

    assert!(fire(&mut ghost, 2000));
    keep(777);
    assert!(fire(&mut ghost, 2100));
    clear();
}

#[test]
fn unknown_ghosts_are_never_restamped() {
    let _guard = lock();
    let row = FakeRow::with_id(888);
    let mut ghost = ghost_of(&row);
    replace([], [1]);
    know(2);

    assert!(!fire(&mut ghost, 3000));
    clear();
}

fn gate_context(state: &mut [u64; 16], animate: u64) -> MidContext {
    let mut ctx = context(&mut [0; 6], 0, 0);
    ctx.rax = state.as_mut_ptr() as u64;
    ctx.rbx = 0x1234_5600 | animate;
    ctx
}

fn state_holding(ghosts: &[[u64; 6]]) -> [u64; 16] {
    let mut state = [0u64; 16];
    state[0x58 / 8] = ghosts.as_ptr() as u64;
    state[0x60 / 8] = ghosts.len() as u64;
    state
}

#[test]
fn clear_is_skipped_only_when_animate_is_off_and_a_kept_ghost_is_listed() {
    let _guard = lock();
    let kept_row = FakeRow::with_id(4242);
    let other_row = FakeRow::with_id(4243);
    let ghosts = [ghost_of(&other_row), ghost_of(&kept_row)];
    let mut state = state_holding(&ghosts);
    replace([4242], []);

    let mut ctx = gate_context(&mut state, 0);
    ghost_animate_gate_hook(&mut ctx);
    assert_eq!(ctx.rbx, 0x1234_5601);

    let mut ctx = gate_context(&mut state, 1);
    ghost_animate_gate_hook(&mut ctx);
    assert_eq!(ctx.rbx, 0x1234_5601);

    replace([1], []);
    let mut ctx = gate_context(&mut state, 0);
    ghost_animate_gate_hook(&mut ctx);
    assert_eq!(ctx.rbx, 0x1234_5600);
    clear();
}

#[test]
fn clear_is_not_skipped_for_an_empty_ghost_list() {
    let _guard = lock();
    let mut state = state_holding(&[]);
    keep(4242);
    let mut ctx = gate_context(&mut state, 0);
    ghost_animate_gate_hook(&mut ctx);
    assert_eq!(ctx.rbx, 0x1234_5600);
    clear();
}
