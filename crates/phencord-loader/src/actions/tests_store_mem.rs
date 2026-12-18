use super::store_addrs::ResolvedStoreActions;
use super::store_mem::{
    index_map, is_plausible_ptr, is_plausible_range, raw_table, read_bytes, read_u64, scan_raw_table,
    Snap,
};
use super::store_read::read_user;

#[repr(C, align(16))]
struct Aligned<const N: usize>([u8; N]);

fn table_header(ctrl: usize, mask: usize, items: usize) -> [usize; 4] {
    [ctrl, mask, mask + 1, items]
}

fn ctrl_block(buckets: usize, full: &[usize]) -> Aligned<64> {
    let mut block = Aligned([0xFFu8; 64]);
    for &i in full {
        block.0[i] = 0x11;
    }
    if buckets >= 16 {
        for i in 0..16 {
            block.0[buckets + i] = block.0[i];
        }
    } else {
        for i in 0..buckets {
            block.0[16 + i] = block.0[i];
        }
    }
    block
}

#[test]
fn plausible_pointer_checks_reject_null_low_kernel_and_misaligned() {
    assert!(!is_plausible_ptr(0, 8));
    assert!(!is_plausible_ptr(0x8000, 8));
    assert!(!is_plausible_ptr(0xffff_8000_0000_0000, 8));
    assert!(!is_plausible_ptr(0x7fff_0000_0001, 8));
    assert!(is_plausible_ptr(0x7fff_0000_0000, 8));
    assert!(is_plausible_ptr(0x7fff_0000_0001, 1));
    assert!(!is_plausible_range(0x7fff_ffff_f000, 0x2000));
    assert!(!is_plausible_range(0x20000, 0));
    assert!(is_plausible_range(0x20000, 8));
}

#[test]
fn read_helpers_copy_valid_memory_and_refuse_bad_ranges() {
    let data = [0x11223344_55667788u64, 7];
    let addr = data.as_ptr() as usize;
    assert_eq!(read_u64(addr), Some(0x11223344_55667788));
    assert_eq!(read_bytes(addr, 16).map(|b| b.len()), Some(16));
    assert_eq!(read_u64(0), None);
    assert_eq!(read_u64(usize::MAX - 3), None);
    assert_eq!(read_bytes(addr, 0), None);
}

#[cfg(target_os = "linux")]
#[test]
fn read_helpers_return_none_for_unreadable_mapping_instead_of_faulting() {
    // SAFETY: anonymous PROT_NONE mapping owned by this test and unmapped before returning.
    unsafe {
        let page = libc::mmap(
            std::ptr::null_mut(),
            4096,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        );
        assert_ne!(page, libc::MAP_FAILED);
        assert_eq!(read_u64(page as usize), None);
        assert_eq!(read_bytes(page as usize, 64), None);
        libc::munmap(page, 4096);
    }
}

#[test]
fn snap_returns_zero_out_of_range_and_decodes_option_tags_by_low_byte() {
    let mut raw = vec![0u8; 0x20];
    raw[0] = 1;
    raw[1] = 0xAA;
    raw[8..16].copy_from_slice(&42u64.to_le_bytes());
    raw[0x10] = 0;
    raw[0x18..0x20].copy_from_slice(&9u64.to_le_bytes());
    let snap = Snap(&raw);
    assert_eq!(snap.option_u64(0), Some(42));
    assert_eq!(snap.option_u64(0x10), None);
    assert_eq!(snap.u64(0x1C), 0);
    assert_eq!(snap.u32(0x1E), 0);
    assert_eq!(snap.u8(0x40), 0);
    assert_eq!(snap.arc_str(0x100), None);
}

#[test]
fn raw_table_accepts_consistent_table_and_visits_occupied_buckets() {
    let ctrl = ctrl_block(8, &[1, 5]);
    let header = table_header(ctrl.0.as_ptr() as usize, 7, 2);
    let tab = header.as_ptr() as usize;
    let view = raw_table(tab).expect("consistent table");
    assert_eq!(view.items, 2);
    assert_eq!(view.buckets, 8);
    let mut visited = Vec::new();
    scan_raw_table(tab, 0x20, |b| visited.push(view.ctrl - b));
    assert_eq!(visited, vec![2 * 0x20, 6 * 0x20]);
}

