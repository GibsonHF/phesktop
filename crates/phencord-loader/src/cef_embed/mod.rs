mod session;
mod websocket;

use std::net::TcpListener;
use std::sync::atomic::{AtomicU8, Ordering};

use phencord_common::PhencordConfig;

pub(crate) const PLUGIN_ID: &str = "betterYoutubeEmbeds.desktop";
const PORT_ENV: &str = "DISCORD_DESKTOP_CEF_DEBUG_PORT";
const BLOCK_ADS: u8 = 1;
const FIX_BLOCKED_EMBEDS: u8 = 2;

static OPTIONS: AtomicU8 = AtomicU8::new(BLOCK_ADS | FIX_BLOCKED_EMBEDS);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Options {
    pub(crate) block_ads: bool,
    pub(crate) fix_blocked_embeds: bool,
}

pub(crate) fn set_options(options: Options) {
    let mut bits = 0;
    if options.block_ads {
        bits |= BLOCK_ADS;
    }
    if options.fix_blocked_embeds {
        bits |= FIX_BLOCKED_EMBEDS;
    }
    OPTIONS.store(bits, Ordering::Release);
}

pub(crate) fn options() -> Options {
    let bits = OPTIONS.load(Ordering::Acquire);
    Options {
        block_ads: bits & BLOCK_ADS != 0,
        fix_blocked_embeds: bits & FIX_BLOCKED_EMBEDS != 0,
    }
}

pub(crate) fn options_from_config(cfg: &PhencordConfig) -> Options {
    Options {
        block_ads: cfg.plugin_setting_bool(PLUGIN_ID, "blockAds", true),
        fix_blocked_embeds: cfg.plugin_setting_bool(PLUGIN_ID, "fixBlockedEmbeds", true),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn prepare(cfg: &PhencordConfig) {
    if !cfg.plugins.get(PLUGIN_ID).copied().unwrap_or(false) {
        return;
    }
    set_options(options_from_config(cfg));
    let Some(port) = std::env::var(PORT_ENV)
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .or_else(free_port)
    else {
        log::warn!("cef_embed: no free local port for the embedded browser's devtools");
        return;
    };
    std::env::set_var(PORT_ENV, port.to_string());
    let spawned = std::thread::Builder::new()
        .name("phencord-cef-embed".into())
        .spawn(move || session::run(port));
    if let Err(e) = spawned {
        log::warn!("cef_embed: could not start the devtools session thread: {e}");
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn prepare(_cfg: &PhencordConfig) {}

fn free_port() -> Option<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    listener.local_addr().ok().map(|addr| addr.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_roundtrip() {
        set_options(Options {
            block_ads: false,
            fix_blocked_embeds: true,
        });
        assert_eq!(
            options(),
            Options {
                block_ads: false,
                fix_blocked_embeds: true
            }
        );
        set_options(Options {
            block_ads: true,
            fix_blocked_embeds: true,
        });
    }
}
