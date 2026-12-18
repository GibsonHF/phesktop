//! Low-level `State` entry decoders copying owned Rust snapshots while `StoreReadGuard` is held.
//! Every pointer is validated and every read is fault-tolerant (see `store_mem`).

use crate::plugins::api::actions::{
    StoreChannel, StoreGuild, StoreMember, StoreReadState, StoreRelationship, StoreRole,
    StoreUser, StoreVoiceState,
};

use super::store_addrs::ResolvedStoreActions;
use super::store_mem::{
    index_map, is_plausible_ptr, plain_string_parts, read_bytes, read_u32, read_u64,
    read_u64_slice, scan_raw_table, Snap, MAX_ITEMS,
};

const GUILD_BUCKET_STRIDE: usize = 0x3C0;
const CHANNEL_MAP_ENTRIES_OFF: usize = 8;
const USER_ENTRY_SIZE: usize = 0x90;
const CHANNEL_ENTRY_SIZE: usize = 0xC0;
const MEMBER_ENTRY_STRIDE: usize = 0xF0;
const ROLE_BUCKET_STRIDE: usize = 0x98;
const RELATIONSHIP_BUCKET_STRIDE: usize = 0x80;
const READ_STATE_BUCKET_STRIDE: usize = 0x48;
const VOICE_STATE_BUCKET_STRIDE: usize = 0x70;
const VOICE_GUILDS_BUCKET_STRIDE: usize = 0x20;
const INDEX_SET_ENTRY_STRIDE: usize = 0x10;
const MAX_GUILD_CHANNELS: usize = 2048;
const MAX_RECIPIENTS: usize = 128;
const MAX_MEMBER_ROLES: usize = 512;
const MAX_VOICE_GUILDS: usize = 256;
const MAX_SINCE_BYTES: usize = 64;

fn decode_tagged_us(raw: u64) -> Option<u64> {
    const TAG: u64 = 1 << 63;
    (raw & TAG != 0).then_some(raw & !TAG)
}

fn call_getter(get_fn: usize, map: usize, id: u64) -> usize {
    // SAFETY: `get_fn` is `ChannelMap::get(map, &id)` located by sigscan; `map` passed
    // `index_map` validation and the returned pointer is range-checked by the caller.
    unsafe {
        let getter: unsafe extern "C" fn(usize, *const u64) -> usize = std::mem::transmute(get_fn);
        getter(map, &raw const id)
    }
}

fn channel_map_entries_off(addrs: &ResolvedStoreActions) -> usize {
    match addrs.channel_map_entries_off {
        Some(off) if (8..=0x40).contains(&off) && off.is_multiple_of(8) => off,
        _ => CHANNEL_MAP_ENTRIES_OFF,
    }
}

fn channel_map_entry(
    map: usize,
    get_fn: usize,
    id: u64,
    stride: usize,
    addrs: &ResolvedStoreActions,
) -> Option<usize> {
    let view = index_map(map, channel_map_entries_off(addrs))?;
    let entry = call_getter(get_fn, map, id);
    view.owns_entry(entry, stride).then_some(entry)
}

fn decode_user_entry(entry: usize) -> Option<StoreUser> {
    let raw = read_bytes(entry, USER_ENTRY_SIZE)?;
    let snap = Snap(&raw);
    let id = snap.u64(0x28);
    if id == 0 {
        return None;
    }
    let disc = &raw[0x87..0x8B];
    let disc_len = disc.iter().take_while(|b| b.is_ascii_digit()).count();
    Some(StoreUser {
        id,
        public_flags: snap.u64(0x08),
        username: snap.arc_str(0x18).unwrap_or_default(),
        global_name: snap.arc_str(0x30).filter(|s| !s.is_empty()),
        avatar: snap.arc_str(0x40).filter(|s| !s.is_empty()),
        bot: snap.u8(0x82) != 0,
        discriminator: std::str::from_utf8(&disc[..disc_len]).unwrap_or("0").to_owned(),
    })
}

