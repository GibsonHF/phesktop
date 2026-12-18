//! Inbound Gateway event observer: Discord's dispatch detour and its Linux mid-function hook.

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::Ordering;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::sync::{PoisonError, RwLock};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_hook::x64::MidContext;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_sigscan::{EventReg, GatewayEventLayout};

use super::{ACTIVE_ACCOUNTS, ACTIVE_GATEWAY, ORIG_GATEWAY_DISPATCH};

/// Fast pre-filter so unrelated Gateway events incur zero JSON parsing overhead.
pub fn is_observed_gateway_event(event: &str) -> bool {
    match event {
        // High-volume or single-plugin events stay gated on the specific plugin that reads them.
        "GUILD_MEMBER_LIST_UPDATE" => {
            return crate::plugins::is_active("memberCount") || crate::plugins::people::wants_events();
        }
        "MESSAGE_CREATE" => {
            return crate::plugins::people::wants_events()
                || crate::plugins::is_active("claudeSearch");
        }
        "MESSAGE_UPDATE" | "RELATIONSHIP_UPDATE" | "GUILD_MEMBER_UPDATE"
        | "GUILD_MEMBER_ADD" | "GUILD_MEMBERS_CHUNK" => {
            return crate::plugins::people::wants_events();
        }
        "USER_SETTINGS_PROTO_UPDATE" => return crate::plugins::is_active("plainFolderIcon"),
        _ => {}
    }
    matches!(
        event,
        "READY"
            | "READY_SUPPLEMENTAL"
            | "RELATIONSHIP_ADD"
            | "RELATIONSHIP_REMOVE"
            | "GUILD_CREATE"
            | "GUILD_UPDATE"
            | "GUILD_DELETE"
            | "GUILD_ROLE_CREATE"
            | "GUILD_ROLE_UPDATE"
            | "GUILD_ROLE_DELETE"
            | "CHANNEL_CREATE"
            | "CHANNEL_UPDATE"
            | "CHANNEL_DELETE"
            | "CALL_CREATE"
            | "VOICE_STATE_UPDATE"
            | "VOICE_STATE_UPDATE_BATCH"
            | "STREAM_CREATE"
            | "STREAM_DELETE"
            | "PRESENCE_UPDATE"
            | "TYPING_START"
            | "MESSAGE_DELETE"
            | "MESSAGE_DELETE_BULK"
            | "MESSAGE_ACK"
            | "SESSIONS_REPLACE"
    )
}

/// Largest `READY` or `READY_SUPPLEMENTAL` payload read; other events stop at 2 MiB.
const MAX_READY_LEN: usize = 16 * 1024 * 1024;

#[derive(serde::Deserialize)]
struct ReadyAccount {
    user: ReadyUser,
}

#[derive(serde::Deserialize)]
struct ReadyUser {
    id: serde_json::Value,
}

/// `READY.user.id`, read without building the rest of the payload (guilds, users, settings).
pub(super) fn ready_account(raw: &[u8]) -> Option<u64> {
    let id = serde_json::from_slice::<ReadyAccount>(raw).ok()?.user.id;
    id.as_str()
        .and_then(|s| s.trim().parse().ok())
        .or_else(|| id.as_u64())
        .filter(|&id| id != 0)
}

/// Keeps the account of a `READY` while only incoming plugins need the Gateway observer. Any other
/// event costs one name comparison here.
fn keep_ready_account(connection: usize, event: &[u8], raw: &[u8]) {
    if event != b"READY" || raw.len() > MAX_READY_LEN {
        return;
    }
    let started = std::time::Instant::now();
    if let Some(user) = ready_account(raw) {
        crate::plugins::note_ready_account(connection, user);
        log::info!(
            "plugin_bus: signed-in account read from READY ({} KiB in {} us)",
            raw.len() / 1024,
            started.elapsed().as_micros()
        );
    }
}

fn kept_message_delete(
    state: usize,
    event_ptr: *const u8,
    event_len: usize,
    payload_ptr: *const u8,
    payload_len: usize,
) -> bool {
    if event_ptr.is_null() || payload_ptr.is_null() || !(1..=64).contains(&event_len) {
        return false;
    }
    if !(2..=64 * 1024).contains(&payload_len) {
        return false;
    }
    panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `event_ptr`/`event_len` is a valid non-null UTF-8 slice borrowed from the caller.
        let name = unsafe { std::slice::from_raw_parts(event_ptr, event_len) };
        let Ok(event) = std::str::from_utf8(name) else {
            return false;
        };
        if !matches!(event, "MESSAGE_DELETE" | "MESSAGE_DELETE_BULK") {
            return false;
        }
        // SAFETY: `payload_ptr`/`payload_len` is a valid bounded byte slice borrowed from the caller.
        let raw = unsafe { std::slice::from_raw_parts(payload_ptr, payload_len) };
        let Ok(data) = serde_json::from_slice::<serde_json::Value>(raw) else {
            return false;
        };
        if !crate::plugins::gateway_event_kept(event, &data) {
            return false;
        }
        crate::plugins::dispatch_gateway_event_from(state, event, &data);
        true
    }))
    .unwrap_or(false)
}

