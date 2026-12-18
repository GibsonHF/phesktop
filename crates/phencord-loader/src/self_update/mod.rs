//! Native in-place self-updater orchestration: downloads & SHA-256-verifies the platform
//! release archive with streaming progress, extracts and stages the updated loader, swaps it
//! in place, and restarts Discord cleanly without ever launching the standalone GUI installer.

mod check;
mod phoenix_info;
mod platform;
mod prompt;
#[forbid(unsafe_code)]
mod swap;

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use phencord_backdrop::toast::{update_prompt_status, PromptProgress};
use phencord_common::config::UpdateConfig;
use phencord_common::{PhencordConfig, PhencordPaths};
use phencord_updater::{
    check_release, download_verified_archive_asset_with_progress, ensure_update_target,
    extract_release_archive, set_banner, UpdateChannel, BUILD_CHANNEL, BUILD_COMMIT,
    CURRENT_VERSION,
};

pub(crate) use check::run_full_update_check;
use check::should_prompt_at_startup;
#[cfg(test)]
use check::{handle_prompt_dismiss, DismissTarget};
pub(crate) use phoenix_info::detect_installed_phoenix;
pub(crate) use prompt::present_banner_prompt;

use crate::{gpui, native_input};

static UPDATE_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static UPDATE_STATUS: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

struct InFlightGuard {
    armed: bool,
}

impl InFlightGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if self.armed {
            UPDATE_IN_FLIGHT.store(false, Ordering::Release);
        }
    }
}

pub(crate) fn is_update_in_flight() -> bool {
    UPDATE_IN_FLIGHT.load(Ordering::Acquire)
}