pub(super) fn read_current_user(state_ptr: usize, addrs: &ResolvedStoreActions) -> Option<StoreUser> {
    let entry = state_ptr.checked_add(addrs.current_user_off?)?;
    if read_u32(entry)? == 2 {
        return None;
    }
    decode_user_entry(entry)
}

pub(super) fn read_user(state_ptr: usize, addrs: &ResolvedStoreActions, id: u64) -> Option<StoreUser> {
    if id == 0 {
        return None;
    }
    let map = state_ptr.checked_add(addrs.users_off?)?;
    decode_user_entry(channel_map_entry(map, addrs.user_get?, id, USER_ENTRY_SIZE, addrs)?)
}

pub(super) fn read_channel(state_ptr: usize, addrs: &ResolvedStoreActions, id: u64) -> Option<StoreChannel> {
    if id == 0 {
        return None;
    }
    let map = state_ptr.checked_add(addrs.channels_off?)?;
    let entry = channel_map_entry(map, addrs.channel_get?, id, CHANNEL_ENTRY_SIZE, addrs)?;
    let raw = read_bytes(entry, CHANNEL_ENTRY_SIZE)?;
    let snap = Snap(&raw);
    let recipients = read_recipients(snap.usize(0x90)).unwrap_or_default();
    let ch_id = snap.u64(0x58);
    Some(StoreChannel {
        id: if ch_id != 0 { ch_id } else { id },
        guild_id: snap.option_u64(0x00),
        parent_id: snap.option_u64(0x10),
        last_message_id: snap.option_u64(0x20),
        owner_id: snap.option_u64(0x30),
        name: snap.arc_str(0x60).filter(|s| !s.is_empty()),
        recipients,
        position: snap.u32(0xB8),
        kind: snap.u8(0xBC),
        nsfw: snap.u8(0xBE) != 0,
    })
}

fn read_recipients(extras_arc: usize) -> Option<Vec<u64>> {
    if !is_plausible_ptr(extras_arc, 8) {
        return None;
    }
    let raw = read_bytes(extras_arc + 0x18, 16)?;
    let snap = Snap(&raw);
    read_u64_slice(snap.usize(0), snap.usize(8), MAX_RECIPIENTS)
}

fn guild_bucket_stride(addrs: &ResolvedStoreActions) -> usize {
    let s = addrs.guild_bucket_stride;
    if (0x380..=0x500).contains(&s) && s.is_multiple_of(8) { s } else { GUILD_BUCKET_STRIDE }
}

fn find_guild_bucket(state_ptr: usize, addrs: &ResolvedStoreActions, guild_id: u64) -> Option<usize> {
    if guild_id == 0 {
        return None;
    }
    let tab = state_ptr.checked_add(addrs.guilds_off?)?;
    let mut found = None;
    scan_raw_table(tab, guild_bucket_stride(addrs), |bucket| {
        if found.is_none() && read_u64(bucket) == Some(guild_id) {
            found = Some(bucket);
        }
    });
    found
}

pub(super) fn read_guild(state_ptr: usize, addrs: &ResolvedStoreActions, guild_id: u64) -> Option<StoreGuild> {
    let bucket = find_guild_bucket(state_ptr, addrs, guild_id)?;
    let raw = read_bytes(bucket, guild_bucket_stride(addrs))?;
    let snap = Snap(&raw);
    let id = snap.u64(0x1B0);
    let member_count = if snap.u8(0x210) == 1 { snap.u64(0x218) } else { 0 };
    let joined_at_ms = (snap.u8(0x220) == 1)
        .then(|| snap.u64(0x228))
        .filter(|&v| v != 0);
    Some(StoreGuild {
        id: if id != 0 { id } else { guild_id },
        name: snap.arc_str(0x1A0).unwrap_or_default(),
        owner_id: snap.u64(0x1C0),
        icon: snap.plain_opt_string(0xC8).filter(|s| !s.is_empty()),
        banner: snap.plain_opt_string(0xE0).filter(|s| !s.is_empty()),
        preferred_locale: snap.plain_opt_string(0x158).unwrap_or_default(),
        premium_tier: snap.u8(0x203),
        member_count,
        joined_at_ms,
        channel_ids: read_guild_channel_ids(state_ptr, addrs, snap.usize(0x258), snap.usize(0x260)),
    })
}

