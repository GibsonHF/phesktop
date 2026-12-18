//! Outbound presence transformation (`AutoDndWhilePlaying`, activity filtering) and OS idle-time
//! query.

use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicU8, Ordering};

use super::{ACTIVE_PRESENCE, ORIG_PRESENCE_UPDATE};

/// Queries OS user inactivity duration in milliseconds (`CGEventSourceSecondsSinceLastEventType`
/// on macOS, `GetLastInputInfo` on Windows) for `CustomIdle`.
pub fn os_idle_duration_ms() -> Option<u64> {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventSourceSecondsSinceLastEventType(source_state_id: i32, event_type: u32)
                -> f64;
        }
        // kCGEventSourceStateCombinedSessionState = 0, kCGAnyInputEventType = !0u32
        // SAFETY: CoreGraphics C API takes value arguments and has no pointer preconditions.
        let secs = unsafe { CGEventSourceSecondsSinceLastEventType(0, u32::MAX) };
        if secs.is_finite() && secs >= 0.0 {
            return Some((secs * 1000.0) as u64);
        }
        None
    }
    #[cfg(all(target_os = "windows", not(test)))]
    {
        #[repr(C)]
        struct LastInputInfo {
            cb_size: u32,
            dw_time: u32,
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetLastInputInfo(plii: *mut LastInputInfo) -> i32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetTickCount() -> u32;
        }
        let mut lii = LastInputInfo {
            cb_size: std::mem::size_of::<LastInputInfo>() as u32,
            dw_time: 0,
        };
        // SAFETY: `lii` is initialized with `cb_size == size_of::<LastInputInfo>()` as required by Win32.
        let ok = unsafe { GetLastInputInfo(&mut lii) };
        if ok != 0 {
            // SAFETY: `GetTickCount` has no preconditions.
            let now = unsafe { GetTickCount() };
            return Some(u64::from(now.wrapping_sub(lii.dw_time)));
        }
        None
    }
    #[cfg(not(all(any(target_os = "macos", target_os = "windows"), not(test))))]
    {
        None
    }
}

/// Evaluates `AutoDndWhilePlaying` against an outbound Gateway `PresenceUpdate`
/// (`status`: `0=online, 1=idle, 2=dnd, 3=invisible, 4=offline`) and posts `set_status` jobs on
/// game start/end without calling `pick_status` synchronously inside the presence hook.
/// `CustomIdle` does not rewrite packets: it changes Discord's own idle threshold instead.
pub fn transform_outbound_presence_status(status: u8, has_playing_game: bool) -> u8 {
    crate::plugins::permissions_rpc_dev::auto_dnd_on_presence_game(has_playing_game, status);
    crate::plugins::permissions_rpc_dev::auto_dnd_status_override(has_playing_game, status)
        .unwrap_or(status)
}

#[repr(C, align(8))]
struct RawPresenceUpdate {
    activities_cap: usize,
    activities_ptr: *const u8,
    activities_len: usize,
    since: u64,
    afk: u8,
    status: u8,
    _pad: [u8; 6],
}

const RAW_ACTIVITY_STRIDE: usize = 0x190;
const RAW_ACTIVITY_U64S: usize = RAW_ACTIVITY_STRIDE / std::mem::size_of::<u64>();
const _: () = assert!(RAW_ACTIVITY_STRIDE.is_multiple_of(std::mem::size_of::<u64>()));
/// `Option<ApplicationId>`: non-zero tag at `+0`, snowflake at `+8`.
const RAW_ACTIVITY_APP_ID_OFF: usize = 0x0;
/// `Arc<str>`: pointer to the `ArcInner` (two counters, then the text) and the length.
const RAW_ACTIVITY_NAME_OFF: usize = 0x128;
const ARC_STR_DATA_OFF: usize = 0x10;
const RAW_ACTIVITY_KIND_OFF: usize = 0x18a;

