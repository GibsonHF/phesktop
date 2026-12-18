use std::sync::atomic::Ordering;

use phencord_hook::x64::MidContext;

use super::{lift_manage_flag, manage_flag_hook, set_wanted, stack_disp, MANAGE_FLAG_DISP};

#[repr(C)]
struct FakeFrame {
    ctx: MidContext,
    red_zone: [u8; 128],
    host_stack: [u8; 0x100],
}

fn frame(rbx: u64, flag_at: usize, flag: u8) -> FakeFrame {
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
            rbx,
            rdx: 0,
            rcx: 0,
            rax: 0,
            rflags: 0,
        },
        red_zone: [0; 128],
        host_stack: [0; 0x100],
    };
    frame.host_stack[flag_at] = flag;
    frame
}

#[test]
fn manage_flag_is_lifted_only_for_paused_guilds_that_lack_it() {
    let mut flag = 0u8;
    assert!(!lift_manage_flag(false, &mut flag));
    assert_eq!(flag, 0);
    assert!(lift_manage_flag(true, &mut flag));
    assert_eq!(flag, 1);
    assert!(!lift_manage_flag(true, &mut flag));
    assert_eq!(flag, 1);
}

#[test]
fn site_must_be_a_rsp_relative_mov_bpl() {
    assert_eq!(stack_disp(&[0x40, 0x8a, 0x6c, 0x24, 0x74]), Some(0x74));
    assert_eq!(stack_disp(&[0x40, 0x8a, 0x6c, 0x24, 0x00]), None);
    assert_eq!(stack_disp(&[0x40, 0x8a, 0x6c, 0x24, 0x90]), None);
    assert_eq!(stack_disp(&[0x40, 0x8a, 0x6d, 0x24, 0x74]), None);
    assert_eq!(stack_disp(&[0x40, 0x8a, 0x6c, 0x24]), None);
}

#[test]
fn hook_writes_the_flag_slot_only_while_wanted() {
    MANAGE_FLAG_DISP.store(0x20, Ordering::Release);
    let mut idle = frame(1, 0x20, 0);
    set_wanted(false);
    manage_flag_hook(&mut idle.ctx);
    assert_eq!(idle.host_stack[0x20], 0);

    set_wanted(true);
    let mut unpaused = frame(0xffff_ffff_0000_0000, 0x20, 0);
    manage_flag_hook(&mut unpaused.ctx);
    assert_eq!(unpaused.host_stack[0x20], 0);

    let mut paused = frame(0xffff_ffff_0000_0001, 0x20, 0);
    manage_flag_hook(&mut paused.ctx);
    assert_eq!(paused.host_stack[0x20], 1);
    assert_eq!(paused.host_stack[0x21], 0);

    MANAGE_FLAG_DISP.store(0, Ordering::Release);
    let mut unset = frame(1, 0x20, 0);
    manage_flag_hook(&mut unset.ctx);
    assert_eq!(unset.host_stack[0x20], 0);
    set_wanted(false);
}