#[test]
fn raw_table_rejects_item_count_mirror_mask_and_pointer_mismatches() {
    let ctrl = ctrl_block(8, &[1, 5]);
    let base = ctrl.0.as_ptr() as usize;
    for bad in [
        table_header(base, 7, 3),
        table_header(base, 7, 0),
        table_header(base, 6, 2),
        table_header(base, 2, 1),
        table_header(base, (1 << 19) - 1, 2),
        table_header(base + 1, 7, 2),
        table_header(0x40, 7, 2),
        table_header(base, 7, 9),
    ] {
        assert!(raw_table(bad.as_ptr() as usize).is_none(), "{bad:x?}");
    }
    let mut broken = ctrl_block(8, &[1, 5]);
    broken.0[16 + 1] = 0x22;
    let header = table_header(broken.0.as_ptr() as usize, 7, 2);
    assert!(raw_table(header.as_ptr() as usize).is_none());
}

#[test]
fn index_map_validates_header_and_entry_ownership() {
    let ctrl = ctrl_block(8, &[0, 1, 2]);
    let entries = vec![0u8; 3 * 0x90];
    let make = |len: usize, cap: usize, items: usize| -> [usize; 7] {
        [cap, entries.as_ptr() as usize, len, ctrl.0.as_ptr() as usize, 7, 5, items]
    };
    let good = make(3, 4, 3);
    let view = index_map(good.as_ptr() as usize, 8).expect("valid map");
    let start = entries.as_ptr() as usize;
    assert!(view.owns_entry(start, 0x90));
    assert!(view.owns_entry(start + 2 * 0x90, 0x90));
    assert!(!view.owns_entry(start + 3 * 0x90, 0x90));
    assert!(!view.owns_entry(start + 8, 0x90));
    assert!(!view.owns_entry(start - 0x90, 0x90));
    assert!(!view.owns_entry(0, 0x90));

    for bad in [make(0, 4, 0), make(5, 4, 3), make(3, 4, 4), {
        let mut m = make(3, 4, 3);
        m[1] = 0x10;
        m
    }] {
        assert!(index_map(bad.as_ptr() as usize, 8).is_none(), "{bad:x?}");
    }
}

#[test]
fn index_map_reads_header_at_entries_offset() {
    let ctrl = ctrl_block(8, &[0, 1, 2]);
    let entries = vec![0u8; 3 * 0x90];
    let mut map = vec![0usize; 4];
    map.extend([4, entries.as_ptr() as usize, 3, ctrl.0.as_ptr() as usize, 7, 5, 3]);
    let base = map.as_ptr() as usize;
    let view = index_map(base, 0x28).expect("shifted map");
    assert!(view.owns_entry(entries.as_ptr() as usize, 0x90));
    assert!(index_map(base, 8).is_none());
    assert!(index_map(base, 0).is_none());
}

extern "C" fn fake_user_get(map: usize, key: *const u64) -> usize {
    // SAFETY: `map` is the fake `ChannelMap` built by the test and `key` points at a live `u64`.
    unsafe {
        let entries = *((map + 0x28) as *const usize);
        let len = *((map + 0x30) as *const usize);
        let key = *key;
        (0..len)
            .map(|i| entries + i * 0x90)
            .find(|&e| *((e + 0x28) as *const u64) == key)
            .unwrap_or(0)
    }
}

#[test]
fn read_user_follows_the_entries_offset_of_the_resolved_channel_map_layout() {
    let ctrl = ctrl_block(8, &[0, 1, 2]);
    let mut entries = vec![0u8; 3 * 0x90];
    for (i, id) in [11u64, 22, 33].into_iter().enumerate() {
        entries[i * 0x90 + 0x28..i * 0x90 + 0x30].copy_from_slice(&id.to_le_bytes());
    }
    let mut state = vec![0usize; 4];
    state.extend([4, entries.as_ptr() as usize, 3, ctrl.0.as_ptr() as usize, 7, 5, 3]);
    let addrs = ResolvedStoreActions {
        users_off: Some(0),
        user_get: Some(fake_user_get as *const () as usize),
        channel_map_entries_off: Some(0x28),
        ..ResolvedStoreActions::default()
    };
    let state_ptr = state.as_ptr() as usize;
    assert_eq!(read_user(state_ptr, &addrs, 22).map(|u| u.id), Some(22));
    assert!(read_user(state_ptr, &addrs, 44).is_none());

    let legacy = ResolvedStoreActions { channel_map_entries_off: None, ..addrs };
    assert!(read_user(state_ptr, &legacy, 22).is_none());
}
