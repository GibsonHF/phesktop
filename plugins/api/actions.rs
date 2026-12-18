//! Safe actions API for native plugins to ask Discord Phoenix to perform UI/app actions.
//!
//! Every function here is safe to call from any thread, including plugin hooks. Work is posted to
//! Discord's UI thread and runs inside a GPUI `App` update once `[App - 8] == 0`. Callbacks run on
//! Discord's UI thread outside any Discord callback. Jobs and callbacks are tagged with the active
//! plugin id and dropped automatically when that plugin is disabled. Missing scanner addresses,
//! failed runtime sanity checks, or unsupported platforms (Linux, Intel Mac, Windows arm64) turn
//! every action into a logged no-op.

/// Visual style of Discord's bottom toast notification.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Plain,
    Success,
    Error,
}

/// Outcome of calling [`navigate`], separating guard refusal from queue-full and unavailable.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigateStatus {
    /// Deep link validated and queued for the UI thread.
    Queued,
    /// Route rejected by the allow-list or caller's known-route guard.
    Refused,
    /// Action queue reached its cap (`MAX_QUEUE_LEN`); caller may retry later.
    QueueFull,
    /// Actions are disabled on this platform, uninitialized, or missing scanner addresses.
    Unavailable,
}

#[allow(dead_code)]
impl NavigateStatus {
    pub const fn is_queued(self) -> bool {
        matches!(self, Self::Queued)
    }
}

/// Shows Discord's own bottom toast notification. Returns `true` iff queued.
#[allow(dead_code)]
pub fn toast(text: &str, kind: ToastKind) -> bool {
    crate::actions::toast(text, kind)
}

/// Shows Discord's native OK / Cancel confirm dialog and delivers the first answer to `on_answer`
/// on the UI thread outside any Discord callback. Returns `true` iff queued.
#[allow(dead_code)]
pub fn confirm(text: &str, on_answer: impl FnOnce(bool) + Send + 'static) -> bool {
    crate::actions::confirm(text, on_answer)
}

/// Copies `text` to the system clipboard through Discord's own clipboard path. Returns `true` iff queued.
#[allow(dead_code)]
pub fn copy_text(text: &str) -> bool {
    crate::actions::copy_text(text)
}

/// Opens an external `https://` URL in the default browser via Discord's `App::open_url`.
/// Returns `false` if the URL is not `https://`, the queue is full, or actions are unavailable.
#[allow(dead_code)]
pub fn open_url(url: &str) -> bool {
    crate::actions::open_url(url)
}

/// Navigates Discord to an allow-listed channel route (`/channels/@me/<known DM>` or
/// `/channels/<known guild>/<known channel>`, with optional `discord://-` or
/// `https://[ptb.|canary.]discord.com` prefix) and refuses every other route.
///
/// `known_route(None, dm_id)` must return `true` for a known DM, and
/// `known_route(Some(guild_id), channel_id)` must return `true` for a known guild channel.
/// Returns [`NavigateStatus`] so callers distinguish guard refusal from queue-full and unavailable.
#[allow(dead_code)]
pub fn navigate(path: &str, known_route: impl Fn(Option<u64>, u64) -> bool) -> NavigateStatus {
    crate::actions::navigate(path, known_route)
}

/// Navigates like [`navigate`] and scrolls to `message_id` inside the channel.
#[allow(dead_code)]
pub fn navigate_to_message(
    path: &str,
    message_id: u64,
    known_route: impl Fn(Option<u64>, u64) -> bool,
) -> NavigateStatus {
    crate::actions::navigate_to_message(path, message_id, known_route)
}

/// Resolves the guild of `channel_id` through REST and jumps to `message_id` in it. Returns
/// `true` iff the lookup was queued; failures show an error toast.
#[allow(dead_code)]
pub fn jump_to_message(channel_id: u64, message_id: u64) -> bool {
    rest_json(
        Method::Get,
        &format!("/channels/{channel_id}"),
        None,
        move |channel| {
            let Some(channel) = channel else {
                toast("Could not look up the channel", ToastKind::Error);
                return;
            };
            let guild_id = channel
                .get("guild_id")
                .and_then(serde_json::Value::as_str)
                .and_then(|id| id.parse::<u64>().ok());
            let route = match guild_id {
                Some(guild) => format!("/channels/{guild}/{channel_id}"),
                None => format!("/channels/@me/{channel_id}"),
            };
            let status = navigate_to_message(&route, message_id, |guild, channel| {
                guild == guild_id && channel == channel_id
            });
            if !status.is_queued() {
                toast("Unable to jump to the message", ToastKind::Error);
            }
        },
    )
}

/// Reads the channel ID of the currently visible chat pane and passes it to `cb` on the UI thread.
/// Returns `true` iff queued (when `false`, `cb` will never be invoked).
#[allow(dead_code)]
pub fn visible_channel(cb: impl FnOnce(Option<u64>) + Send + 'static) -> bool {
    crate::actions::visible_channel(cb)
}

/// Inserts `text` at the cursor / over the selection in the visible chat pane composer.
/// Returns `true` iff queued.
#[allow(dead_code)]
pub fn composer_insert(text: &str, focus: bool) -> bool {
    crate::actions::composer_insert(text, focus)
}

/// Replaces the entire text in the visible chat pane composer. Returns `true` iff queued.
#[allow(dead_code)]
pub fn composer_replace(text: &str) -> bool {
    crate::actions::composer_replace(text)
}

/// Reads the current text in the visible chat pane composer and passes it to `cb` on the UI thread.
/// Returns `true` iff queued (when `false`, `cb` will never be invoked).
#[allow(dead_code)]
pub fn composer_text(cb: impl FnOnce(Option<String>) + Send + 'static) -> bool {
    crate::actions::composer_text(cb)
}

/// Inserts a mention of `user` into the visible composer for `channel` and focuses it.
/// Returns `true` iff queued.
#[allow(dead_code)]
pub fn composer_mention(channel: u64, user: u64) -> bool {
    crate::actions::composer_mention(channel, user)
}

/// Notifies a single cached GPUI view (`EntityId` packed as `lo | (hi << 32)`) so only that view
/// re-lays out on the next frame. Returns `true` iff coalesced into a queued flush job.
#[allow(dead_code)]
pub fn notify_view(view: u64) -> bool {
    crate::actions::notify_view(view)
}

#[path = "actions_store.rs"]
mod store;
#[allow(unused_imports)]
pub use store::*;
