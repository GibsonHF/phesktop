#![cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    allow(dead_code)
)]

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::panic::{self, AssertUnwindSafe};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::sync::atomic::AtomicU32;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_hook::x64::MidContext;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_hook::InlineHook;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_sigscan::PluginHookSigs;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use super::retry::SyncOutcome;

pub(crate) const MODE_ALL: u8 = 0;
pub(crate) const MODE_VOICE: u8 = 1;
pub(crate) const MODE_VOICE_OCCUPIED: u8 = 2;

const KIND_TEXT: u8 = 0;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const KIND_DIRECT_MESSAGE: u8 = 1;
const KIND_VOICE: u8 = 2;
const KIND_ANNOUNCEMENT: u8 = 5;
const KIND_STAGE: u8 = 13;
const KIND_FORUM: u8 = 15;
const KIND_MEDIA: u8 = 16;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const CHANNEL_ENTRY_SIZE: usize = 0xc0;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const GUILD_TAG_OFFSET: usize = 0x00;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const GUILD_ID_OFFSET: usize = 0x08;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const CHANNEL_ID_OFFSET: usize = 0x58;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const KIND_OFFSET: usize = 0xbc;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const SAMPLE_LIMIT: u32 = 6;

static WANTED: AtomicBool = AtomicBool::new(false);
static MODE: AtomicU8 = AtomicU8::new(MODE_ALL);

static LISTED_COUNT: AtomicUsize = AtomicUsize::new(0);
static LISTED: Mutex<Option<HashSet<u64>>> = Mutex::new(None);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static REVEALED: AtomicU32 = AtomicU32::new(0);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static ENTRY_GATE_ATTACHED: AtomicUsize = AtomicUsize::new(0);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static CAN_VIEW: AtomicUsize = AtomicUsize::new(0);

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static UNGATED_CHANNEL: [u8; CHANNEL_ENTRY_SIZE] = {
    let mut bytes = [0u8; CHANNEL_ENTRY_SIZE];
    bytes[KIND_OFFSET] = KIND_DIRECT_MESSAGE;
    bytes
};

pub(crate) fn configure(wanted: bool, mode: u8) {
    MODE.store(mode, Ordering::Release);
    WANTED.store(wanted, Ordering::Release);
}

pub(super) fn should_reveal(kind: u8, mode: u8, occupied: impl FnOnce() -> bool) -> bool {
    let voice = matches!(kind, KIND_VOICE | KIND_STAGE);
    if !voice
        && !matches!(
            kind,
            KIND_TEXT | KIND_ANNOUNCEMENT | KIND_FORUM | KIND_MEDIA
        )
    {
        return false;
    }
    match mode {
        MODE_VOICE => voice,
        MODE_VOICE_OCCUPIED => voice && occupied(),
        _ => true,
    }
}

fn remember_listed(channel_id: u64) {
    let mut listed = LISTED.lock().unwrap_or_else(PoisonError::into_inner);
    if listed.get_or_insert_with(HashSet::new).insert(channel_id) {
        LISTED_COUNT.fetch_add(1, Ordering::Release);
    }
}

fn forget_listed(channel_id: u64) {
    let mut listed = LISTED.lock().unwrap_or_else(PoisonError::into_inner);
    if listed.as_mut().is_some_and(|set| set.remove(&channel_id)) {
        LISTED_COUNT.fetch_sub(1, Ordering::Release);
    }
}