fn read_guild_channel_ids(state_ptr: usize, addrs: &ResolvedStoreActions, ptr: usize, len: usize) -> Vec<u64> {
    let Some(len_bytes) = len.checked_mul(INDEX_SET_ENTRY_STRIDE) else {
        return Vec::new();
    };
    if len == 0 || len > MAX_GUILD_CHANNELS || !is_plausible_ptr(ptr, 8) {
        return Vec::new();
    }
    let Some(raw) = read_bytes(ptr, len_bytes) else {
        return Vec::new();
    };
    let snap = Snap(&raw);
    (0..len)
        .filter_map(|i| {
            let (w0, w1) = (snap.u64(i * INDEX_SET_ENTRY_STRIDE), snap.u64(i * INDEX_SET_ENTRY_STRIDE + 8));
            let id = if read_channel(state_ptr, addrs, w1).is_some() {
                w1
            } else if read_channel(state_ptr, addrs, w0).is_some() {
                w0
            } else {
                w1
            };
            (id != 0).then_some(id)
        })
        .collect()
}

pub(super) fn read_guild_ids(state_ptr: usize, addrs: &ResolvedStoreActions) -> Vec<u64> {
    let Some(tab) = addrs.guilds_off.and_then(|off| state_ptr.checked_add(off)) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    scan_raw_table(tab, guild_bucket_stride(addrs), |bucket| {
        if let Some(id) = read_u64(bucket).filter(|&id| id != 0) {
            ids.push(id);
        }
    });
    ids.sort_unstable();
    ids
}

pub(super) fn read_member(
    state_ptr: usize,
    addrs: &ResolvedStoreActions,
    guild_id: u64,
    user_id: u64,
) -> Option<StoreMember> {
    if user_id == 0 {
        return None;
    }
    let bucket = find_guild_bucket(state_ptr, addrs, guild_id)?;
    let head = read_bytes(bucket + 0x298, 16)?;
    let (ptr, len) = (Snap(&head).usize(0), Snap(&head).usize(8));
    if len == 0 || len > MAX_ITEMS || !is_plausible_ptr(ptr, 8) {
        return None;
    }
    let entry = (0..len)
        .map(|i| ptr + i * MEMBER_ENTRY_STRIDE)
        .find(|&e| read_u64(e + 0xE8) == Some(user_id))?;
    let raw = read_bytes(entry, MEMBER_ENTRY_STRIDE)?;
    let snap = Snap(&raw);
    let disabled_raw = snap.u64(0x80);
    Some(StoreMember {
        user_id,
        nick: snap.arc_str(0x50).filter(|s| !s.is_empty()),
        roles: read_u64_slice(snap.usize(0x38), snap.usize(0x40), MAX_MEMBER_ROLES).unwrap_or_default(),
        joined_at_us: decode_tagged_us(snap.u64(0x70)),
        communication_disabled_until_us: (disabled_raw != 0)
            .then(|| decode_tagged_us(disabled_raw))
            .flatten(),
    })
}

pub(super) fn read_roles(state_ptr: usize, addrs: &ResolvedStoreActions, guild_id: u64) -> Vec<StoreRole> {
    let mut out = Vec::new();
    let Some(bucket) = find_guild_bucket(state_ptr, addrs, guild_id) else {
        return out;
    };
    let Some(arc) = read_u64(bucket + 0x2E8)
        .and_then(|v| usize::try_from(v).ok())
        .filter(|&a| is_plausible_ptr(a, 8))
    else {
        return out;
    };
    scan_raw_table(arc + 0x10, ROLE_BUCKET_STRIDE, |rb| {
        let Some(raw) = read_bytes(rb, ROLE_BUCKET_STRIDE) else {
            return;
        };
        let snap = Snap(&raw);
        let id = snap.u64(0);
        if id != 0 {
            out.push(StoreRole {
                id,
                name: snap.arc_str(0x18).unwrap_or_default(),
                permissions: snap.u64(0x30),
                color: snap.u32(0x88),
                primary_color: snap.u32(0x8C),
                position: snap.u32(0x90),
                hoist: snap.u8(0x94) != 0,
            });
        }
    });
    out.sort_by(|a, b| b.position.cmp(&a.position).then_with(|| a.id.cmp(&b.id)));
    out
}