#[cfg_attr(all(target_os = "linux", target_arch = "x86_64", not(test)), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
pub(super) unsafe extern "C" fn detour_gateway_dispatch(
    observers_ptr: usize,
    observers_len: usize,
    state: usize,
    event_ptr: *const u8,
    event_len: usize,
    payload_ptr: *const u8,
    payload_len: usize,
    extra0: usize,
    extra1: usize,
) {
    let tramp = ORIG_GATEWAY_DISPATCH.load(Ordering::Acquire);
    if tramp == 0 {
        return;
    }
    if ACTIVE_GATEWAY.load(Ordering::Relaxed)
        && kept_message_delete(state, event_ptr, event_len, payload_ptr, payload_len)
    {
        return;
    }
    // SAFETY: `ORIG_GATEWAY_DISPATCH` was published by `attach_into` for the Gateway dispatch observer.
    let orig: unsafe extern "C" fn(
        usize,
        usize,
        usize,
        *const u8,
        usize,
        *const u8,
        usize,
        usize,
        usize,
    ) = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe {
        orig(
            observers_ptr,
            observers_len,
            state,
            event_ptr,
            event_len,
            payload_ptr,
            payload_len,
            extra0,
            extra1,
        );
    }

    observe_gateway_event(state, event_ptr, event_len, payload_ptr, payload_len);
}

fn observe_gateway_event(
    state: usize,
    event_ptr: *const u8,
    event_len: usize,
    payload_ptr: *const u8,
    payload_len: usize,
) {
    let gateway_plugins = ACTIVE_GATEWAY.load(Ordering::Relaxed);
    if !(gateway_plugins || ACTIVE_ACCOUNTS.load(Ordering::Relaxed))
        || event_ptr.is_null()
        || payload_ptr.is_null()
        || !(1..=64).contains(&event_len)
        || payload_len < 2
    {
        return;
    }

    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `event_ptr`/`event_len` is a valid non-null UTF-8 slice borrowed from the caller.
        let ev_bytes = unsafe { std::slice::from_raw_parts(event_ptr, event_len) };
        if !gateway_plugins {
            // SAFETY: `payload_ptr`/`payload_len` is a valid byte slice borrowed from the caller.
            let raw = unsafe { std::slice::from_raw_parts(payload_ptr, payload_len) };
            keep_ready_account(state, ev_bytes, raw);
            return;
        }
        let Ok(event) = std::str::from_utf8(ev_bytes) else {
            return;
        };
        if !is_observed_gateway_event(event) {
            return;
        }
        let max_len = if matches!(event, "READY" | "READY_SUPPLEMENTAL") {
            MAX_READY_LEN
        } else {
            2 * 1024 * 1024
        };
        if payload_len > max_len {
            return;
        }
        // SAFETY: `payload_ptr`/`payload_len` is a valid bounded byte slice borrowed from the caller.
        let raw = unsafe { std::slice::from_raw_parts(payload_ptr, payload_len) };
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(raw) {
            crate::plugins::dispatch_gateway_event_from(state, event, &val);
        }
    }));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) static GATEWAY_EVENT_LAYOUT: RwLock<Option<GatewayEventLayout>> = RwLock::new(None);

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn event_reg(ctx: &MidContext, reg: EventReg) -> u64 {
    match reg {
        EventReg::Rbx => ctx.rbx,
        EventReg::R12 => ctx.r12,
        EventReg::R13 => ctx.r13,
        EventReg::R14 => ctx.r14,
        EventReg::R15 => ctx.r15,
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn clear_event_reg(ctx: &mut MidContext, reg: EventReg) {
    match reg {
        EventReg::Rbx => ctx.rbx = 0,
        EventReg::R12 => ctx.r12 = 0,
        EventReg::R13 => ctx.r13 = 0,
        EventReg::R14 => ctx.r14 = 0,
        EventReg::R15 => ctx.r15 = 0,
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) extern "sysv64" fn gateway_event_hook(ctx: &mut MidContext) {
    let layout = *GATEWAY_EVENT_LAYOUT
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    let Some(layout) = layout else {
        return;
    };
    let event_ptr = event_reg(ctx, layout.name_ptr) as *const u8;
    let event_len = event_reg(ctx, layout.name_len) as usize;
    let payload_ptr = ctx.rax as *const u8;
    let payload_len = ctx.rdx as usize;
    // SAFETY: the hook fires inside the host frame, so the client pointer slot lies in readable stack.
    let state = unsafe { *((ctx.rsp() + layout.client_slot) as *const usize) };
    let kept = panic::catch_unwind(AssertUnwindSafe(|| {
        ACTIVE_GATEWAY.load(Ordering::Relaxed)
            && kept_message_delete(state, event_ptr, event_len, payload_ptr, payload_len)
    }))
    .unwrap_or(false);
    if kept {
        clear_event_reg(ctx, layout.observer_count);
        return;
    }
    observe_gateway_event(state, event_ptr, event_len, payload_ptr, payload_len);
}
