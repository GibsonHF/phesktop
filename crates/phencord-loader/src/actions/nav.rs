//! External URL opening (`App::open_url`, `https://` only) and allow-listed deep-link navigation.

use crate::plugins::api::actions::NavigateStatus;

use super::jobs::EnqueueStatus;
use super::{app, jobs};

const MAX_URL_LEN: usize = 4096;
const MAX_NAV_LEN: usize = 2048;

/// Returns `true` iff `url` is a valid `https://` URL with a non-empty host and no control/whitespace.
pub(crate) fn validate_open_url(url: &str) -> bool {
    if url.len() <= "https://".len() || url.len() > MAX_URL_LEN {
        return false;
    }
    if !url.starts_with("https://") {
        return false;
    }
    if url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }
    let after_scheme = &url["https://".len()..];
    let host = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    !host.is_empty() && !host.starts_with('.') && !host.starts_with(':')
}

fn parse_nonzero_snowflake(seg: &str) -> Option<u64> {
    if seg.is_empty() || seg.len() > 20 || !seg.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    seg.parse::<u64>().ok().filter(|&id| id != 0)
}

/// Validates and normalizes a deep-link path against the strict route allow-list:
/// ONLY `/channels/@me/<known DM>` and `/channels/<known guild>/<known channel>` (with optional
/// `discord://-` or `https://[ptb.|canary.]discord.com` prefix, no query/fragment/extra segments).
/// Every other route (`/events/...`, `/guilds/...`, `/invite/...`, `/settings/...`, etc.) is
/// refused and logged so Discord can never send lurker `PUT /guilds/<id>/members/@me?lurker=true`.
pub(crate) fn normalize_navigate_url(
    path: &str,
    known_route: impl Fn(Option<u64>, u64) -> bool,
) -> Option<String> {
    if path.is_empty() || path.len() > MAX_NAV_LEN {
        log::warn!("actions: navigate refused empty or oversized path");
        return None;
    }
    if path.bytes().any(|b| b <= 0x20 || b == 0x7f || b == b'?' || b == b'#') {
        log::warn!("actions: navigate refused disallowed characters ({path})");
        return None;
    }
    let (route, full) = if let Some(rest) = path.strip_prefix("discord://-") {
        if !rest.starts_with('/') {
            log::warn!("actions: navigate refused malformed discord://- route ({path})");
            return None;
        }
        (rest, path.to_owned())
    } else if let Some(rest) = path
        .strip_prefix("https://discord.com")
        .or_else(|| path.strip_prefix("https://ptb.discord.com"))
        .or_else(|| path.strip_prefix("https://canary.discord.com"))
    {
        if !rest.starts_with('/') {
            log::warn!("actions: navigate refused malformed https route ({path})");
            return None;
        }
        (rest, path.to_owned())
    } else if path.starts_with('/') {
        (path, format!("discord://-{path}"))
    } else {
        log::warn!("actions: navigate refused disallowed prefix ({path})");
        return None;
    };

    let Some(after_channels) = route.strip_prefix("/channels/") else {
        log::warn!("actions: navigate refused non-allow-listed route ({path})");
        return None;
    };
    let mut parts = after_channels.split('/');
    let (Some(scope), Some(chan_seg), None) = (parts.next(), parts.next(), parts.next()) else {
        log::warn!("actions: navigate refused route shape ({path})");
        return None;
    };
    let Some(channel_id) = parse_nonzero_snowflake(chan_seg) else {
        log::warn!("actions: navigate refused invalid channel id ({path})");
        return None;
    };

    if scope == "@me" {
        if !known_route(None, channel_id) {
            log::warn!("actions: navigate refused unknown DM {channel_id} ({path})");
            return None;
        }
    } else {
        let Some(guild_id) = parse_nonzero_snowflake(scope) else {
            log::warn!("actions: navigate refused non-allow-listed scope ({path})");
            return None;
        };
        if !known_route(Some(guild_id), channel_id) {
            log::warn!(
                "actions: navigate refused unknown guild/channel {guild_id}/{channel_id} ({path})"
            );
            return None;
        }
    }

    Some(full)
}

