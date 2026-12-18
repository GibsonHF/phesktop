//! Line-number-free locators for Discord Phoenix `State` store read lock/unlock, user/channel/guild
//! getters, and `State` map field offsets.

#[path = "store_getters.rs"]
mod getters;
#[path = "store_offsets.rs"]
mod offsets;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::func_decode::{self, is_stack_reg, StepOp};
use crate::image::{Arch, BinaryImage, CodeRef};

use super::find_location_slots_by_file;
use super::rest::resolved_calls;
use super::shapes::{batch_callers, has_normal_return, only, size};
use super::{Func, Funcs};

fn is_frame_base(arch: Arch, reg: u8) -> bool {
    match arch {
        Arch::Arm64 => is_stack_reg(arch, reg),
        Arch::X64 => reg == 4,
    }
}

/// Unique panic message inside `CacheLock`'s lock-ordering checker (zero line numbers).
const CACHE_LOCK_ORDER_MSG: &str =
    "a cache lock while this thread holds a lock ordered after the cache";

/// Dynamically located RVAs & `State` offsets powering `actions::read` / `StoreView`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoreActionSigs {
    pub read_lock_rva: Option<u64>,
    pub read_unlock_rva: Option<u64>,
    pub user_get_rva: Option<u64>,
    pub channel_get_rva: Option<u64>,
    pub guild_get_rva: Option<u64>,
    pub current_user_off: Option<usize>,
    pub users_off: Option<usize>,
    pub channels_off: Option<usize>,
    pub guilds_off: Option<usize>,
    pub read_states_off: Option<usize>,
    pub relationships_off: Option<usize>,
    pub voice_guilds_off: Option<usize>,
    /// Byte stride of each bucket in `State.guilds` (`0x3C0` in `101081`, `0x3D0` in `101686`).
    #[serde(default)]
    pub guild_bucket_stride: Option<usize>,
    /// `true` on `2.0.101686+` where `guild_get` takes `(state: *const State, guild_id: u64)`
    /// by value instead of `(guilds_map: *const RawTable, guild_id: *const u64)`.
    #[serde(default)]
    pub guild_get_takes_state_and_id: bool,
    /// Byte offset of the entries pointer inside the `ChannelMap` passed to `user_get`/`channel_get`
    /// (`8` through `101686`, `0x28` on `2.0.101989`).
    #[serde(default)]
    pub channel_map_entries_off: Option<usize>,
    /// `true` when `read_lock` takes `(out, &Arc<Client>, loc)` and reads the store lock from
    /// `[[client] + client_store_off] + 0x10` itself, instead of taking the lock pointer.
    #[serde(default)]
    pub read_lock_takes_client: bool,
}

impl StoreActionSigs {
    /// Number of non-`None` store fields resolved in this scan (out of 12).
    pub fn resolved_count(&self) -> usize {
        [
            self.read_lock_rva.is_some(),
            self.read_unlock_rva.is_some(),
            self.user_get_rva.is_some(),
            self.channel_get_rva.is_some(),
            self.guild_get_rva.is_some(),
            self.current_user_off.is_some(),
            self.users_off.is_some(),
            self.channels_off.is_some(),
            self.guilds_off.is_some(),
            self.read_states_off.is_some(),
            self.relationships_off.is_some(),
            self.voice_guilds_off.is_some(),
        ]
        .into_iter()
        .filter(|&b| b)
        .count()
    }
}

#[derive(Default)]
pub(crate) struct StoreAnchors {
    cache_lock_order: HashSet<u64>,
    channel_map: HashSet<u64>,
}

impl StoreAnchors {
    pub(crate) fn collect(img: &BinaryImage<'_>) -> Self {
        Self {
            cache_lock_order: img
                .find_bytes_in_rodata(CACHE_LOCK_ORDER_MSG.as_bytes())
                .into_iter()
                .collect(),
            channel_map: find_location_slots_by_file(img, "crates/state-core/src/channel_map.rs"),
        }
    }