pub(crate) fn current_update_status() -> Option<String> {
    UPDATE_STATUS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Clears any stale error status after a fresh update check (no-op while an update is active).
pub(crate) fn clear_update_status() {
    if !is_update_in_flight() {
        *UPDATE_STATUS
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
}

fn broadcast_progress(text: &str, progress: PromptProgress, is_error: bool, busy: bool) {
    *UPDATE_STATUS
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = if busy || is_error {
        Some(text.to_owned())
    } else {
        None
    };
    update_prompt_status(text, progress, is_error, busy);
    gpui::set_updater_notice(text.to_owned());
    native_input::schedule_ui_refresh();
}

/// Formats streaming byte progress into a `PromptProgress` + status meta string.
pub(crate) fn format_download_progress(
    version: &str,
    downloaded: u64,
    total: Option<u64>,
) -> (String, PromptProgress) {
    const MIB: f64 = 1024.0 * 1024.0;
    let label = format!("Downloading {version}...");
    match total {
        Some(t) if t > 0 => {
            let frac = (downloaded as f64 / t as f64).clamp(0.0, 1.0);
            let pct = (frac * 100.0).round() as u32;
            let meta = format!("{pct}% · {:.1} / {:.1} MB", downloaded as f64 / MIB, t as f64 / MIB);
            (
                label,
                PromptProgress::Determinate {
                    fraction: frac as f32,
                    meta: Some(meta),
                },
            )
        }
        _ => (
            format!("Downloading {version}... ({:.1} MB)", downloaded as f64 / MIB),
            PromptProgress::Indeterminate,
        ),
    }
}

/// Removes leftover staged-update files and Windows `.phencord-old` DLL backups on startup.
pub(crate) fn cleanup_stale_update_artifacts(paths: &PhencordPaths) {
    let raw_stage = paths.cache_dir.join("staged-update");
    if !fs::symlink_metadata(&raw_stage).is_ok_and(|m| m.file_type().is_symlink()) {
        if let Some(stage_dir) = paths.resolve_contained("cache/staged-update") {
            if stage_dir.is_dir()
                && !fs::symlink_metadata(&stage_dir).is_ok_and(|m| m.file_type().is_symlink())
            {
                let _ = fs::remove_dir_all(&stage_dir);
            }
        }
    }
    #[cfg(target_os = "windows")]
    if let Ok(live) = platform::current_loader_path() {
        if let (Some(parent), Some(fname)) =
            (live.parent(), live.file_name().and_then(|n| n.to_str()))
        {
            let prefix = format!("{fname}.phencord-old");
            let legacy = format!("{fname}.old");
            if let Ok(entries) = fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let name_str = name.to_string_lossy();
                    if name_str == legacy || name_str.starts_with(&prefix) {
                        let p = entry.path();
                        if fs::symlink_metadata(&p)
                            .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
                        {
                            let _ = fs::remove_file(p);
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn format_version_pill(version: &str, channel: UpdateChannel) -> String {
    let trimmed = version.trim();
    if trimmed.is_empty() {
        return channel.label().to_owned();
    }
    let prefixed = if trimmed.starts_with('v')
        || trimmed.starts_with('V')
        || trimmed.starts_with("nightly")
    {
        trimmed.to_owned()
    } else {
        format!("v{trimmed}")
    };
    format!("{prefixed} · {}", channel.label())
}

/// Spawns the delayed startup update & Discord Phoenix compatibility check.
pub(crate) fn spawn_startup_update_check(paths: PhencordPaths, upd_cfg: UpdateConfig) {
    let _ = std::thread::Builder::new()
        .name("phencord-updater".to_owned())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            let channel = UpdateChannel::parse(&upd_cfg.channel);
            let banner = run_full_update_check(&paths, &upd_cfg);
            let show_prompt = should_prompt_at_startup(&banner, upd_cfg.notify_on_update);
            let banner_for_prompt = banner.clone();
            set_banner(banner);
            if show_prompt {
                present_banner_prompt(paths, &banner_for_prompt, channel, false);
            }
        });
}

/// Starts a guarded background native in-place self-update (download -> SHA-256 -> extract ->
/// atomic library swap -> automatic Discord restart). Returns `false` if one is already running.
pub(crate) fn start_native_update(paths: PhencordPaths) -> bool {
    if UPDATE_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }

    broadcast_progress(
        "Checking latest release...",
        PromptProgress::Indeterminate,
        false,
        true,
    );

    let spawn_res = std::thread::Builder::new()
        .name("phencord-self-update".to_owned())
        .spawn(move || {
            let mut guard = InFlightGuard { armed: true };
            if let Err(err) = run_native_update(&paths) {
                let msg = format!("Update failed: {err}");
                log::warn!("self_update: {msg}");
                // Release `UPDATE_IN_FLIGHT` BEFORE refreshing Settings UI so the button re-enables immediately.
                drop(guard);
                broadcast_progress(&msg, PromptProgress::Hidden, true, false);
                return;
            }
            guard.disarm();
            platform::request_graceful_quit();
        });

    if spawn_res.is_err() {
        UPDATE_IN_FLIGHT.store(false, Ordering::Release);
        broadcast_progress(
            "Update failed: could not start updater thread",
            PromptProgress::Hidden,
            true,
            false,
        );
        return false;
    }
    true
}

fn run_native_update(paths: &PhencordPaths) -> Result<(), String> {
    let live_loader = platform::current_loader_path().map_err(|e| format!("{e:#}"))?;
    let relaunch_target = platform::current_relaunch_target().map_err(|e| format!("{e:#}"))?;

    let cfg = PhencordConfig::load_or_default(&paths.config_file).unwrap_or_default();
    let channel = UpdateChannel::parse(&cfg.updates.channel);
    let rel = check_release(&cfg.updates.github_repo, channel).map_err(|e| format!("{e:#}"))?;
    ensure_update_target(CURRENT_VERSION, BUILD_COMMIT, BUILD_CHANNEL, channel, &rel)
        .map_err(|e| format!("{e:#}"))?;

    let ver_label = if rel.version.starts_with('v') || rel.version.starts_with("nightly") {
        rel.version.clone()
    } else {
        format!("v{}", rel.version)
    };

    let (archive_name, archive_bytes) =
        download_verified_archive_asset_with_progress(&rel, |done, total| {
            let (text, prog) = format_download_progress(&ver_label, done, total);
            broadcast_progress(&text, prog, false, true);
        })
        .map_err(|e| format!("{e:#}"))?;

    broadcast_progress(
        "Verifying SHA-256 & extracting...",
        PromptProgress::Indeterminate,
        false,
        true,
    );
    let extracted =
        extract_release_archive(&archive_name, &archive_bytes).map_err(|e| format!("{e:#}"))?;
    let staged = swap::stage_extracted_update(paths, &extracted).map_err(|e| format!("{e:#}"))?;

    broadcast_progress(
        "Verified. Restarting Discord...",
        PromptProgress::Complete,
        false,
        true,
    );
    std::thread::sleep(Duration::from_millis(320));

    swap::apply_and_schedule_relaunch(&staged, &live_loader, &relaunch_target)
        .map_err(|e| format!("{e:#}"))?;
    Ok(())
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
