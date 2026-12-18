//! Bounded cross-thread message-alert correlation queue and pure-safe OS notification sound policy.

use std::collections::VecDeque;
#[cfg(any(target_os = "macos", test))]
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", test))]
use super::audio_voice::is_message_sound;

/// Maximum pending message alerts retained concurrently across async notification hops.
pub(super) const MAX_PENDING_ALERTS: usize = 32;

/// Pending alerts older than this window expire so silent/aborted notifications cannot mispair.
pub(super) const MESSAGE_ALERT_MAX_AGE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PendingMessageAlert {
    pub(super) channel_id: u64,
    pub(super) message_id: u64,
    pub(super) recorded_at: Instant,
}

/// Bounded FIFO correlation queue linking `message_alert` calls to asynchronous sound playback
/// (`sound_cmd_send` or macOS `UNMutableNotificationContent::setSound:`).
#[derive(Debug)]
pub(super) struct MessageAlertQueue {
    entries: VecDeque<PendingMessageAlert>,
    max_entries: usize,
    max_age: Duration,
}

impl MessageAlertQueue {
    pub(super) fn new(max_entries: usize, max_age: Duration) -> Self {
        Self {
            entries: VecDeque::with_capacity(max_entries.min(MAX_PENDING_ALERTS)),
            max_entries: max_entries.max(1),
            max_age,
        }
    }

    fn prune(&mut self, now: Instant) {
        self.entries
            .retain(|entry| now.saturating_duration_since(entry.recorded_at) <= self.max_age);
    }

    pub(super) fn record(&mut self, channel_id: u64, message_id: u64, now: Instant) {
        self.prune(now);
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.channel_id == channel_id && e.message_id == message_id)
        {
            self.entries.remove(pos);
        }
        while self.entries.len() >= self.max_entries {
            self.entries.pop_front();
        }
        self.entries.push_back(PendingMessageAlert {
            channel_id,
            message_id,
            recorded_at: now,
        });
    }

    /// Consumes the matching unexpired alert.
    ///
    /// - When `message_hint` is supplied, requires an exact message match (and channel match if given).
    /// - When only `channel_hint` is supplied, pops the oldest alert for that exact channel and
    ///   returns `None` if absent so unrelated notifications never steal another channel's alert.
    /// - When neither hint is supplied, pops the oldest unexpired alert in FIFO order.
    pub(super) fn take_matching(
        &mut self,
        channel_hint: Option<u64>,
        message_hint: Option<u64>,
        now: Instant,
    ) -> Option<(u64, u64)> {
        self.prune(now);
        if let Some(mid) = message_hint {
            let pos = self
                .entries
                .iter()
                .position(|e| e.message_id == mid && channel_hint.is_none_or(|c| e.channel_id == c))?;
            let hit = self.entries.remove(pos)?;
            return Some((hit.channel_id, hit.message_id));
        }
        if let Some(cid) = channel_hint {
            let pos = self.entries.iter().position(|e| e.channel_id == cid)?;
            let hit = self.entries.remove(pos)?;
            return Some((hit.channel_id, hit.message_id));
        }
        self.entries
            .pop_front()
            .map(|hit| (hit.channel_id, hit.message_id))
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

static PENDING_MESSAGE_ALERTS: LazyLock<Mutex<MessageAlertQueue>> =
    LazyLock::new(|| Mutex::new(MessageAlertQueue::new(MAX_PENDING_ALERTS, MESSAGE_ALERT_MAX_AGE)));

/// Records `(channel_id, message_id)` for a message alert about to produce a sound.
pub(super) fn record_message_alert(channel_id: u64, message_id: u64) {
    PENDING_MESSAGE_ALERTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .record(channel_id, message_id, Instant::now());
}

/// Pops the oldest unexpired message alert in FIFO order.
pub(super) fn take_message_alert() -> Option<(u64, u64)> {
    PENDING_MESSAGE_ALERTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take_matching(None, None, Instant::now())
}

/// Pops an unexpired message alert correlated by optional channel/message hints.
#[cfg(any(target_os = "macos", test))]
pub(super) fn take_message_alert_matching(
    channel_hint: Option<u64>,
    message_hint: Option<u64>,
) -> Option<(u64, u64)> {
    PENDING_MESSAGE_ALERTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take_matching(channel_hint, message_hint, Instant::now())
}

/// Clears all pending message alerts (e.g. when `OnePingPerDM` is disabled or during test reset).
pub(super) fn clear_message_alerts() {
    PENDING_MESSAGE_ALERTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

/// Extracts a non-zero numeric Discord channel snowflake from a notification `threadIdentifier`.
#[cfg(any(target_os = "macos", test))]
pub(super) fn parse_channel_id_from_thread_id(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = strip_ascii_prefix_any(
        trimmed,
        &["channel:", "channel_", "channel-", "dm:", "dm_", "dm-"],
    )
    .unwrap_or(trimmed);
    if candidate.is_empty() || !candidate.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id = candidate.parse::<u64>().ok()?;
    (id != 0).then_some(id)
}

#[cfg(any(target_os = "macos", test))]
fn strip_ascii_prefix_any<'a>(s: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    for prefix in prefixes {
        if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
            return Some(&s[prefix.len()..]);
        }
    }
    None
}