    pub(crate) fn extend_targets(&self, targets: &mut HashSet<u64>) {
        targets.extend(&self.cache_lock_order);
        targets.extend(&self.channel_map);
    }

    pub(crate) fn locate(&self, img: &BinaryImage<'_>, refs: &[CodeRef]) -> StoreActionSigs {
        let funcs = |anchors: &HashSet<u64>| -> Funcs {
            refs.iter()
                .filter(|r| anchors.contains(&r.target_va))
                .filter_map(|r| img.find_function(r.insn_va))
                .map(|f| (f.start, f.end))
                .collect()
        };

        let (read_lock_rva, read_unlock_rva) =
            locate_read_lock_and_unlock(img, &funcs(&self.cache_lock_order));
        let (user_get_rva, channel_get_rva) =
            locate_user_and_channel_getters(img, refs, &self.channel_map);

        let guild_member_add = offsets::find_gateway_handler(img, "GUILD_MEMBER_ADD");
        let message_ack = offsets::find_gateway_handler(img, "MESSAGE_ACK");
        let relationship_add = offsets::find_gateway_handler(img, "RELATIONSHIP_ADD");
        let user_update = offsets::find_gateway_handler(img, "USER_UPDATE");

        let (guild_get_rva, guilds_off, guild_bucket_stride, guild_get_takes_state_and_id) =
            offsets::locate_guild_get_and_off(img, guild_member_add);
        let current_user_off = offsets::locate_current_user_off(img, user_update);
        let rs_lo = guilds_off.map_or(0xA000, |g| (g + 0x30) as i64);
        let read_states_off =
            offsets::locate_state_offset_in_range(img, message_ack, rs_lo..=0xF000, guilds_off);
        let relationships_off = offsets::locate_state_offset_in_range(
            img,
            relationship_add,
            0xA000..=0xF000,
            read_states_off,
        );

        let users_off = user_get_rva.and_then(|rva| {
            let va = img.base_va.wrapping_add(rva);
            relationship_add
                .and_then(|f| offsets::state_off_before_call(img, f, va, 0x1600..=0x6000))
                .or_else(|| offsets::lock_adjusted_off_from_callers(img, va, 0x1600..=0x6000))
        });
        let channels_off = channel_get_rva.and_then(|rva| {
            let va = img.base_va.wrapping_add(rva);
            guild_member_add
                .and_then(|f| offsets::state_off_before_call(img, f, va, 0x1600..=0x6000))
                .or_else(|| offsets::lock_adjusted_off_from_callers(img, va, 0x1600..=0x6000))
        });
        let voice_guilds_off = offsets::locate_voice_guilds_off(img);

        StoreActionSigs {
            read_lock_rva,
            read_unlock_rva,
            user_get_rva,
            channel_get_rva,
            guild_get_rva,
            current_user_off,
            users_off,
            channels_off,
            guilds_off,
            read_states_off,
            relationships_off,
            voice_guilds_off,
            guild_bucket_stride,
            guild_get_takes_state_and_id,
            channel_map_entries_off: user_get_rva
                .and_then(|rva| getters::getter_entries_off(img, img.base_va.wrapping_add(rva))),
            read_lock_takes_client: read_lock_rva
                .is_some_and(|rva| read_lock_client_store_off(img, img.base_va.wrapping_add(rva)).is_some()),
        }
    }
}

pub(super) fn read_lock_client_store_off(img: &BinaryImage<'_>, lock_va: u64) -> Option<usize> {
    let client_slot = func_decode::arg1_reg(img);
    let steps = func_decode::decode_func_at(img, lock_va);
    let deref = steps.iter().take(12).position(|s| {
        matches!(s.op, StepOp::Load { base, offset: 0, size: 8, .. } if base == client_slot)
    })?;
    steps[deref + 1..].iter().take(6).find_map(|s| match s.op {
        StepOp::Load { offset, size: 8, base, .. }
            if base != client_slot && (0x600..=0x900).contains(&offset) =>
        {
            Some(offset as usize)
        }
        _ => None,
    })
}