pub(super) fn blocks_selection(channel_id: u64) -> bool {
    if LISTED_COUNT.load(Ordering::Acquire) == 0 || !WANTED.load(Ordering::Acquire) {
        return false;
    }
    LISTED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_some_and(|set| set.contains(&channel_id))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn entry_u64(entry: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(entry[offset..offset + 8].try_into().unwrap_or_default())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
type CanViewFn = extern "sysv64" fn(usize, u64) -> bool;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn user_can_view(state: usize, channel_id: u64) -> Option<bool> {
    let addr = CAN_VIEW.load(Ordering::Acquire);
    if addr == 0 || state == 0 {
        return None;
    }
    // SAFETY: `addr` is the view permission function located by the sigscan and called with the
    // same `(state, channel id)` pair the sidebar entry builder is about to pass to it.
    let can_view = unsafe { std::mem::transmute::<usize, CanViewFn>(addr) };
    Some(can_view(state, channel_id))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn should_list(channel: usize, state: usize) -> bool {
    let Some(entry) = crate::actions::store_mem::read_bytes(channel, CHANNEL_ENTRY_SIZE) else {
        return false;
    };
    let kind = entry[KIND_OFFSET];
    let channel_id = entry_u64(&entry, CHANNEL_ID_OFFSET);
    let guild_id = entry_u64(&entry, GUILD_ID_OFFSET);
    if entry[GUILD_TAG_OFFSET] == 0 || guild_id == 0 || channel_id == 0 {
        return false;
    }
    match user_can_view(state, channel_id) {
        Some(false) => {}
        Some(true) => {
            if LISTED_COUNT.load(Ordering::Acquire) != 0 {
                forget_listed(channel_id);
            }
            return false;
        }
        None => return false,
    }
    let reveal = should_reveal(kind, MODE.load(Ordering::Acquire), || {
        crate::plugins::people::directory::voice_channels(guild_id)
            .iter()
            .any(|(id, users)| *id == channel_id && !users.is_empty())
    });
    if reveal {
        remember_listed(channel_id);
        if REVEALED.fetch_add(1, Ordering::Relaxed) < SAMPLE_LIMIT {
            log::info!(
                "plugin_bus: hidden channel listed (channel={channel_id}, guild={guild_id}, kind={kind})"
            );
        }
    }
    reveal
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
extern "sysv64" fn entry_gate(ctx: &mut MidContext) {
    if !WANTED.load(Ordering::Acquire) {
        return;
    }
    let (channel, state) = (ctx.rax as usize, ctx.r12 as usize);
    let listed = panic::catch_unwind(AssertUnwindSafe(|| should_list(channel, state)));
    if listed.unwrap_or(false) {
        ctx.rax = UNGATED_CHANNEL.as_ptr() as u64;
    }
}

/// # Safety
/// `base_live` and `ph` must come from a validated `init_plugin_hooks` registration.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) unsafe fn sync_hidden_channels_hook(
    base_live: usize,
    ph: &PluginHookSigs,
    outcome: &mut SyncOutcome,
) {
    let Some(sigs) = ph.hidden_channels else {
        return;
    };
    if !WANTED.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: `select_channel_rva` is the validated entry matching `detour_select_channel`; the
    // shared slot keeps the voice join guard from hooking it a second time.
    unsafe {
        super::install_plugin_hooks::attach_once(
            base_live,
            ph.client.select_channel_rva,
            super::client_actions::detour_select_channel as *const () as usize,
            &super::ORIG_SELECT_CHANNEL,
            false,
            outcome,
        );
    }
    if ENTRY_GATE_ATTACHED.load(Ordering::Acquire) != 0 {
        return;
    }
    CAN_VIEW.store(
        base_live.wrapping_add(sigs.can_view_rva as usize),
        Ordering::Release,
    );
    let site = base_live.wrapping_add(sigs.entry_gate_rva as usize);
    // SAFETY: `entry_gate_rva` was verified by the locator as the kind load of the sidebar entry
    // builder; the 16 displaced bytes (movzx, cmp, ja) hold no branch target.
    match unsafe { InlineHook::attach_mid_into(site, entry_gate, &ENTRY_GATE_ATTACHED) } {
        Ok(hook) => {
            let _ = hook.leak();
            log::info!(
                "plugin_bus: attached hidden channels hook (rva={:#x})",
                sigs.entry_gate_rva
            );
        }
        Err(e) => {
            outcome.record_hook_error(&e);
            log::warn!("plugin_bus: failed to hook sidebar entry builder {site:#x}: {e}");
        }
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "tests_hidden_channels.rs"]
mod tests;
