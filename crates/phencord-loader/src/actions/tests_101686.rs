//! Focused unit tests for `2.0.101686` actions runtime shifts:
//! - tagged `Option<WeakEntity<Workspace>>` decoding (`window_workspace_takes_window_id`)
//! - inline `RequestOptions::default` sentinel initialization (`0x2A0` bytes)
//! - `0x3C8`-byte `Guild` bucket table scanning (`guild_get_takes_state_and_id == true`)

use super::rest_decode::init_default_request_options;
use super::store_addrs::ResolvedStoreActions;
use super::store_read::{read_guild, read_guild_ids};
use super::workspace::decode_weak_workspace;

#[test]
fn decode_weak_workspace_handles_both_untagged_101081_and_tagged_101686() {
    // 2.0.101081 untagged WeakEntity { id_lo, id_hi, weak_ptr }
    let mut raw_10 = [0u8; 24];
    raw_10[0..4].copy_from_slice(&7u32.to_le_bytes());
    raw_10[4..8].copy_from_slice(&3u32.to_le_bytes());
    raw_10[8..16].copy_from_slice(&0x1234_5678usize.to_le_bytes());
    assert_eq!(decode_weak_workspace(&raw_10, false), Some((7, 3, 0x1234_5678)));

    // 2.0.101686 Option::None (tag = 0)
    let raw_none = [0u8; 24];
    assert_eq!(decode_weak_workspace(&raw_none, true), None);

    // 2.0.101686 Option::Some(WeakEntity) { tag=1, id_lo@8, id_hi@12, weak_ptr@16 }
    let mut raw_some = [0u8; 24];
    raw_some[0..8].copy_from_slice(&1u64.to_le_bytes());
    raw_some[8..12].copy_from_slice(&9u32.to_le_bytes());
    raw_some[12..16].copy_from_slice(&5u32.to_le_bytes());
    raw_some[16..24].copy_from_slice(&0xDEAD_BEEFusize.to_le_bytes());
    assert_eq!(decode_weak_workspace(&raw_some, true), Some((9, 5, 0xDEAD_BEEF)));
}

#[test]
fn inline_request_options_default_sets_all_verified_sentinels() {
    let mut opts = [0xAAu64; 0x54];
    init_default_request_options(&mut opts);
    assert_eq!(opts[0], 2);
    assert_eq!(opts[0xd8 / 8], 8);
    assert_eq!(opts[0xf0 / 8], 8);
    for off in [0xb0, 0x100, 0x148, 0x160, 0x178, 0x1b0, 0x1e0, 0x1f8] {
        assert_eq!(opts[off / 8], u64::MAX, "expected u64::MAX at {off:#x}");
    }
    for off in [0x218, 0x228, 0x238] {
        assert_eq!(opts[off / 8], u64::from(u32::MAX), "expected u32::MAX at {off:#x}");
    }
    assert_eq!(opts[1], 0);
    assert_eq!(opts[0x53], 0);
}

#[test]
fn guild_table_scan_supports_0x3c8_stride_without_guild_get_fn() {
    const STRIDE: usize = 0x3C8;
    const SLOTS: usize = 4; // mask = 3

    // Hashbrown RawTable layout: buckets grow backward from `ctrl` (`ctrl - (i + 1) * stride`).
    let total_bytes = SLOTS * STRIDE + SLOTS + 96;
    let mut backing = vec![0u8; total_bytes];
    let ctrl_off = backing.as_ptr().align_offset(16) + SLOTS * STRIDE;
    let ctrl_ptr = unsafe { backing.as_mut_ptr().add(ctrl_off) };
    // Mark slot 0 and slot 2 occupied (high bit clear), slots 1 & 3 empty (0xFF).
    backing[ctrl_off] = 0x12;
    backing[ctrl_off + 1] = 0xFF;
    backing[ctrl_off + 2] = 0x34;
    backing[ctrl_off + 3] = 0xFF;
    for i in 4..32 {
        backing[ctrl_off + i] = 0xFF;
    }
    backing[ctrl_off + 16] = 0x12;
    backing[ctrl_off + 18] = 0x34;

    // Populate bucket for slot 0 (guild 1001) and slot 2 (guild 2002).
    let b0 = ctrl_off - STRIDE;
    backing[b0..b0 + 8].copy_from_slice(&1001u64.to_le_bytes());
    backing[b0 + 0x1B0..b0 + 0x1B8].copy_from_slice(&1001u64.to_le_bytes());
    backing[b0 + 0x1C0..b0 + 0x1C8].copy_from_slice(&777u64.to_le_bytes());
    backing[b0 + 0x203] = 3; // premium_tier

    let b2 = ctrl_off - 3 * STRIDE;
    backing[b2..b2 + 8].copy_from_slice(&2002u64.to_le_bytes());
    backing[b2 + 0x1B0..b2 + 0x1B8].copy_from_slice(&2002u64.to_le_bytes());
    backing[b2 + 0x1C0..b2 + 0x1C8].copy_from_slice(&888u64.to_le_bytes());
    backing[b2 + 0x210..b2 + 0x218].copy_from_slice(&1u64.to_le_bytes());
    backing[b2 + 0x218..b2 + 0x220].copy_from_slice(&42u64.to_le_bytes());

    // Synthetic State buffer holding RawTable { ctrl, mask, growth, items } at offset 0x40.
    let mut state = [0usize; 16];
    state[0x40 / 8] = ctrl_ptr as usize;
    state[0x48 / 8] = SLOTS - 1;
    state[0x50 / 8] = 2;
    state[0x58 / 8] = 2;

    let addrs = ResolvedStoreActions {
        guilds_off: Some(0x40),
        guild_get: None,
        guild_bucket_stride: STRIDE,
        ..ResolvedStoreActions::default()
    };

    {
        let ids = read_guild_ids(state.as_ptr() as usize, &addrs);
        assert_eq!(ids, vec![1001, 2002]);

        let g1 = read_guild(state.as_ptr() as usize, &addrs, 1001).expect("guild 1001");
        assert_eq!(g1.owner_id, 777);
        assert_eq!(g1.premium_tier, 3);

        let g2 = read_guild(state.as_ptr() as usize, &addrs, 2002).expect("guild 2002");
        assert_eq!(g2.owner_id, 888);
        assert_eq!(g2.member_count, 42);

        assert!(read_guild(state.as_ptr() as usize, &addrs, 9999).is_none());
    }
}