fn locate_read_lock_and_unlock(
    img: &BinaryImage<'_>,
    lock_order_funcs: &Funcs,
) -> (Option<u64>, Option<u64>) {
    let Some((enter_va, _)) = only(lock_order_funcs.iter().copied()) else {
        return (None, None);
    };
    let callers_map = batch_callers(img, &[enter_va]);
    let Some(callers) = callers_map.get(&enter_va) else {
        return (None, None);
    };

    let mut matches = Vec::new();
    for &f in callers {
        if !(0xa0..=0x160).contains(&size(f))
            || !has_normal_return(img, f)
            || !looks_like_read_lock(img, f)
        {
            continue;
        }
        let calls = resolved_calls(img, f);
        let Some(pos) = calls.iter().position(|&c| c == enter_va) else {
            continue;
        };
        if let Some(&u) = calls.get(pos + 1).filter(|&&u| looks_like_read_unlock(img, u)) {
            matches.push((f.0, u));
        }
    }
    let Some((lock_va, unlock_va)) = only(matches) else {
        return (None, None);
    };
    (Some(img.va_to_rva(lock_va)), Some(img.va_to_rva(unlock_va)))
}

fn looks_like_read_lock(img: &BinaryImage<'_>, f: Func) -> bool {
    let steps = func_decode::decode_func(img, f.0, f.1);
    let has_add_10 = steps
        .iter()
        .any(|s| matches!(s.op, StepOp::AddImm { rn, imm: 0x10, .. } if !is_stack_reg(img.arch, rn)));
    let first_call = steps
        .iter()
        .position(|s| matches!(s.op, StepOp::Call { .. }))
        .unwrap_or(steps.len());
    let sets_nonzero_mode = steps[..first_call].iter().any(|s| match (img.arch, s.op) {
        (Arch::Arm64, StepOp::MovImm { reg: 1, value }) => value != 0,
        (Arch::X64, StepOp::MovImm { reg, value }) if reg == func_decode::arg2_reg(img) => {
            value != 0
        }
        _ => false,
    });
    has_add_10 && !sets_nonzero_mode
}

fn looks_like_read_unlock(img: &BinaryImage<'_>, va: u64) -> bool {
    let Some(range) = img.find_function(va) else {
        return false;
    };
    let f = (range.start, range.end);
    let len = size(f);
    if !(0x80..=0x220).contains(&len) || !has_normal_return(img, f) {
        return false;
    }
    let Some(bytes) = img.text.slice_at(f.0, (len as usize).min(0x60)) else {
        return false;
    };
    match img.arch {
        Arch::X64 => {
            bytes.windows(4).any(|w| w == [0xf0, 0x48, 0x0f, 0xc1])
                && bytes.windows(4).any(|w| w == [0x48, 0x83, 0xf8, 0x12])
        }
        Arch::Arm64 => {
            let ws: Vec<u32> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .collect();
            ws.iter().any(|&w| (w & 0xffe0_fc00) == 0xf860_0000)
                && ws.iter().any(|&w| (w & 0xffff_fc1f) == 0xf100_481f)
        }
    }
}

