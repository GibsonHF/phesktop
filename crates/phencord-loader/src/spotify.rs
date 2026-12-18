//! OS-native Spotify playback controller & Now Playing bridge for `SpotifyControls`.
//!
//! Strictly lazy: performs zero OS calls when `SpotifyControls` is disabled.
//! - macOS: queries & controls `Spotify.app` via AppleScript (`osascript`), only if running.
//! - Windows: inspects the Spotify top-level window title and sends Win32 `WM_APPCOMMAND`
//!   media transport commands (`Play/Pause`, `Next`, `Previous`).

#[cfg(target_os = "linux")]
mod mpris;

#[cfg(not(test))]
use std::sync::{LazyLock, Mutex, PoisonError};
#[cfg(not(test))]
use std::time::{Duration, Instant};

use crate::plugins::permissions_rpc_dev::SpotifyTrackState;
#[cfg(not(test))]
use crate::plugins::permissions_rpc_dev::{get_spotify_track_state, set_spotify_track_state};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpotifyCommand {
    Previous,
    PlayPause,
    Next,
}

#[cfg(not(test))]
static LAST_POLL: LazyLock<Mutex<Option<Instant>>> = LazyLock::new(|| Mutex::new(None));

/// Refreshes the cached Spotify Now Playing snapshot at most once every 3 seconds
/// (non-blocking background thread so GPUI settings render never stalls).
pub fn refresh_async_if_stale() {
    #[cfg(test)]
    {}
    #[cfg(not(test))]
    {
        let should_poll = {
            let mut guard = LAST_POLL.lock().unwrap_or_else(PoisonError::into_inner);
            let stale = guard
                .map(|t| t.elapsed() >= Duration::from_secs(3))
                .unwrap_or(true);
            if stale {
                *guard = Some(Instant::now());
            }
            stale
        };
        if !should_poll {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("phencord-spotify-poll".to_owned())
            .spawn(|| {
                let previous = get_spotify_track_state();
                let state = keep_paused_track(poll_os_spotify(), previous.as_ref());
                if state != previous {
                    set_spotify_track_state(state);
                    crate::native_input::schedule_ui_refresh();
                }
            });
    }
}

/// A paused Spotify window shows no track, so keep the one seen before the pause.
fn keep_paused_track(
    state: Option<SpotifyTrackState>,
    previous: Option<&SpotifyTrackState>,
) -> Option<SpotifyTrackState> {
    let state = state?;
    if state.is_playing || !state.title.is_empty() {
        return Some(state);
    }
    match previous.filter(|prev| !prev.title.is_empty()) {
        Some(prev) => Some(SpotifyTrackState {
            is_playing: false,
            ..prev.clone()
        }),
        None => Some(state),
    }
}

/// Sends a playback transport command (`Previous`, `PlayPause`, `Next`) to the local Spotify app.
pub fn send_command(cmd: SpotifyCommand) {
    #[cfg(test)]
    {
        let _ = cmd;
    }
    #[cfg(not(test))]
    {
        let _ = std::thread::Builder::new()
            .name("phencord-spotify-cmd".to_owned())
            .spawn(move || {
                send_os_command(cmd);
                std::thread::sleep(Duration::from_millis(250));
                let previous = get_spotify_track_state();
                set_spotify_track_state(keep_paused_track(poll_os_spotify(), previous.as_ref()));
                crate::native_input::schedule_ui_refresh();
            });
    }
}

#[cfg(all(target_os = "macos", not(test)))]
const SPOTIFY_BUNDLE_ID: &str = "com.spotify.client";

#[cfg(any(target_os = "macos", test))]
fn parse_lsappinfo_pid_running(stdout: &str) -> bool {
    stdout.lines().any(|line| {
        line.trim()
            .strip_prefix("\"pid\"=")
            .and_then(|rest| rest.trim().parse::<u32>().ok())
            .is_some_and(|pid| pid > 0)
    })
}

/// Checks via LaunchServices (`lsappinfo`) whether Spotify (`com.spotify.client`) is currently
/// running before invoking `osascript`, preventing macOS from opening a "Where is Spotify?"
/// file picker when Spotify is not installed.
#[cfg(all(target_os = "macos", not(test)))]
fn is_spotify_running_macos() -> bool {
    use std::process::Command;
    let Ok(out) = Command::new("/usr/bin/lsappinfo")
        .args(["info", "-only", "pid", SPOTIFY_BUNDLE_ID])
        .output()
    else {
        return false;
    };
    out.status.success() && parse_lsappinfo_pid_running(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(all(target_os = "macos", not(test)))]
fn poll_os_spotify() -> Option<SpotifyTrackState> {
    use std::process::Command;
    if !is_spotify_running_macos() {
        return None;
    }
    const SCRIPT: &str = r#"
if application id "com.spotify.client" is running then
    tell application id "com.spotify.client"
        set st to player state as string
        if st is "stopped" then
            return ""
        end if
        set tname to name of current track
        set tartist to artist of current track
        set tid to id of current track
        set pos to (player position * 1000) as integer
        set dur to duration of current track
        return st & "|||" & tname & "|||" & tartist & "|||" & tid & "|||" & pos & "|||" & dur
    end tell
end if
"#;
    let out = Command::new("/usr/bin/osascript")
        .args(["-e", SCRIPT])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if line.is_empty() {
        return None;
    }
    let parts: Vec<&str> = line.split("|||").collect();
    if parts.len() < 6 {
        return None;
    }
    let is_playing = parts[0].eq_ignore_ascii_case("playing");
    let track_id = parts[3]
        .rsplit(':')
        .next()
        .unwrap_or("")
        .to_owned();
    Some(SpotifyTrackState {
        track_id,
        album_id: String::new(),
        artist_id: String::new(),
        title: parts[1].to_owned(),
        artist: parts[2].to_owned(),
        position_ms: parts[4].parse().unwrap_or(0),
        duration_ms: parts[5].parse().unwrap_or(0),
        is_playing,
    })
}

#[cfg(all(target_os = "macos", not(test)))]
fn send_os_command(cmd: SpotifyCommand) {
    use std::process::Command;
    if !is_spotify_running_macos() {
        return;
    }
    let action = match cmd {
        SpotifyCommand::Previous => "previous track",
        SpotifyCommand::PlayPause => "playpause",
        SpotifyCommand::Next => "next track",
    };
    let script = format!(
        r#"if application id "com.spotify.client" is running then tell application id "com.spotify.client" to {action}"#
    );
    let _ = Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .status();
}

#[cfg(all(target_os = "windows", not(test)))]
mod win_spotify {
    use std::ffi::c_void;

    use super::{SpotifyCommand, SpotifyTrackState};

    const WM_APPCOMMAND: u32 = 0x0319;
    const APPCOMMAND_MEDIA_NEXTTRACK: isize = 11 << 16;
    const APPCOMMAND_MEDIA_PREVIOUSTRACK: isize = 12 << 16;
    const APPCOMMAND_MEDIA_PLAY_PAUSE: isize = 14 << 16;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;

    type EnumWindowsProc = unsafe extern "system" fn(*mut c_void, isize) -> i32;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(lp_enum_func: EnumWindowsProc, lparam: isize) -> i32;
        fn GetWindowTextW(hwnd: *mut c_void, lp_string: *mut u16, n_max_count: i32) -> i32;
        fn GetClassNameW(hwnd: *mut c_void, lp_class_name: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        fn SendMessageTimeoutW(
            hwnd: *mut c_void,
            msg: u32,
            wparam: usize,
            lparam: isize,
            fu_flags: u32,
            u_timeout: u32,
            lpdw_result: *mut usize,
        ) -> isize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            h_process: *mut c_void,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    struct FoundSpotify {
        hwnd: *mut c_void,
        title: String,
        /// Spotify closed to the tray keeps its main window, hidden.
        hidden_hwnd: *mut c_void,
        hidden_title: String,
    }

    unsafe fn is_spotify_process(hwnd: *mut c_void) -> bool {
        let mut pid: u32 = 0;
        // SAFETY: `hwnd` is a live handle passed by `EnumWindows` and `pid` is valid writable storage.
        let _ = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == 0 {
            return false;
        }
        // SAFETY: Requesting limited read-only query access for `pid`.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        // SAFETY: `handle` is valid and `buf` has capacity `len`; `CloseHandle` always runs before returning.
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
        // SAFETY: `handle` was returned non-null by `OpenProcess` and is closed exactly once.
        let _ = unsafe { CloseHandle(handle) };
        if ok == 0 || len == 0 {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
        path.rsplit(['\\', '/'])
            .next()
            .is_some_and(|exe| exe.eq_ignore_ascii_case("spotify.exe"))
    }

    unsafe extern "system" fn enum_cb(hwnd: *mut c_void, lparam: isize) -> i32 {
        if hwnd.is_null() || lparam == 0 {
            return 1;
        }
        // SAFETY: `hwnd` is enumerated by Win32 `EnumWindows` and `lparam` points to `FoundSpotify` on caller's stack.
        unsafe {
            let visible = IsWindowVisible(hwnd) != 0;
            let mut cls = [0u16; 64];
            let clen = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
            if clen <= 0 {
                return 1;
            }
            let cls_str = String::from_utf16_lossy(&cls[..clen as usize]);
            if !cls_str.starts_with("Chrome_WidgetWin_") {
                return 1;
            }
            if !is_spotify_process(hwnd) {
                return 1;
            }
            let mut buf = [0u16; 256];
            let tlen = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if tlen <= 0 {
                return 1;
            }
            let title = String::from_utf16_lossy(&buf[..tlen as usize]);
            if title == "Spotify"
                || title == "Spotify Free"
                || title == "Spotify Premium"
                || title.contains(" - ")
            {
                let out = &mut *(lparam as *mut FoundSpotify);
                if !visible {
                    if out.hidden_hwnd.is_null() {
                        out.hidden_hwnd = hwnd;
                        out.hidden_title = title;
                    }
                    return 1;
                }
                out.hwnd = hwnd;
                out.title = title;
                return 0;
            }
        }
        1
    }

    fn find_window() -> FoundSpotify {
        let mut found = FoundSpotify {
            hwnd: std::ptr::null_mut(),
            title: String::new(),
            hidden_hwnd: std::ptr::null_mut(),
            hidden_title: String::new(),
        };
        // SAFETY: `enum_cb` only dereferences `lparam` synchronously during `EnumWindows` while `found` is live.
        unsafe {
            EnumWindows(enum_cb, (&raw mut found) as isize);
        }
        if found.hwnd.is_null() {
            found.hwnd = found.hidden_hwnd;
            found.title = std::mem::take(&mut found.hidden_title);
        }
        found
    }

    pub fn poll() -> Option<SpotifyTrackState> {
        let found = find_window();
        if found.hwnd.is_null() || found.title.is_empty() {
            return None;
        }
        if found.title.starts_with("Spotify") {
            // Paused: the window title no longer names the track.
            return Some(SpotifyTrackState::default());
        }
        let (artist, title) = found.title.split_once(" - ")?;
        Some(SpotifyTrackState {
            title: title.trim().to_owned(),
            artist: artist.trim().to_owned(),
            is_playing: true,
            ..Default::default()
        })
    }

    pub fn send(cmd: SpotifyCommand) {
        let found = find_window();
        if found.hwnd.is_null() {
            return;
        }
        let lparam = match cmd {
            SpotifyCommand::Previous => APPCOMMAND_MEDIA_PREVIOUSTRACK,
            SpotifyCommand::PlayPause => APPCOMMAND_MEDIA_PLAY_PAUSE,
            SpotifyCommand::Next => APPCOMMAND_MEDIA_NEXTTRACK,
        };
        let mut result: usize = 0;
        // SAFETY: `found.hwnd` belongs to `Spotify.exe`; `SMTO_ABORTIFHUNG` + 500ms timeout avoids stalling.
        unsafe {
            let _ = SendMessageTimeoutW(
                found.hwnd,
                WM_APPCOMMAND,
                found.hwnd as usize,
                lparam,
                SMTO_ABORTIFHUNG,
                500,
                &mut result,
            );
        }
    }
}

#[cfg(all(target_os = "windows", not(test)))]
fn poll_os_spotify() -> Option<SpotifyTrackState> {
    win_spotify::poll()
}

#[cfg(all(target_os = "windows", not(test)))]
fn send_os_command(cmd: SpotifyCommand) {
    win_spotify::send(cmd);
}

#[cfg(all(target_os = "linux", not(test)))]
fn poll_os_spotify() -> Option<SpotifyTrackState> {
    mpris::poll()
}

#[cfg(all(target_os = "linux", not(test)))]
fn send_os_command(cmd: SpotifyCommand) {
    mpris::send(cmd);
}

#[cfg(all(not(any(target_os = "macos", target_os = "windows", target_os = "linux")), not(test)))]
fn poll_os_spotify() -> Option<SpotifyTrackState> {
    None
}

#[cfg(all(not(any(target_os = "macos", target_os = "windows", target_os = "linux")), not(test)))]
fn send_os_command(_cmd: SpotifyCommand) {}

#[cfg(test)]
mod tests {
    use super::{keep_paused_track, parse_lsappinfo_pid_running, SpotifyTrackState};

    #[test]
    fn a_pause_keeps_the_last_track() {
        let playing = SpotifyTrackState {
            title: "Resonance".to_owned(),
            artist: "HOME".to_owned(),
            is_playing: true,
            ..Default::default()
        };
        let paused = keep_paused_track(Some(SpotifyTrackState::default()), Some(&playing))
            .expect("state");
        assert_eq!((paused.title.as_str(), paused.artist.as_str()), ("Resonance", "HOME"));
        assert!(!paused.is_playing);
        let unknown = keep_paused_track(Some(SpotifyTrackState::default()), None).expect("state");
        assert!(unknown.title.is_empty());
        assert_eq!(keep_paused_track(None, Some(&playing)), None);
        let next = SpotifyTrackState {
            title: "Other".to_owned(),
            ..playing.clone()
        };
        assert_eq!(keep_paused_track(Some(next.clone()), Some(&playing)), Some(next));
    }

    #[test]
    fn parses_lsappinfo_running_pid_without_false_positives() {
        assert!(parse_lsappinfo_pid_running("\"pid\"=607\n"));
        assert!(parse_lsappinfo_pid_running("  \"pid\"=4219  \n"));
        assert!(!parse_lsappinfo_pid_running(""));
        assert!(!parse_lsappinfo_pid_running("\"pid\"=[ NULL ]\n"));
        assert!(!parse_lsappinfo_pid_running("\"pid\"=0\n"));
        assert!(!parse_lsappinfo_pid_running("error: not found\n"));
    }
}
