use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use phencord_hook::x64::MidContext;

use super::*;

static SERIAL: Mutex<()> = Mutex::new(());
static VIEWABLE: AtomicBool = AtomicBool::new(false);

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn empty_context() -> MidContext {
    MidContext {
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
        rdx: 0,
        rcx: 0,
        rax: 0,
        rflags: 0,
    }
}

const STATE: u64 = 0x7000;

extern "sysv64" fn fake_can_view(_state: usize, _channel_id: u64) -> bool {
    VIEWABLE.load(Ordering::Acquire)
}

struct FakeChannel {
    bytes: Vec<u64>,
}

impl FakeChannel {
    fn new(kind: u8, guild_id: u64, channel_id: u64) -> Self {
        let mut bytes = vec![0u64; CHANNEL_ENTRY_SIZE / 8];
        bytes[GUILD_TAG_OFFSET / 8] = 1;
        bytes[GUILD_ID_OFFSET / 8] = guild_id;
        bytes[CHANNEL_ID_OFFSET / 8] = channel_id;
        bytes[KIND_OFFSET / 8] = u64::from(kind) << ((KIND_OFFSET % 8) * 8);
        Self { bytes }
    }

    fn address(&self) -> u64 {
        self.bytes.as_ptr() as u64
    }

    fn context(&self) -> MidContext {
        let mut ctx = empty_context();
        ctx.rax = self.address();
        ctx.r12 = STATE;
        ctx
    }
}

fn reset() {
    configure(false, MODE_ALL);
    LISTED.lock().unwrap_or_else(PoisonError::into_inner).take();
    LISTED_COUNT.store(0, Ordering::Release);
    VIEWABLE.store(false, Ordering::Release);
    CAN_VIEW.store(fake_can_view as *const () as usize, Ordering::Release);
}

fn ungated_address() -> u64 {
    UNGATED_CHANNEL.as_ptr() as u64
}

#[test]
fn text_and_voice_kinds_pass_the_all_filter_and_categories_do_not() {
    for kind in [0, 2, 5, 13, 15, 16] {
        assert!(should_reveal(kind, MODE_ALL, || false), "kind {kind}");
    }
    for kind in [1, 3, 4, 10, 11, 12, 19, 20, 255] {
        assert!(!should_reveal(kind, MODE_ALL, || true), "kind {kind}");
    }
}

#[test]
fn voice_modes_only_reveal_voice_and_stage_channels() {
    assert!(should_reveal(2, MODE_VOICE, || false));
    assert!(should_reveal(13, MODE_VOICE, || false));
    assert!(!should_reveal(0, MODE_VOICE, || true));
    assert!(should_reveal(2, MODE_VOICE_OCCUPIED, || true));
    assert!(!should_reveal(2, MODE_VOICE_OCCUPIED, || false));
    assert!(!should_reveal(0, MODE_VOICE_OCCUPIED, || true));
}

#[test]
fn the_stand_in_channel_carries_a_direct_message_kind() {
    assert_eq!(UNGATED_CHANNEL[KIND_OFFSET], KIND_DIRECT_MESSAGE);
    assert_eq!(UNGATED_CHANNEL[KIND_OFFSET + 1], 0);
}

#[test]
fn a_hidden_guild_channel_is_swapped_for_the_stand_in_and_remembered() {
    let _guard = serial();
    reset();
    configure(true, MODE_ALL);
    let channel = FakeChannel::new(0, 10, 20);
    let mut ctx = channel.context();
    entry_gate(&mut ctx);
    assert_eq!(ctx.rax, ungated_address());
    assert!(blocks_selection(20));
    assert!(!blocks_selection(21));
    reset();
}

#[test]
fn a_channel_the_user_can_view_is_left_alone_and_forgotten() {
    let _guard = serial();
    reset();
    configure(true, MODE_ALL);
    let channel = FakeChannel::new(0, 10, 20);
    let mut hidden = channel.context();
    entry_gate(&mut hidden);
    assert!(blocks_selection(20));
    VIEWABLE.store(true, Ordering::Release);
    let mut visible = channel.context();
    entry_gate(&mut visible);
    assert_eq!(visible.rax, channel.address());
    assert!(!blocks_selection(20));
    reset();
}

#[test]
fn nothing_changes_while_the_plugin_is_off() {
    let _guard = serial();
    reset();
    let channel = FakeChannel::new(0, 10, 20);
    let mut ctx = channel.context();
    entry_gate(&mut ctx);
    assert_eq!(ctx.rax, channel.address());
    assert!(!blocks_selection(20));
}

#[test]
fn the_voice_filters_decide_which_kinds_are_listed() {
    let _guard = serial();
    reset();
    configure(true, MODE_VOICE_OCCUPIED);
    let voice = FakeChannel::new(2, 10, 20);
    let mut ctx = voice.context();
    entry_gate(&mut ctx);
    assert_eq!(ctx.rax, voice.address());
    configure(true, MODE_VOICE);
    let mut ctx = voice.context();
    entry_gate(&mut ctx);
    assert_eq!(ctx.rax, ungated_address());
    let text = FakeChannel::new(0, 10, 21);
    let mut ctx = text.context();
    entry_gate(&mut ctx);
    assert_eq!(ctx.rax, text.address());
    reset();
}

#[test]
fn unreadable_or_incomplete_channels_are_left_alone() {
    let _guard = serial();
    reset();
    configure(true, MODE_ALL);
    let mut ctx = empty_context();
    entry_gate(&mut ctx);
    assert_eq!(ctx.rax, 0);
    ctx.rax = 0x10;
    ctx.r12 = STATE;
    entry_gate(&mut ctx);
    assert_eq!(ctx.rax, 0x10);
    let mut dm = FakeChannel::new(0, 0, 20);
    dm.bytes[GUILD_TAG_OFFSET / 8] = 0;
    let mut ctx = dm.context();
    entry_gate(&mut ctx);
    assert_eq!(ctx.rax, dm.address());
    let no_guild_id = FakeChannel::new(0, 0, 20);
    let mut ctx = no_guild_id.context();
    entry_gate(&mut ctx);
    assert_eq!(ctx.rax, no_guild_id.address());
    let category = FakeChannel::new(4, 10, 22);
    let mut ctx = category.context();
    entry_gate(&mut ctx);
    assert_eq!(ctx.rax, category.address());
    reset();
}

#[test]
fn a_missing_permission_function_changes_nothing() {
    let _guard = serial();
    reset();
    configure(true, MODE_ALL);
    CAN_VIEW.store(0, Ordering::Release);
    let channel = FakeChannel::new(0, 10, 20);
    let mut ctx = channel.context();
    entry_gate(&mut ctx);
    assert_eq!(ctx.rax, channel.address());
    assert!(!blocks_selection(20));
    reset();
}
