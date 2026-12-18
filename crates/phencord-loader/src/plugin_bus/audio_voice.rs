//! Native sound playback, voice volume booster, call idle, voice-join guard, and experiments detours.

use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::Ordering;

use super::client_actions::{is_row_click_join, take_message_alert};
use super::{
    ACTIVE_CALL_IDLE, ACTIVE_SOUND, ACTIVE_VOICE_JOIN, ACTIVE_VOICE_VOLUME, ORIG_CALL_IDLE_POLL,
    ORIG_REMOTE_VOLUME, ORIG_SOUND_CMD_SEND, ORIG_VOICE_JOIN_GUARD,
};

/// Whether `name` is the in-app sound of a new message (stock or a sound pack's `<pack>_message1`).
pub fn is_message_sound(name: &str) -> bool {
    matches!(name, "message1" | "message2" | "message3" | "discodo") || name.ends_with("_message1")
}

/// Evaluates active sound plugins (`SecretRingToneEnabler`, `OnePingPerDM`, `NotificationVolume`)
/// for an in-app sound playback command. Returns `(optional_new_static_name, effective_volume)`.
///
/// `message` is the channel and message of the alert a message sound belongs to, when known.
pub fn process_sound_play(
    name: &str,
    volume: f32,
    message: Option<(u64, u64)>,
) -> (Option<&'static str>, f32) {
    let mut next_name: Option<&'static str> = None;
    let mut next_vol = if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let rt = crate::plugins::voice_audio::secret_ringtone_state();
    if rt.enabled && name.starts_with("call_ringing") {
        if rt.only_snow {
            if name != "call_ringing_snow_halation" {
                next_name = Some("call_ringing_snow_halation");
            }
        } else if name == "call_ringing" {
            next_name = Some("call_ringing_beat");
        }
    }

    if let Some((channel_id, message_id)) = message {
        if is_message_sound(name)
            && crate::plugins::notifications_state::should_mute_message_ping(channel_id, message_id)
        {
            return (next_name, 0.0);
        }
    }

    let nv = crate::plugins::voice_audio::notification_volume_state();
    if nv.enabled {
        let factor = (nv.volume_percent / 100.0).clamp(0.0, 1.0) as f32;
        next_vol = (next_vol * factor).clamp(0.0, 1.0);
    }

    (next_name, next_vol)
}

/// Sound name of a one-shot command path `sounds/<name>.mp3`.
pub fn one_shot_sound_name(path: &[u8]) -> Option<&str> {
    let name = path.strip_prefix(b"sounds/")?.strip_suffix(b".mp3")?;
    if name.is_empty()
        || !name
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    {
        return None;
    }
    std::str::from_utf8(name).ok()
}

#[repr(C, align(16))]
struct SoundCmdScratch([u8; 0x80]);

/// `SoundCmd::SetRinging` (tag 0): name `&'static str` at `+0x08`/`+0x10`, volume `f32` at `+0x18`.
const TAG_SET_RINGING: u8 = 0;
/// `SoundCmd::Play` (tag 1, every one-shot in-app sound), read only where [`ONE_SHOT`] is known.
const TAG_PLAY_ONE_SHOT: u8 = 1;

/// Offsets in `SoundCmd::Play` of the volume `f32` and of the pointer and length of the asset path
/// `String` `sounds/<name>.mp3`.
struct OneShotLayout {
    volume: usize,
    path_ptr: usize,
    path_len: usize,
}

/// The one-shot layout on the clients where it was checked (Discord 2.0.101081):
/// - Windows x64: the constructor (`0x7f9993c`) writes the volume to `+0x04` and moves
///   `format!("sounds/{}.mp3")` to `+0x38` (capacity, pointer, length); the lab client's message
///   and join sounds were read and scaled this way.
/// - macOS arm64, from the disassembly: the constructor (`0x4ab2438`) writes tag 1, the volume to
///   `+0x04` and the path to `+0x38`; the player's tag 1 arm (`0x4ba2e20`) plays the volume from
///   `+0x04` with the path `&str` taken from `+0x40`/`+0x48`; its drop (`0x4ba3fe8` -> `0x358cabc`)
///   frees the pointer at `+0x40` with the capacity at `+0x38`.
///
/// Intel Macs and Windows on Arm were not checked, so their one-shots pass untouched.
const ONE_SHOT: Option<OneShotLayout> = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some(OneShotLayout {
        volume: 0x48,
        path_ptr: 0x20,
        path_len: 0x28,
    })
} else if cfg!(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)) {
    Some(OneShotLayout {
        volume: 0x04,
        path_ptr: 0x40,
        path_len: 0x48,
    })
} else {
    None
};