/// Validates that a notification sound resource filename is a plain basename without traversal.
#[cfg(any(target_os = "macos", test))]
pub(super) fn is_safe_bundle_sound_filename(raw_name: &str) -> bool {
    if raw_name.is_empty() || raw_name.len() > 128 || raw_name.starts_with('.') {
        return false;
    }
    if raw_name.contains("..") {
        return false;
    }
    raw_name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Strips Discord Phoenix's staged `~/Library/Sounds/` wrapper:
/// `discord-phoenix-<bundle_name>-<16hex>` -> `<bundle_name>`.
#[cfg(any(target_os = "macos", test))]
fn strip_staged_phoenix_wrapper(stem: &str) -> &str {
    const PREFIX: &str = "discord-phoenix-";
    if stem.len() <= PREFIX.len() || !stem[..PREFIX.len()].eq_ignore_ascii_case(PREFIX) {
        return stem;
    }
    let rest = &stem[PREFIX.len()..];
    if rest.len() > 17 {
        let split = rest.len() - 17;
        if rest.as_bytes()[split] == b'-'
            && rest[split + 1..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return &rest[..split];
        }
    }
    rest
}

/// Resolves a macOS `UNNotificationSound` filename (staged `discord-phoenix-discord_<name>-<16hex>.m4a`
/// or plain `discord_<name>.caf`) to the bundle resource stem (e.g. `"discord_message1"`).
#[cfg(any(target_os = "macos", test))]
pub(super) fn bundle_sound_resource_name(raw_name: &str) -> Option<&str> {
    if !is_safe_bundle_sound_filename(raw_name) {
        return None;
    }
    let mut stem = raw_name;
    for ext in [".caf", ".m4a", ".wav", ".mp3", ".aiff"] {
        if stem.len() > ext.len() && stem[stem.len() - ext.len()..].eq_ignore_ascii_case(ext) {
            stem = &stem[..stem.len() - ext.len()];
            break;
        }
    }
    stem = strip_staged_phoenix_wrapper(stem);
    if stem.is_empty()
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    Some(stem)
}

/// Normalizes a macOS `UNNotificationSound` resource name (e.g.
/// `"discord-phoenix-discord_message1-0123456789abcdef.m4a"` or `"discord_message1.caf"`)
/// into Discord's logical sound name (e.g. `"message1"`).
#[cfg(any(target_os = "macos", test))]
pub(super) fn os_notification_sound_name(raw_name: &str) -> Option<&str> {
    let mut stem = bundle_sound_resource_name(raw_name)?;
    if stem.len() > 8 && stem[..8].eq_ignore_ascii_case("discord_") {
        stem = &stem[8..];
    }
    (!stem.is_empty()).then_some(stem)
}

/// Resolves a staged sound file strictly inside `sounds_dir` (e.g. `~/Library/Sounds/`),
/// rejecting path traversal, subdirectories, and symlinks pointing outside `sounds_dir`.
#[cfg(any(target_os = "macos", test))]
pub(super) fn resolve_staged_library_sound_path(sounds_dir: &Path, raw_name: &str) -> Option<PathBuf> {
    if !is_safe_bundle_sound_filename(raw_name) {
        return None;
    }
    let canon_dir = std::fs::canonicalize(sounds_dir).ok()?;
    let candidate = canon_dir.join(raw_name);
    let canon_file = std::fs::canonicalize(&candidate).ok()?;
    if canon_file.parent() != Some(canon_dir.as_path()) || !canon_file.is_file() {
        return None;
    }
    Some(canon_file)
}

/// Whether an OS notification sound should consume a pending message alert for `OnePingPerDM`.
#[cfg(any(target_os = "macos", test))]
pub(super) fn should_consume_alert_for_os_sound(
    raw_sound_name: Option<&str>,
    channel_hint: Option<u64>,
) -> bool {
    match raw_sound_name {
        Some(raw) => os_notification_sound_name(raw).is_some_and(is_message_sound),
        None => channel_hint.is_some(),
    }
}

/// Action taken by the macOS `-[UNMutableNotificationContent setSound:]` hook.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum OsNotificationSoundAction {
    /// Forward the original `UNNotificationSound` untouched.
    PassThrough,
    /// Clear the OS notification sound (`nil`) and play nothing.
    Suppress,
    /// Clear the unscalable OS notification sound (`nil`) and replay the bundled sound scaled.
    ReplaceWithScaled { volume: f32 },
}