/// Kind, name and application id of one live `Activity`.
///
/// # Safety
/// `elem` must point at an initialized Discord `Activity` (stride `0x190`).
unsafe fn read_activity<'a>(elem: *const u8) -> (u8, &'a str, Option<u64>) {
    // SAFETY: offsets inside one `Activity`, see the constants above.
    unsafe {
        let kind = *elem.add(RAW_ACTIVITY_KIND_OFF);
        let tag = elem.add(RAW_ACTIVITY_APP_ID_OFF).cast::<u64>().read_unaligned();
        let id = elem.add(RAW_ACTIVITY_APP_ID_OFF + 8).cast::<u64>().read_unaligned();
        let arc = elem.add(RAW_ACTIVITY_NAME_OFF).cast::<*const u8>().read_unaligned();
        let len = elem.add(RAW_ACTIVITY_NAME_OFF + 8).cast::<usize>().read_unaligned();
        let name = if !arc.is_null() && len <= 256 {
            let bytes = std::slice::from_raw_parts(arc.add(ARC_STR_DATA_OFF), len);
            std::str::from_utf8(bytes).unwrap_or("")
        } else {
            ""
        };
        (kind, name, (tag != 0 && id != 0).then_some(id))
    }
}

/// `true` for a "Playing" activity that is not published by Phencord's own `CustomRPC` or
/// `MusicRichPresence` (`own`, see [`crate::rpc_ipc::own_rpc_app_ids`]).
fn is_detected_game(kind: u8, app_id: Option<u64>, own: (Option<u64>, Option<u64>)) -> bool {
    kind == 0 && (app_id.is_none() || (app_id != own.0 && app_id != own.1))
}

const SPOTIFY_SHOWN: u8 = 1;
const OTHER_ACTIVITY_SHOWN: u8 = 2;
/// What the last presence Discord composed showed besides Phencord's own RPC activities.
static OUTGOING_ACTIVITIES: AtomicU8 = AtomicU8::new(0);

/// `SPOTIFY_SHOWN` for Discord's own Spotify activity, `OTHER_ACTIVITY_SHOWN` for any other
/// activity except Custom Status and the ones Phencord publishes itself.
fn activity_flags(kind: u8, name: &str, app_id: Option<u64>, own: (Option<u64>, Option<u64>)) -> u8 {
    let own_rpc = app_id.is_some() && (app_id == own.0 || app_id == own.1);
    if kind == 4 || own_rpc {
        0
    } else if kind == 2 && app_id.is_none() && name.eq_ignore_ascii_case("spotify") {
        SPOTIFY_SHOWN | OTHER_ACTIVITY_SHOWN
    } else {
        OTHER_ACTIVITY_SHOWN
    }
}

/// `(Spotify shown, another activity shown)` in the last presence Discord sent (before any
/// Phencord filter), for `MusicRichPresence`'s Hide With Spotify / Hide With Activity.
pub fn outgoing_activity_flags() -> (bool, bool) {
    let flags = OUTGOING_ACTIVITIES.load(Ordering::Acquire);
    (flags & SPOTIFY_SHOWN != 0, flags & OTHER_ACTIVITY_SHOWN != 0)
}