const NICHE_TAGS: bool = cfg!(target_os = "linux");
const NICHE_TAG_BASE: u64 = 0x8000_0000_0000_0000;
const UNTAGGED: u8 = u8::MAX;

unsafe fn sound_cmd_tag(cmd: *const u8) -> u8 {
    if !NICHE_TAGS {
        return unsafe { *cmd };
    }
    let word = unsafe { cmd.cast::<u64>().read_unaligned() };
    match word.checked_sub(NICHE_TAG_BASE) {
        Some(tag) if tag < UNTAGGED as u64 => tag as u8,
        _ => UNTAGGED,
    }
}

/// Reads `(tag, name, volume, volume offset)` of a ring, or of a one-shot where its layout is
/// known, `None` for every other command.
///
/// # Safety
/// `cmd` must point to a live `SoundCmd` of at least `0x50` bytes.
unsafe fn read_sound_cmd<'a>(cmd: *const u8) -> Option<(u8, &'a str, f32, usize)> {
    // SAFETY: The caller guarantees `cmd` is a live `SoundCmd`; every field read below lies inside
    // the variant selected by the tag byte, and slices are bounded and validated before use.
    unsafe {
        let tag = sound_cmd_tag(cmd);
        let (ptr, len, vol_off) = match (tag, ONE_SHOT) {
            (TAG_SET_RINGING, _) => (
                cmd.add(0x08).cast::<*const u8>().read_unaligned(),
                cmd.add(0x10).cast::<usize>().read_unaligned(),
                0x18,
            ),
            (TAG_PLAY_ONE_SHOT, Some(layout)) => (
                cmd.add(layout.path_ptr).cast::<*const u8>().read_unaligned(),
                cmd.add(layout.path_len).cast::<usize>().read_unaligned(),
                layout.volume,
            ),
            _ => return None,
        };
        let volume = cmd.add(vol_off).cast::<f32>().read_unaligned();
        if ptr.is_null() || !(1..=128).contains(&len) || !(0.0..=2.0).contains(&volume) {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr, len);
        let name = if tag == TAG_SET_RINGING {
            if !bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
            {
                return None;
            }
            std::str::from_utf8(bytes).ok()?
        } else {
            one_shot_sound_name(bytes)?
        };
        Some((tag, name, volume, vol_off))
    }
}

pub(super) unsafe extern "C" fn detour_send_sound_cmd(
    sret: *mut c_void,
    channel: *mut c_void,
    cmd: *mut u8,
) -> *mut c_void {
    let tramp = ORIG_SOUND_CMD_SEND.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    // SAFETY: `ORIG_SOUND_CMD_SEND` was published by `attach_sret_into` for `SoundCmd` sender.
    let orig: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut u8) -> *mut c_void =
        unsafe { std::mem::transmute(tramp) };

    if !ACTIVE_SOUND.load(Ordering::Relaxed) || cmd.is_null() {
        // SAFETY: Forwarding original host arguments to the trampoline.
        unsafe { orig(sret, channel, cmd) };
        return sret;
    }

    let rewrite = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `cmd` is a non-null `SoundCmd` pointer passed by Discord Phoenix.
        let (tag, name, orig_vol, vol_off) = unsafe { read_sound_cmd(cmd) }?;
        // Only message sounds consume pending message alerts so interleaved voice/UI sounds
        // during an async OS notification hop cannot steal an alert from its own message ping.
        let message = if tag == TAG_PLAY_ONE_SHOT && is_message_sound(name) {
            take_message_alert()
        } else {
            None
        };
        let (next_name, next_vol) = process_sound_play(name, orig_vol, message);
        // A one-shot command carries asset words besides the path, so only rings are renamed.
        let next_name = next_name.filter(|_| tag == TAG_SET_RINGING);
        let vol_changed = (next_vol - orig_vol).abs() > 1e-4;
        (next_name.is_some() || vol_changed).then_some((next_name, next_vol, vol_off))
    }))
    .ok()
    .flatten();

    if let Some((next_name, next_vol, vol_off)) = rewrite {
        const COPY_LEN: usize = if cfg!(any(target_os = "macos", target_os = "linux")) {
            0x70
        } else {
            0x80
        };
        let mut copy = SoundCmdScratch([0u8; 0x80]);
        // SAFETY: `copy` is 16-byte aligned and sized >= `COPY_LEN`; replacing only the `&'static str`
        // name slice of a ring and the `f32` volume before transferring ownership to `orig`.
        unsafe {
            std::ptr::copy_nonoverlapping(cmd, copy.0.as_mut_ptr(), COPY_LEN);
            if let Some(s) = next_name {
                copy.0
                    .as_mut_ptr()
                    .add(0x08)
                    .cast::<*const u8>()
                    .write_unaligned(s.as_ptr());
                copy.0
                    .as_mut_ptr()
                    .add(0x10)
                    .cast::<usize>()
                    .write_unaligned(s.len());
            }
            copy.0
                .as_mut_ptr()
                .add(vol_off)
                .cast::<f32>()
                .write_unaligned(next_vol);
            orig(sret, channel, copy.0.as_mut_ptr());
        }
    } else {
        // SAFETY: Forwarding original host arguments to the trampoline.
        unsafe { orig(sret, channel, cmd) };
    }
    sret
}

