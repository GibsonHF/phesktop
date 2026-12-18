mod discord;
mod format;
mod http;
mod reads;
mod relay;
mod relay_format;
mod router;
mod search;
mod send;

#[cfg(test)]
mod tests_http;
#[cfg(test)]
mod tests_plugin;
#[cfg(test)]
mod tests_reads;
#[cfg(test)]
mod tests_relay;
#[cfg(test)]
mod tests_search;
#[cfg(test)]
mod tests_send;
#[cfg(test)]
mod tests_support;

use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use serde_json::Value;

use crate::plugins::api::actions::{self, ToastKind};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

use discord::Live;
use http::ServerHandle;
use router::App;

const CLAUDE_SEARCH_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "port",
    label: "Port",
    description: "Port the local search server listens on (127.0.0.1 only)",
    kind: SettingKind::Number {
        default: 39017.0,
        min: 1024.0,
        max: 65535.0,
        step: 1.0,
        unit: "",
    },
    requires_restart: true,
}];

pub(super) static CLAUDE_SEARCH_SPEC: PluginSpec = PluginSpec {
    id: "claudeSearch",
    name: "ClaudeSearch",
    description: "Exposes Discord message search on a localhost HTTP endpoint for local scripts and agents",
    authors: &["GibsonHF"],
    tags: &["Utility", "Developers"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::GATEWAY,
    settings: CLAUDE_SEARCH_SETTINGS,
};

static APP: LazyLock<Arc<App>> = LazyLock::new(|| Arc::new(App::new()));
static SERVER: Mutex<Option<ServerHandle>> = Mutex::new(None);

fn stop_server() {
    let handle = SERVER.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(handle) = handle {
        handle.stop();
    }
    APP.relay.stop();
}

fn start_server(port: u16) {
    stop_server();
    match http::start(port, Arc::clone(&APP), Arc::new(Live)) {
        Ok(handle) => {
            log::info!("claudeSearch: listening on {}", handle.addr);
            *SERVER.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
        }
        Err(error) => {
            log::warn!("claudeSearch: could not bind 127.0.0.1:{port}: {error}");
            actions::toast(
                &format!("ClaudeSearch could not listen on port {port}"),
                ToastKind::Error,
            );
        }
    }
}

pub(super) struct ClaudeSearchPlugin;

impl NativePlugin for ClaudeSearchPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &CLAUDE_SEARCH_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        start_server(ctx.usize("port") as u16);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        stop_server();
    }

    fn on_settings_changed(&self, _ctx: &PluginContext<'_>) {}

    fn on_gateway_event(&self, event: &str, data: &Value, _ctx: &PluginContext<'_>) {
        if event == "MESSAGE_CREATE" {
            APP.relay.queue(data);
        }
    }
}
