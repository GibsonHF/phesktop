//! Cross-platform event-driven custom wallpaper backdrop engine for Discord Phoenix.
//!
//! Draws only when the wallpaper, settings, or window bounds change (~0% CPU and GPU in idle).

#[forbid(unsafe_code)]
pub mod picture;
#[cfg(any(target_os = "windows", test))]
#[forbid(unsafe_code)]
pub(crate) mod render_cpu;
pub mod toast;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(all(unix, not(target_os = "macos")))]
#[forbid(unsafe_code)]
mod linux;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use anyhow::Result;
use phencord_common::{BackdropConfig, PhencordPaths};

pub use picture::DecodedImage;

/// Serializes drawn-state transitions and callback delivery so concurrent threads
/// never deliver out-of-order notifications, while keeping `is_drawn()` lock-free.
struct DrawnState {
    drawn: AtomicBool,
    notify_lock: Mutex<bool>,
    callback: OnceLock<fn(bool)>,
}

impl DrawnState {
    const fn new() -> Self {
        Self {
            drawn: AtomicBool::new(false),
            notify_lock: Mutex::new(false),
            callback: OnceLock::new(),
        }
    }

    fn set_callback(&self, cb: fn(bool)) {
        let _ = self.callback.set(cb);
    }

    fn is_drawn(&self) -> bool {
        self.drawn.load(Ordering::Acquire)
    }

    fn set_drawn(&self, v: bool) {
        let mut guard = self
            .notify_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *guard == v {
            return;
        }
        *guard = v;
        self.drawn.store(v, Ordering::Release);
        if let Some(&cb) = self.callback.get() {
            cb(v);
        }
    }
}

static DRAWN_STATE: DrawnState = DrawnState::new();

/// Registers a callback invoked whenever the OS backdrop transitions between drawn and not-drawn.
pub fn set_drawn_callback(cb: fn(bool)) {
    DRAWN_STATE.set_callback(cb);
}

/// Returns true only after the OS backdrop backend has successfully presented a frame
/// behind Discord's GPUI layer.
pub fn is_drawn() -> bool {
    DRAWN_STATE.is_drawn()
}

pub(crate) fn set_drawn(v: bool) {
    DRAWN_STATE.set_drawn(v);
}

fn disable_backend() {
    set_drawn(false);
    #[cfg(target_os = "macos")]
    macos::disable();
    #[cfg(target_os = "windows")]
    windows::disable();
    #[cfg(all(unix, not(target_os = "macos")))]
    linux::disable();
}

/// Rejects UNC (`\\`, `//`, `\/`, `/\`) and Windows device namespace paths so untrusted
/// configs cannot trigger outbound SMB/NTLM access or device opens.
fn is_disallowed_unc_or_device_path(raw: &str) -> bool {
    #[cfg(not(target_os = "windows"))]
    {
        matches!(raw.as_bytes(), [b'\\' | b'/', b'\\' | b'/', ..])
    }
    #[cfg(target_os = "windows")]
    {
        use std::path::{Component, Prefix};
        matches!(raw.as_bytes(), [b'\\' | b'/', b'\\' | b'/', ..])
            || matches!(
                std::path::Path::new(raw).components().next(),
                Some(Component::Prefix(prefix))
                    if matches!(
                        prefix.kind(),
                        Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_)
                    )
            )
    }
}

/// Applies or updates the wallpaper backdrop configuration.
/// Safe to call repeatedly on hot-reload; does nothing expensive when unchanged.
pub fn apply(paths: &PhencordPaths, cfg: &BackdropConfig) -> Result<()> {
    if !cfg.enabled {
        disable_backend();
        return Ok(());
    }

    let trimmed = match cfg.image.as_deref().map(str::trim) {
        Some(t) if !t.is_empty() => t,
        _ => {
            disable_backend();
            return Ok(());
        }
    };

    let res = apply_image(paths, cfg, trimmed);
    if res.is_err() {
        disable_backend();
    }
    res
}