/// Computes the effective voice user/stream volume percentage honoring `VolumeBooster`.
///
/// - When disabled: preserves stock Discord `0.0..=200.0%`.
/// - When enabled with multiplier `m` (`1..=5x`): keeps `0..=100%` unchanged and smoothly maps
///   `100..=200%` up to `100..=(200 * m)%` (capped at `1000%`).
pub fn apply_volume_booster(volume: f32) -> f32 {
    if !volume.is_finite() {
        return 0.0;
    }
    let st = crate::plugins::voice_audio::volume_booster_state();
    if !st.enabled {
        return volume.clamp(0.0, 200.0);
    }
    let mult = (st.multiplier.clamp(1.0, 5.0)) as f32;
    if volume <= 100.0 {
        volume.max(0.0)
    } else {
        (100.0 + (volume - 100.0) * (2.0 * mult - 1.0)).clamp(0.0, 1000.0)
    }
}

/// `remote_volume(sret, user_id_ptr, user_id_len, muted, volume_f32) -> sret` builds the voice
/// engine command that applies the user or stream volume Discord already clamped to `200%`, so
/// the boost reaches the engine without changing the value Discord stores in the account.
pub(super) unsafe extern "C" fn detour_remote_volume(
    sret: *mut c_void,
    user_id_ptr: *const u8,
    user_id_len: usize,
    muted: u8,
    volume: f32,
) -> *mut c_void {
    let tramp = ORIG_REMOTE_VOLUME.load(Ordering::Acquire);
    // SAFETY: `ORIG_REMOTE_VOLUME` was published by `attach_sret_into` for `remote_volume`.
    let orig: unsafe extern "C" fn(*mut c_void, *const u8, usize, u8, f32) -> *mut c_void =
        unsafe { std::mem::transmute(tramp) };
    let effective = if ACTIVE_VOICE_VOLUME.load(Ordering::Relaxed) {
        panic::catch_unwind(|| apply_volume_booster(volume)).unwrap_or(volume)
    } else {
        volume
    };
    // SAFETY: Forwarding host arguments with the boosted volume to the trampoline.
    unsafe { orig(sret, user_id_ptr, user_id_len, muted, effective) }
}

pub(super) unsafe extern "C" fn detour_call_idle_poll(pin: *mut c_void, cx: *mut c_void) -> u8 {
    let tramp = ORIG_CALL_IDLE_POLL.load(Ordering::Acquire);
    if tramp == 0 {
        return 1;
    }
    if ACTIVE_CALL_IDLE.load(Ordering::Relaxed)
        && crate::plugins::voice_audio::call_idle_policy().suppress_dm_disconnect
    {
        // `Poll::Pending` = 1 on both ARM64 & Win64 `Future::poll` -> suppresses idle kick.
        return 1;
    }
    // SAFETY: `ORIG_CALL_IDLE_POLL` was published by `attach_into` for `call_idle_poll`.
    let orig: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u8 =
        unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host `Future::poll` arguments to the trampoline.
    unsafe { orig(pin, cx) }
}