/// Computes how macOS `setSound:` should handle a notification sound given active plugin policy.
#[cfg(any(target_os = "macos", test))]
pub(super) fn decide_os_notification_sound(
    one_ping_muted: bool,
    notif_volume_enabled: bool,
    notif_volume_percent: f64,
) -> OsNotificationSoundAction {
    if one_ping_muted {
        return OsNotificationSoundAction::Suppress;
    }
    if !notif_volume_enabled {
        return OsNotificationSoundAction::PassThrough;
    }
    let pct = if notif_volume_percent.is_finite() {
        notif_volume_percent.clamp(0.0, 100.0)
    } else {
        100.0
    };
    let factor = (pct / 100.0).clamp(0.0, 1.0) as f32;
    if factor <= 0.0 {
        OsNotificationSoundAction::Suppress
    } else if (1.0 - factor).abs() <= 1e-4 {
        OsNotificationSoundAction::PassThrough
    } else {
        OsNotificationSoundAction::ReplaceWithScaled { volume: factor }
    }
}

/// Resolves whether `-[UNMutableNotificationContent setSound:]` should clear the OS sound (`true`)
/// or fail open and forward the original `UNNotificationSound` (`false`).
///
/// For `ReplaceWithScaled`, only suppresses the OS sound if `raw_name` is present, passes filename
/// validation, and `try_play_scaled` succeeds; otherwise fails open so notifications never go silent.
#[cfg(any(target_os = "macos", test))]
pub(super) fn resolve_set_sound_action(
    action: OsNotificationSoundAction,
    raw_name: Option<&str>,
    mut try_play_scaled: impl FnMut(&str, f32) -> bool,
) -> bool {
    match action {
        OsNotificationSoundAction::PassThrough => false,
        OsNotificationSoundAction::Suppress => true,
        OsNotificationSoundAction::ReplaceWithScaled { volume } => {
            let Some(name) = raw_name else {
                return false;
            };
            if !is_safe_bundle_sound_filename(name) {
                return false;
            }
            try_play_scaled(name, volume)
        }
    }
}

/// Bounded TTL cache mapping live `UNNotificationSound*` addresses to their `soundNamed:` key.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Default)]
pub(super) struct NamedSoundCache {
    entries: VecDeque<(usize, String, Instant)>,
}

#[cfg(any(target_os = "macos", test))]
impl NamedSoundCache {
    pub(super) const MAX_ENTRIES: usize = 16;
    pub(super) const TTL: Duration = Duration::from_secs(5);

    fn prune(&mut self, now: Instant) {
        self.entries
            .retain(|(_, _, at)| now.saturating_duration_since(*at) <= Self::TTL);
    }

    pub(super) fn record(&mut self, ptr: usize, name: String, now: Instant) {
        self.prune(now);
        if let Some(pos) = self.entries.iter().position(|(p, _, _)| *p == ptr) {
            self.entries.remove(pos);
        }
        while self.entries.len() >= Self::MAX_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back((ptr, name, now));
    }

    pub(super) fn lookup(&mut self, ptr: usize, now: Instant) -> Option<String> {
        self.prune(now);
        self.entries
            .iter()
            .rev()
            .find(|(p, _, _)| *p == ptr)
            .map(|(_, name, _)| name.clone())
    }
}

#[cfg(test)]
#[path = "alert_queue_tests.rs"]
mod tests;