pub(super) fn read_relationships(state_ptr: usize, addrs: &ResolvedStoreActions) -> Vec<StoreRelationship> {
    let Some(tab) = addrs.relationships_off.and_then(|off| state_ptr.checked_add(off)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    scan_raw_table(tab, RELATIONSHIP_BUCKET_STRIDE, |rb| {
        let Some(raw) = read_bytes(rb, RELATIONSHIP_BUCKET_STRIDE) else {
            return;
        };
        let snap = Snap(&raw);
        let user_id = snap.u64(0);
        if user_id == 0 {
            return;
        }
        let since = plain_string_parts(snap.usize(0x28), snap.usize(0x30), snap.usize(0x38))
            .filter(|s| !s.is_empty() && s.len() <= MAX_SINCE_BYTES);
        out.push(StoreRelationship {
            user_id,
            kind: snap.u8(0x7B),
            nickname: snap.arc_str(0x60).filter(|s| !s.is_empty()),
            since,
        });
    });
    out
}

pub(super) fn read_read_state(
    state_ptr: usize,
    addrs: &ResolvedStoreActions,
    channel_id: u64,
) -> Option<StoreReadState> {
    let tab = state_ptr.checked_add(addrs.read_states_off?)?;
    if channel_id == 0 {
        return None;
    }
    let mut found = None;
    scan_raw_table(tab, READ_STATE_BUCKET_STRIDE, |rb| {
        if found.is_some() || read_u64(rb) != Some(channel_id) {
            return;
        }
        if let Some(raw) = read_bytes(rb, READ_STATE_BUCKET_STRIDE) {
            let snap = Snap(&raw);
            found = Some(StoreReadState {
                channel_id,
                last_message_id: snap.option_u64(0x08),
                last_pin_us: decode_tagged_us(snap.u64(0x18)),
                mention_count: u64::from(snap.u32(0x30)),
            });
        }
    });
    found
}

pub(super) fn read_voice_states(
    state_ptr: usize,
    addrs: &ResolvedStoreActions,
    guild_id: u64,
) -> Vec<StoreVoiceState> {
    let mut out = Vec::new();
    let Some(bucket) = find_guild_bucket(state_ptr, addrs, guild_id) else {
        return out;
    };
    scan_raw_table(bucket + 0x318, VOICE_STATE_BUCKET_STRIDE, |vb| {
        let Some(raw) = read_bytes(vb, VOICE_STATE_BUCKET_STRIDE) else {
            return;
        };
        let snap = Snap(&raw);
        let (user_id, channel_id) = (snap.u64(0), snap.u64(0x20));
        if user_id != 0 && channel_id != 0 {
            out.push(StoreVoiceState {
                user_id,
                channel_id,
                self_mute: snap.u8(0x6B) != 0,
                self_stream: snap.u8(0x6C) != 0,
            });
        }
    });
    out
}

pub(super) fn read_voice_guilds_of(
    state_ptr: usize,
    addrs: &ResolvedStoreActions,
    user_id: u64,
) -> Vec<u64> {
    if cfg!(target_os = "linux") || user_id == 0 {
        return Vec::new();
    }
    let Some(tab) = addrs.voice_guilds_off.and_then(|off| state_ptr.checked_add(off)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    scan_raw_table(tab, VOICE_GUILDS_BUCKET_STRIDE, |vb| {
        if !out.is_empty() || read_u64(vb) != Some(user_id) {
            return;
        }
        if let Some(raw) = read_bytes(vb, VOICE_GUILDS_BUCKET_STRIDE) {
            let snap = Snap(&raw);
            out = read_u64_slice(snap.usize(0x10), snap.usize(0x18), MAX_VOICE_GUILDS).unwrap_or_default();
        }
    });
    out
}