pub(super) unsafe extern "C" fn detour_voice_join_guard(
    window: *mut c_void,
    channel_id: u64,
    flag: u8,
    app: *mut c_void,
) -> u8 {
    let tramp = ORIG_VOICE_JOIN_GUARD.load(Ordering::Acquire);
    if tramp == 0 {
        return 0;
    }
    // SAFETY: `ORIG_VOICE_JOIN_GUARD` was published by `attach_into` for `voice_join_guard`.
    let orig: unsafe extern "C" fn(*mut c_void, u64, u8, *mut c_void) -> u8 =
        unsafe { std::mem::transmute(tramp) };
    // Run Discord's original check first so already-connected channels still switch views cleanly.
    // SAFETY: Forwarding original host arguments to the trampoline.
    let already_connected = unsafe { orig(window, channel_id, flag, app) };
    if already_connected != 0 {
        return already_connected;
    }
    if ACTIVE_VOICE_JOIN.load(Ordering::Relaxed) && channel_id != 0 && is_row_click_join() {
        let allow_join = panic::catch_unwind(|| {
            let cid = channel_id.to_string();
            crate::plugins::voice_audio::should_join_voice_channel_click(&cid)
        })
        .unwrap_or(true);
        if !allow_join {
            // Returning `1` cleanly skips the join closure on single click.
            return 1;
        }
    }
    0
}

/// Flags `is_page_visible` gets for `page`. Bit 0 ("is staff") unlocks Discord's built-in
/// Experiments, Build Overrides and Developer Options pages while preserving platform checks
/// for Clips/Overlay/etc. Phoenix Dev keeps the real flags.
pub(crate) fn experiments_page_flags(page: u8, flags: u64, active: bool) -> u64 {
    if active && page != crate::settings::phoenix_page() {
        flags | 1
    } else {
        flags
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn experiments_unlock_staff_pages_but_not_phoenix_dev() {
        let dev_page = crate::settings::phoenix_page();
        for page in [21, 22, 23] {
            assert_eq!(experiments_page_flags(page, 0x100, true), 0x101);
            assert_eq!(experiments_page_flags(page, 0x100, false), 0x100);
        }
        assert_eq!(experiments_page_flags(dev_page, 0x100, true), 0x100);
        assert_eq!(experiments_page_flags(dev_page, 1 << 32, true), 1 << 32);
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    mod linux_layout {
        use super::*;

        #[repr(C, align(16))]
        struct Cmd([u8; 0x70]);

        fn play_cmd(path: &'static str, volume: f32) -> Cmd {
            let mut cmd = Cmd([0; 0x70]);
            cmd.0[..8].copy_from_slice(&(NICHE_TAG_BASE + 1).to_le_bytes());
            cmd.0[0x20..0x28].copy_from_slice(&(path.as_ptr() as usize).to_le_bytes());
            cmd.0[0x28..0x30].copy_from_slice(&path.len().to_le_bytes());
            cmd.0[0x48..0x4c].copy_from_slice(&volume.to_le_bytes());
            cmd
        }

        #[test]
        fn play_one_shot_is_read_from_the_linux_offsets() {
            let cmd = play_cmd("sounds/message1.mp3", 0.5);
            let (tag, name, volume, vol_off) = unsafe { read_sound_cmd(cmd.0.as_ptr()) }.unwrap();
            assert_eq!((tag, name, volume, vol_off), (1, "message1", 0.5, 0x48));
        }

        #[test]
        fn set_ringing_is_read_from_its_own_offsets() {
            let name = "call_ringing";
            let mut cmd = Cmd([0; 0x70]);
            cmd.0[..8].copy_from_slice(&NICHE_TAG_BASE.to_le_bytes());
            cmd.0[8..16].copy_from_slice(&(name.as_ptr() as usize).to_le_bytes());
            cmd.0[16..24].copy_from_slice(&name.len().to_le_bytes());
            cmd.0[0x18..0x1c].copy_from_slice(&1.0f32.to_le_bytes());
            let (tag, read, volume, vol_off) = unsafe { read_sound_cmd(cmd.0.as_ptr()) }.unwrap();
            assert_eq!((tag, read, volume, vol_off), (0, name, 1.0, 0x18));
        }

        #[test]
        fn dataful_variants_without_a_niche_tag_are_left_alone() {
            let mut cmd = play_cmd("sounds/message1.mp3", 0.5);
            cmd.0[..8].copy_from_slice(&1u64.to_le_bytes());
            assert!(unsafe { read_sound_cmd(cmd.0.as_ptr()) }.is_none());
            cmd.0[..8].copy_from_slice(&0u64.to_le_bytes());
            assert!(unsafe { read_sound_cmd(cmd.0.as_ptr()) }.is_none());
        }
    }
}
