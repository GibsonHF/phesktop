//! Tells WhoReacted whether the signed-in user can write in a channel, from the roles in
//! Discord's store. Channel permission overwrites are not part of the store snapshot.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use crate::plugins::api::actions::{self, StoreView};

const PERM_ADMINISTRATOR: u64 = 1 << 3;
const PERM_SEND_MESSAGES: u64 = 1 << 11;
const PERM_SEND_IN_THREADS: u64 = 1 << 38;
const THREAD_KINDS: [u8; 3] = [10, 11, 12];
const MAX_TRACKED_CHANNELS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Pending,
    Writable,
    ReadOnly,
}

static CHANNELS: LazyLock<Mutex<HashMap<u64, Access>>> = LazyLock::new(Mutex::default);

fn can_write(view: &StoreView<'_>, channel_id: u64) -> Option<bool> {
    let me = view.current_user()?.id;
    let channel = view.channel(channel_id)?;
    let Some(guild_id) = channel.guild_id else {
        return Some(true);
    };
    if view.guild(guild_id)?.owner_id == me {
        return Some(true);
    }
    let member_roles = view.member(guild_id, me).map(|m| m.roles).unwrap_or_default();
    let perms = view
        .roles(guild_id)
        .iter()
        .filter(|role| role.id == guild_id || member_roles.contains(&role.id))
        .fold(0, |acc, role| acc | role.permissions);
    let needed = if THREAD_KINDS.contains(&channel.kind) {
        PERM_SEND_IN_THREADS
    } else {
        PERM_SEND_MESSAGES
    };
    Some(perms & (PERM_ADMINISTRATOR | needed) != 0)
}

pub(super) fn channel_is_read_only(channel_id: u64) -> bool {
    let mut channels = CHANNELS.lock().unwrap_or_else(PoisonError::into_inner);
    match channels.get(&channel_id) {
        Some(Access::ReadOnly) => return true,
        Some(_) => return false,
        None => {}
    }
    if channels.len() >= MAX_TRACKED_CHANNELS {
        channels.clear();
    }
    channels.insert(channel_id, Access::Pending);
    drop(channels);
    let queued = actions::read(
        move |view| can_write(view, channel_id),
        move |res| {
            let access = match res.flatten() {
                Some(false) => Access::ReadOnly,
                _ => Access::Writable,
            };
            CHANNELS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(channel_id, access);
            #[cfg(not(test))]
            crate::ui_tap::request_refresh();
        },
    );
    if !queued {
        CHANNELS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(channel_id, Access::Writable);
    }
    false
}