/// Opens `url` in the default browser via Discord's `App::open_url` (`https://` only).
pub(crate) fn open_url(url: &str) -> bool {
    if !validate_open_url(url) {
        log::warn!("actions: open_url rejected non-https or malformed URL");
        return false;
    }
    let Some(addrs) = app::addrs_if_ready() else {
        return false;
    };
    if !addrs.has_update_wrapper() || addrs.open_url.is_none() {
        app::warn_once(
            app::WARN_OPEN_URL,
            "actions: open_url skipped (missing scanner addresses)",
        );
        return false;
    }
    let owned = url.to_owned();
    jobs::enqueue(Box::new(move || {
        app::with_app_update(|app_ptr, a| {
            let Some(fn_addr) = a.open_url else {
                return;
            };
            #[cfg(test)]
            if super::tests::record_action_call("open_url", &owned) {
                return;
            }
            // SAFETY: `fn_addr` is `App::open_url(app, url_ptr, url_len)` verified by sigscan,
            // called inside the App update wrapper on the UI thread; Discord copies the URL.
            unsafe {
                let f: unsafe extern "C" fn(usize, *const u8, usize) = std::mem::transmute(fn_addr);
                f(app_ptr, owned.as_ptr(), owned.len());
            }
        });
    }))
}

/// Navigates Discord to an allow-listed channel route via `handle_deep_link`, reporting
/// queue-full separately from guard refusal and unavailability.
pub(crate) fn navigate(
    path: &str,
    known_route: impl Fn(Option<u64>, u64) -> bool,
) -> NavigateStatus {
    let Some(full_url) = normalize_navigate_url(path, known_route) else {
        return NavigateStatus::Refused;
    };
    enqueue_deep_link(full_url)
}

/// Same allow-list as [`navigate`] for the channel, plus a `message_id` the route jumps to.
pub(crate) fn navigate_to_message(
    path: &str,
    message_id: u64,
    known_route: impl Fn(Option<u64>, u64) -> bool,
) -> NavigateStatus {
    let Some(mut full_url) = normalize_navigate_url(path, known_route) else {
        return NavigateStatus::Refused;
    };
    if message_id == 0 {
        log::warn!("actions: navigate refused zero message id ({path})");
        return NavigateStatus::Refused;
    }
    full_url.push_str(&format!("/{message_id}"));
    enqueue_deep_link(full_url)
}

fn enqueue_deep_link(full_url: String) -> NavigateStatus {
    let Some(addrs) = app::addrs_if_ready() else {
        return NavigateStatus::Unavailable;
    };
    if !addrs.has_update_wrapper() || addrs.deep_link.is_none() {
        app::warn_once(
            app::WARN_NAVIGATE,
            "actions: navigate skipped (missing scanner addresses)",
        );
        return NavigateStatus::Unavailable;
    }
    match jobs::enqueue_status(Box::new(move || {
        app::with_app_update(|app_ptr, a| {
            let Some(fn_addr) = a.deep_link else {
                return;
            };
            #[cfg(test)]
            if super::tests::record_action_call("navigate", &full_url) {
                return;
            }
            // SAFETY: `fn_addr` is `handle_deep_link(url_ptr, url_len, app)` verified by sigscan,
            // called inside the App update wrapper on the UI thread.
            unsafe {
                let f: unsafe extern "C" fn(*const u8, usize, usize) = std::mem::transmute(fn_addr);
                f(full_url.as_ptr(), full_url.len(), app_ptr);
            }
        });
    })) {
        EnqueueStatus::Queued => NavigateStatus::Queued,
        EnqueueStatus::QueueFull => NavigateStatus::QueueFull,
        EnqueueStatus::Unavailable => NavigateStatus::Unavailable,
    }
}

#[cfg(test)]
mod message_tests {
    use super::*;

    #[test]
    fn jumping_to_a_message_keeps_the_route_allow_list() {
        let known = |guild: Option<u64>, channel: u64| guild == Some(5) && channel == 6;
        assert_eq!(
            navigate_to_message("/channels/5/7", 9, known),
            NavigateStatus::Refused
        );
        assert_eq!(
            navigate_to_message("/channels/5/6", 0, known),
            NavigateStatus::Refused
        );
        assert_eq!(
            navigate_to_message("/guilds/5/notification-settings", 9, known),
            NavigateStatus::Refused
        );
    }
}