pub(super) unsafe extern "C" fn detour_presence_update_to_value(
    sret: *mut c_void,
    presence: *const u8,
) -> *mut c_void {
    let tramp = ORIG_PRESENCE_UPDATE.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    // SAFETY: `ORIG_PRESENCE_UPDATE` was published by `attach_sret_into` for `PresenceUpdate::to_value`.
    let orig: unsafe extern "C" fn(*mut c_void, *const u8) -> *mut c_void =
        unsafe { std::mem::transmute(tramp) };

    if !ACTIVE_PRESENCE.load(Ordering::Relaxed) || presence.is_null() {
        // SAFETY: Forwarding original host arguments to the trampoline.
        unsafe { orig(sret, presence) };
        return sret;
    }

    // SAFETY: `presence` is a non-null `&PresenceUpdate` passed by Discord Phoenix.
    let raw = unsafe { presence.cast::<RawPresenceUpdate>().read_unaligned() };
    // Sanity-check status enum (`0..=5`) and bounded activity count before reading fields.
    if raw.status > 5 || raw.afk > 1 || raw.activities_len > 32 {
        // SAFETY: Forwarding original host arguments to the trampoline.
        unsafe { orig(sret, presence) };
        return sret;
    }

    // Back copied `Activity` elements with `Vec<u64>` so the buffer satisfies 8-byte alignment.
    let mut filtered_buf: Vec<u64> = Vec::new();
    let mut copy = RawPresenceUpdate {
        activities_cap: raw.activities_cap,
        activities_ptr: raw.activities_ptr,
        activities_len: raw.activities_len,
        since: raw.since,
        afk: raw.afk,
        status: raw.status,
        _pad: raw._pad,
    };

    let rewritten = panic::catch_unwind(AssertUnwindSafe(|| {
        let _hook = crate::actions::enter_hook_scope();
        let mut has_playing_game = false;
        let mut kept_indices: Vec<usize> = Vec::with_capacity(raw.activities_len);
        let mut filtered_any = false;
        let mut shown = 0u8;

        if raw.activities_len > 0 && !raw.activities_ptr.is_null() {
            let own_rpc = crate::rpc_ipc::own_rpc_app_ids();
            for idx in 0..raw.activities_len {
                // SAFETY: `idx < raw.activities_len` (<= 32) inside Discord's live `Vec<Activity>`.
                let (kind, name, app_id) =
                    unsafe { read_activity(raw.activities_ptr.add(idx * RAW_ACTIVITY_STRIDE)) };
                if is_detected_game(kind, app_id, own_rpc) {
                    has_playing_game = true;
                }
                shown |= activity_flags(kind, name, app_id, own_rpc);
                if crate::plugins::permissions_rpc_dev::should_filter_outbound_activity(
                    kind, name, app_id,
                ) {
                    filtered_any = true;
                } else {
                    kept_indices.push(idx);
                }
            }
        }

        OUTGOING_ACTIVITIES.store(shown, Ordering::Release);

        let next_status = transform_outbound_presence_status(raw.status, has_playing_game);
        if !filtered_any && next_status == raw.status {
            return false;
        }

        copy.status = next_status;
        if filtered_any {
            // Bitwise-copy only kept elements into a temporary 8-byte-aligned read-only buffer
            // (`orig` only borrows `&PresenceUpdate` and never drops or reallocates `activities`).
            filtered_buf.resize(kept_indices.len() * RAW_ACTIVITY_U64S, 0);
            let dst_base = filtered_buf.as_mut_ptr().cast::<u8>();
            for (dst_idx, src_idx) in kept_indices.iter().enumerate() {
                // SAFETY: `src_idx < raw.activities_len`, `dst_idx < kept_indices.len()`,
                // and `filtered_buf` is freshly allocated (non-overlapping) and 8-byte aligned.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        raw.activities_ptr.add(src_idx * RAW_ACTIVITY_STRIDE),
                        dst_base.add(dst_idx * RAW_ACTIVITY_STRIDE),
                        RAW_ACTIVITY_STRIDE,
                    );
                }
            }
            copy.activities_ptr = if kept_indices.is_empty() {
                // Use an 8-byte-aligned dangling pointer so `&[Activity]` with len 0 is sound.
                std::ptr::NonNull::<u64>::dangling().as_ptr().cast::<u8>()
            } else {
                filtered_buf.as_ptr().cast::<u8>()
            };
            copy.activities_len = kept_indices.len();
            copy.activities_cap = kept_indices.len();
        }
        true
    }))
    .unwrap_or(false);

    if rewritten {
        // SAFETY: `copy` and `filtered_buf` remain live for the duration of `orig(&copy)`.
        unsafe { orig(sret, (&raw const copy).cast::<u8>()) };
    } else {
        // SAFETY: Forwarding original host arguments to the trampoline.
        unsafe { orig(sret, presence) };
    }
    sret
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One `Activity` with an `Arc<str>` name laid out like Discord's (`ArcInner` counters first).
    fn fake_activity(kind: u8, name: &str, app_id: Option<u64>) -> (Vec<u64>, Vec<u64>) {
        let mut arc = vec![1u64, 1u64];
        let mut text = name.as_bytes().to_vec();
        text.resize(text.len().next_multiple_of(8), 0);
        arc.extend(text.chunks(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())));
        let mut elem = vec![0u64; RAW_ACTIVITY_U64S];
        if let Some(id) = app_id {
            elem[RAW_ACTIVITY_APP_ID_OFF / 8] = 1;
            elem[RAW_ACTIVITY_APP_ID_OFF / 8 + 1] = id;
        }
        elem[RAW_ACTIVITY_NAME_OFF / 8] = arc.as_ptr() as u64;
        elem[RAW_ACTIVITY_NAME_OFF / 8 + 1] = name.len() as u64;
        let bytes = elem.as_mut_ptr().cast::<u8>();
        // SAFETY: `RAW_ACTIVITY_KIND_OFF < RAW_ACTIVITY_STRIDE`, inside `elem`.
        unsafe { *bytes.add(RAW_ACTIVITY_KIND_OFF) = kind };
        (elem, arc)
    }

    #[test]
    fn activity_name_is_read_after_the_arc_counters() {
        let (elem, _arc) = fake_activity(2, "Spotify", None);
        // SAFETY: `elem` is a fully initialized fake `Activity`.
        let (kind, name, app_id) = unsafe { read_activity(elem.as_ptr().cast()) };
        assert_eq!((kind, name, app_id), (2, "Spotify", None));

        let (elem, _arc) = fake_activity(0, "Lab Game", Some(1_108_588_077_900_898_414));
        // SAFETY: `elem` is a fully initialized fake `Activity`.
        let (kind, name, app_id) = unsafe { read_activity(elem.as_ptr().cast()) };
        assert_eq!((kind, name, app_id), (0, "Lab Game", Some(1_108_588_077_900_898_414)));
    }

    #[test]
    fn spotify_and_other_activities_are_told_apart() {
        let own = (Some(7), Some(8));
        assert_eq!(activity_flags(2, "Spotify", None, own), SPOTIFY_SHOWN | OTHER_ACTIVITY_SHOWN);
        assert_eq!(activity_flags(2, "Spotify", Some(9), own), OTHER_ACTIVITY_SHOWN);
        assert_eq!(activity_flags(0, "Lab Game", Some(9), own), OTHER_ACTIVITY_SHOWN);
        assert_eq!(activity_flags(2, "Music", Some(8), own), 0);
        assert_eq!(activity_flags(0, "My Status", Some(7), own), 0);
        assert_eq!(activity_flags(4, "Custom Status", None, own), 0);
    }

    #[test]
    fn phencord_rpc_activities_are_not_games() {
        let own = (Some(7), Some(8));
        assert!(is_detected_game(0, None, own));
        assert!(is_detected_game(0, Some(9), own));
        assert!(!is_detected_game(0, Some(7), own));
        assert!(!is_detected_game(0, Some(8), own));
        assert!(!is_detected_game(2, Some(9), own));
        assert!(is_detected_game(0, Some(7), (None, None)));
    }

    #[test]
    fn filtered_activity_pointers_are_8_byte_aligned() {
        let empty = std::ptr::NonNull::<u64>::dangling().as_ptr().cast::<u8>();
        assert!((empty as usize).is_multiple_of(8));
        let buf = vec![0u64; RAW_ACTIVITY_U64S * 2];
        assert!((buf.as_ptr().cast::<u8>() as usize).is_multiple_of(8));
        assert_eq!(buf.len() * std::mem::size_of::<u64>(), RAW_ACTIVITY_STRIDE * 2);
    }
}