fn apply_image(paths: &PhencordPaths, cfg: &BackdropConfig, trimmed: &str) -> Result<()> {
    if is_disallowed_unc_or_device_path(trimmed) {
        anyhow::bail!("disallowed UNC backdrop path: {trimmed}");
    }
    let p = std::path::Path::new(trimmed);
    let img_path = if p.is_absolute() {
        p.to_path_buf()
    } else {
        paths
            .resolve_contained(trimmed)
            .ok_or_else(|| anyhow::anyhow!("disallowed backdrop path: {trimmed}"))?
    };

    let meta = std::fs::metadata(&img_path)
        .map_err(|e| anyhow::anyhow!("backdrop image not found: {} ({e})", img_path.display()))?;
    if !meta.is_file() {
        anyhow::bail!(
            "backdrop path is not a regular file: {}",
            img_path.display()
        );
    }

    let decoded = picture::load_picture(&img_path)?;
    log::info!(
        "backdrop: decoded {} ({}x{}, {:.1} MiB RGBA)",
        img_path.display(),
        decoded.width,
        decoded.height,
        decoded.rgba.len() as f64 / (1024.0 * 1024.0)
    );

    #[cfg(target_os = "macos")]
    {
        macos::update(decoded, cfg.clone())?;
    }
    #[cfg(target_os = "windows")]
    {
        windows::update(decoded, cfg.clone())?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        linux::update(decoded, cfg.clone())?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    static GLOBAL_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn rejects_unc_mixed_slash_and_directory_paths() {
        let _lock = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let tmp = std::env::temp_dir().join(format!("phencord-bd-lib-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let paths = PhencordPaths::from_root(tmp.clone());

        for bad in [
            r"\\server\share\wall.png",
            "//server/share/wall.png",
            r"\/server\share\wall.png",
            r"/\server\share\wall.png",
        ] {
            set_drawn(true);
            let cfg = BackdropConfig {
                enabled: true,
                image: Some(bad.to_owned()),
                ..Default::default()
            };
            assert!(apply(&paths, &cfg).is_err(), "expected UNC rejection for {bad}");
            assert!(!is_drawn(), "failed apply must clear drawn state");
        }

        // Directory is not a regular file.
        set_drawn(true);
        let cfg = BackdropConfig {
            enabled: true,
            image: Some(tmp.to_string_lossy().into_owned()),
            ..Default::default()
        };
        assert!(apply(&paths, &cfg).is_err());
        assert!(!is_drawn());

        // Clearing image while enabled must disable and clear drawn state.
        set_drawn(true);
        let empty_cfg = BackdropConfig {
            enabled: true,
            image: Some("   ".to_owned()),
            ..Default::default()
        };
        assert!(apply(&paths, &empty_cfg).is_ok());
        assert!(!is_drawn());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn drawn_callback_fires_on_state_transitions() {
        use std::sync::atomic::AtomicUsize;

        let _lock = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        static EVENTS: AtomicUsize = AtomicUsize::new(0);
        fn on_change(_drawn: bool) {
            EVENTS.fetch_add(1, Ordering::AcqRel);
        }

        set_drawn(false);
        set_drawn_callback(on_change);
        let before = EVENTS.load(Ordering::Acquire);
        set_drawn(false);
        assert_eq!(EVENTS.load(Ordering::Acquire), before);
        set_drawn(true);
        assert!(is_drawn());
        assert_eq!(EVENTS.load(Ordering::Acquire), before + 1);
        set_drawn(true);
        assert_eq!(EVENTS.load(Ordering::Acquire), before + 1);
        set_drawn(false);
        assert!(!is_drawn());
        assert_eq!(EVENTS.load(Ordering::Acquire), before + 2);
    }

    #[test]
    fn drawn_state_delivers_serialized_final_state_under_contention() {
        use std::sync::Arc;

        static OBSERVED: Mutex<Vec<bool>> = Mutex::new(Vec::new());
        fn record(v: bool) {
            OBSERVED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(v);
        }

        let state = Arc::new(DrawnState::new());
        state.set_callback(record);
        OBSERVED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();

        let s1 = Arc::clone(&state);
        let s2 = Arc::clone(&state);
        let t1 = std::thread::spawn(move || {
            for _ in 0..200 {
                s1.set_drawn(true);
            }
        });
        let t2 = std::thread::spawn(move || {
            for _ in 0..200 {
                s2.set_drawn(false);
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();

        let log = OBSERVED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        // Every delivered callback must strictly alternate (no duplicate/reordered edges)
        // and the last delivered callback must match `state.is_drawn()`.
        for pair in log.windows(2) {
            assert_ne!(pair[0], pair[1], "callback sequence must strictly alternate");
        }
        if let Some(&last) = log.last() {
            assert_eq!(last, state.is_drawn());
        } else {
            assert!(!state.is_drawn());
        }
    }
}