/// Locates `ChannelMap::get::<User>` (stride `0x90`) and `ChannelMap::get::<Channel>` (stride
/// `0xc0`) without relying on source line numbers.
///
/// Both getters are monomorphizations of the same generic `ChannelMap::get` method and therefore
/// reference the exact same `core::panic::Location` slot VA (unlike `get_mut`, which points at a
/// distinct `Location` slot). Matching `channel_get` by sharing `user_get`'s `Location` slot
/// cleanly rejects `get_mut` regardless of line-number shifts.
///
/// When the getters are no longer standalone bounds-checked functions (`2.0.101989`), they are the
/// tiny wrappers placed right before the `ChannelMap::push` instantiations that reference the same
/// `channel_map.rs` locations.
fn locate_user_and_channel_getters(
    img: &BinaryImage<'_>,
    refs: &[CodeRef],
    cm_locs: &HashSet<u64>,
) -> (Option<u64>, Option<u64>) {
    let mut fn_locs: BTreeMap<Func, BTreeSet<u64>> = BTreeMap::new();
    for r in refs {
        if !cm_locs.contains(&r.target_va) {
            continue;
        }
        if let Some(f) = img.find_function(r.insn_va) {
            fn_locs.entry((f.start, f.end)).or_default().insert(r.target_va);
        }
    }
    let anchors: Vec<Func> = fn_locs.keys().copied().collect();

    let mut users: BTreeSet<(u64, u64)> = BTreeSet::new();
    let mut channels: BTreeSet<(u64, u64)> = BTreeSet::new();
    for (f, locs) in fn_locs {
        if !(0xe0..=0x200).contains(&size(f)) || !has_normal_return(img, f) {
            continue;
        }
        let Some(single_loc) = only(locs) else {
            continue;
        };
        match channel_map_stride(img, f) {
            Some(0x90) => {
                users.insert((f.0, single_loc));
            }
            Some(0xc0) => {
                channels.insert((f.0, single_loc));
            }
            _ => {}
        }
    }

    let user = only(users);
    let chan = match user {
        Some((_, shared_loc)) => {
            only(channels.into_iter().filter(|&(_, loc)| loc == shared_loc).map(|(va, _)| va))
        }
        None => only(channels.into_iter().map(|(va, _)| va)),
    };
    if user.is_none() && chan.is_none() {
        return getters::locate_thin_getters(img, &anchors);
    }
    (
        user.map(|(va, _)| img.va_to_rva(va)),
        chan.map(|va| img.va_to_rva(va)),
    )
}

fn channel_map_stride(img: &BinaryImage<'_>, f: Func) -> Option<usize> {
    let bytes = img.text.slice_at(f.0, size(f) as usize)?;
    match img.arch {
        Arch::Arm64 => {
            let ws: Vec<u32> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .collect();
            // `ChannelMap::get`: `ldr xN, [x0, #0x30]` near entry + `movz wM, #stride; umaddl`.
            if !ws.iter().take(12).any(|&w| (w & 0xffff_ffe0) == 0xf940_1800) {
                return None;
            }
            let mut found = None;
            for pair in ws.windows(2) {
                if (pair[0] & 0xffe0_0000) == 0x5280_0000
                    && (pair[1] & 0xffe0_8000) == 0x9ba0_0000
                {
                    let imm = ((pair[0] >> 5) & 0xffff) as usize;
                    if imm == 0x90 || imm == 0xc0 {
                        if found.is_some() && found != Some(imm) {
                            return None;
                        }
                        found = Some(imm);
                    }
                }
            }
            found
        }
        Arch::X64 => {
            // `ChannelMap::get` checks `items == 0` at `[rcx + 0x30]` near entry (`cmp qword ptr
            // [rcx + 0x30], 0` or a 64-bit load from `+0x30`), unlike `ChannelMap::insert`/`push`.
            let head = &bytes[..bytes.len().min(0x38)];
            let checks_items_30 = head.windows(5).any(|w| w == [0x48, 0x83, 0x79, 0x30, 0x00])
                || func_decode::decode_func(img, f.0, f.0 + head.len() as u64).iter().any(|s| {
                    matches!(s.op, StepOp::Load { base, offset: 0x30, size: 8, .. }
                        if !is_stack_reg(img.arch, base))
                });
            if !checks_items_30 {
                return None;
            }
            let has_90 = bytes.windows(8).any(|w| {
                w[0] == 0x48
                    && w[1] == 0x8d
                    && (w[3] & 0xc0) == 0xc0
                    && w[4] == 0x48
                    && w[5] == 0xc1
                    && w[7] == 4
            });
            let has_c0 = bytes.windows(8).any(|w| {
                w[0] == 0x48
                    && w[1] == 0x8d
                    && (w[3] & 0xc0) == 0x40
                    && w[4] == 0x48
                    && w[5] == 0xc1
                    && w[7] == 6
            });
            match (has_90, has_c0) {
                (true, false) => Some(0x90),
                (false, true) => Some(0xc0),
                _ => None,
            }
        }
    }
}
