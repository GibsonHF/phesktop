use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use super::*;

static SEEN: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];
static SEEN_SCALE: AtomicU32 = AtomicU32::new(0);

unsafe extern "C-unwind" fn recording_msg_builder(
    out: *mut u8,
    target: *const u8,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
    scale: f32,
) -> *mut u8 {
    let args = [out as usize, target as usize, a3, a4, a5, a6];
    for (slot, value) in SEEN.iter().zip(args) {
        slot.store(value, Ordering::SeqCst);
    }
    SEEN_SCALE.store(scale.to_bits(), Ordering::SeqCst);
    out
}

#[test]
fn linux_msg_menu_detour_forwards_full_width_register_arguments() {
    ORIG_MSG_MENU_ITEMS.store(
        recording_msg_builder as *const () as usize,
        Ordering::Release,
    );
    let wide = [
        0x7fff_dead_be00usize,
        0x5555_7000_0020,
        0x7ffe_1234_5678,
        0x7ffe_8765_4320,
        0x5555_795e_5070,
        0x7ffe_c04d_2120,
    ];
    // SAFETY: `target` is below the capture threshold, so the detour only forwards.
    let ret = unsafe {
        let detour: unsafe extern "C-unwind" fn(
            *mut u8,
            *const u8,
            usize,
            usize,
            usize,
            usize,
            f32,
        ) -> *mut u8 = std::mem::transmute(msg_menu_items_detour as *const ());
        detour(
            wide[0] as *mut u8,
            0x8 as *const u8,
            wide[2],
            wide[3],
            wide[4],
            wide[5],
            1.5,
        )
    };
    ORIG_MSG_MENU_ITEMS.store(0, Ordering::Release);
    assert_eq!(ret as usize, wide[0]);
    assert_eq!(SEEN[0].load(Ordering::SeqCst), wide[0]);
    assert_eq!(SEEN[1].load(Ordering::SeqCst), 0x8);
    for idx in 2..6 {
        assert_eq!(SEEN[idx].load(Ordering::SeqCst), wide[idx]);
    }
    assert_eq!(f32::from_bits(SEEN_SCALE.load(Ordering::SeqCst)), 1.5);
}

static CHANNEL_SEEN: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];

unsafe extern "C-unwind" fn recording_channel_builder(
    out: *mut u8,
    channel_id: u64,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> *mut u8 {
    let args = [out as usize, channel_id as usize, a3, a4, a5, a6];
    for (slot, value) in CHANNEL_SEEN.iter().zip(args) {
        slot.store(value, Ordering::SeqCst);
    }
    out
}

#[test]
fn linux_channel_menu_detour_forwards_every_register_argument() {
    ORIG_CHANNEL_MENU_ITEMS.store(
        recording_channel_builder as *const () as usize,
        Ordering::Release,
    );
    let wide = [
        0x7fff_dead_be00usize,
        0x1234_5678_9abc,
        1,
        0x5555_7000_0020,
        0x7ffe_8765_4320,
        0x7ffe_c04d_2120,
    ];
    // SAFETY: the recording builder stands in for the trampoline and reads no pointers.
    let ret = unsafe {
        let detour: unsafe extern "C-unwind" fn(*mut u8, u64, usize, usize, usize, usize) -> *mut u8 =
            std::mem::transmute(channel_menu_items_detour as *const ());
        detour(wide[0] as *mut u8, wide[1] as u64, wide[2], wide[3], wide[4], wide[5])
    };
    ORIG_CHANNEL_MENU_ITEMS.store(0, Ordering::Release);
    assert_eq!(ret as usize, wide[0]);
    assert_eq!(CHANNEL_SEEN.each_ref().map(|slot| slot.load(Ordering::SeqCst)), wide);
}
