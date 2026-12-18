//! ReactErrorDecoder, ServerInfo, and StartupTimings plugins.

use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};
use std::time::Instant;

use serde_json::Value;

use crate::plugins::api::{
    snowflake_timestamp_ms, HookCaps, NativePlugin, PluginContext, PluginSpec, UiAction,
};

use super::helpers::validate_snowflake;

// ============================================================================
// 19. ReactErrorDecoder
// ============================================================================

const REACT_ERROR_DECODER_SPEC: PluginSpec = PluginSpec {
    id: "reactErrorDecoder",
    name: "ReactErrorDecoder",
    description: "Replaces \"Minified React Error\" with the actual error.",
    authors: &["GibsonHF"],
    tags: &["Developers"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

/// Built-in local map of common React production error codes -> human-readable templates.
fn react_error_template(code: u32) -> Option<&'static str> {
    match code {
        31 => Some("Objects are not valid as a React child (found: %s). If you meant to render a collection of children, use an array instead."),
        32 => Some("Unable to find element with ID %s."),
        62 => Some("The `style` prop expects a mapping from style properties to values, not a string."),
        130 => Some("Element type is invalid: expected a string (for built-in components) or a class/function (for composite components) but got: %s.%s"),
        152 => Some("%s(...): Nothing was returned from render. This usually means a return statement is missing."),
        185 => Some("Maximum update depth exceeded. This can happen when a component repeatedly calls setState inside componentWillUpdate or componentDidUpdate."),
        299 => Some("Target container is not a DOM element."),
        300 => Some("Rendered fewer hooks than expected. This may be caused by an accidental early return statement."),
        301 => Some("Too many re-renders. React limits the number of renders to prevent an infinite loop."),
        310 => Some("Rendered more hooks than during the previous render."),
        321 => Some("Invalid hook call. Hooks can only be called inside of the body of a function component."),
        418 => Some("Hydration failed because the initial UI does not match what was rendered on the server."),
        423 => Some("There was an error while hydrating. Because the error happened outside of a Suspense boundary, the entire root will switch to client rendering."),
        425 => Some("Text content does not match server-rendered HTML."),
        _ => None,
    }
}

/// Decodes a `"Minified React error #<CODE>"` message (and optional `args[]=` query args)
/// into its full human-readable React diagnostic text.
pub fn decode_minified_react_error(raw: &str) -> Option<String> {
    let marker = "Minified React error #";
    let start = raw.find(marker)? + marker.len();
    let tail = &raw[start..];
    let digits_len = tail.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return None;
    }
    let code: u32 = tail[..digits_len].parse().ok()?;
    let template = react_error_template(code)?;

    let mut args: Vec<String> = Vec::new();
    if let Some(q_idx) = raw.find('?') {
        let query = &raw[q_idx + 1..];
        let query = query.split_whitespace().next().unwrap_or(query);
        for pair in query.split('&') {
            if let Some(val) = pair.strip_prefix("args[]=").or_else(|| pair.strip_prefix("args%5B%5D=")) {
                args.push(percent_decode_simple(val));
            }
        }
    }

    let mut rendered = String::with_capacity(template.len() + 32);
    let mut arg_iter = args.into_iter();
    let mut rest = template;
    while let Some(pos) = rest.find("%s") {
        rendered.push_str(&rest[..pos]);
        rendered.push_str(&arg_iter.next().unwrap_or_else(|| "<unknown>".to_owned()));
        rest = &rest[pos + 2..];
    }
    rendered.push_str(rest);
    Some(format!("React Error #{code}: {rendered}"))
}

fn percent_decode_simple(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) struct ReactErrorDecoderPlugin;

impl NativePlugin for ReactErrorDecoderPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &REACT_ERROR_DECODER_SPEC
    }
}

// ============================================================================
// 20. ServerInfo
// ============================================================================

const SERVER_INFO_SPEC: PluginSpec = PluginSpec {
    id: "serverInfo",
    name: "ServerInfo",
    description: "Allows you to view info about a server",
    authors: &["GibsonHF"],
    tags: &["Servers", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &["_api/dynamicImageModalApi"],
    capabilities: HookCaps::GATEWAY.union(HookCaps::UI).union(HookCaps::DYNAMIC_THEME),
    settings: &[],
};

pub(super) static LIVE_SERVER_INFO: LazyLock<RwLock<BTreeMap<String, ServerInfoSummary>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

/// Returns live `ServerInfoSummary` snapshots collected from Discord Gateway events.
#[allow(dead_code)]
pub fn live_server_info_snapshot() -> Vec<ServerInfoSummary> {
    LIVE_SERVER_INFO
        .read()
        .map(|m| m.values().take(8).cloned().collect())
        .unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerInfoSummary {
    pub id: String,
    pub name: String,
    pub owner_id: Option<String>,
    pub created_at_ms: Option<u64>,
    pub verification_level: &'static str,
    pub boost_tier: u64,
    pub boost_count: u64,
    pub member_count: u64,
    pub channel_count: usize,
    pub role_count: usize,
    pub emoji_count: usize,
    pub icon_url: Option<String>,
    pub banner_url: Option<String>,
    pub features: Vec<String>,
}

/// Formats structured guild metadata for the ServerInfo inspection modal.
pub fn extract_server_info(guild: &Value) -> Option<ServerInfoSummary> {
    let props = guild.get("properties").filter(|p| p.is_object());
    let prop_field = |key: &str| {
        props
            .and_then(|p| p.get(key))
            .filter(|v| !v.is_null())
            .or_else(|| guild.get(key))
    };

    let id = validate_snowflake(
        guild
            .get("id")
            .or_else(|| prop_field("id"))
            .and_then(Value::as_str)?,
    )?
    .to_owned();
    let name = prop_field("name")
        .and_then(Value::as_str)
        .unwrap_or("Unknown Server")
        .to_owned();
    let owner_id = prop_field("owner_id")
        .and_then(Value::as_str)
        .and_then(validate_snowflake)
        .map(str::to_owned);
    let created_at_ms = snowflake_timestamp_ms(&id);
    let verification_level = match prop_field("verification_level")
        .and_then(Value::as_u64)
        .unwrap_or(0)
    {
        1 => "Low",
        2 => "Medium",
        3 => "High",
        4 => "Highest",
        _ => "None",
    };
    let boost_tier = prop_field("premium_tier")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let boost_count = prop_field("premium_subscription_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let member_count = guild
        .get("member_count")
        .or_else(|| guild.get("approximate_member_count"))
        .or_else(|| prop_field("member_count"))
        .or_else(|| prop_field("approximate_member_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let channel_count = guild
        .get("channels")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let role_count = guild
        .get("roles")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let emoji_count = guild
        .get("emojis")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);

    let icon_url = prop_field("icon")
        .and_then(Value::as_str)
        .filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .map(|h| {
            let ext = if h.starts_with("a_") { "gif" } else { "png" };
            format!("https://cdn.discordapp.com/icons/{id}/{h}.{ext}?size=1024")
        });
    let banner_url = prop_field("banner")
        .and_then(Value::as_str)
        .filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .map(|h| {
            let ext = if h.starts_with("a_") { "gif" } else { "png" };
            format!("https://cdn.discordapp.com/banners/{id}/{h}.{ext}?size=1024")
        });
    let features = prop_field("features")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    Some(ServerInfoSummary {
        id,
        name,
        owner_id,
        created_at_ms,
        verification_level,
        boost_tier,
        boost_count,
        member_count,
        channel_count,
        role_count,
        emoji_count,
        icon_url,
        banner_url,
        features,
    })
}

pub(super) struct ServerInfoPlugin;

impl NativePlugin for ServerInfoPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SERVER_INFO_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        super::server_info_store::set_server_info_active(true);
        super::server_info_store::register_server_info_menu();
        super::server_info_store::refresh_server_info_from_store();
    }

    fn on_gateway_event(&self, event: &str, data: &Value, _ctx: &PluginContext<'_>) {
        if let Ok(mut map) = LIVE_SERVER_INFO.write() {
            match event {
                "READY" => {
                    if let Some(guilds) = data.get("guilds").and_then(Value::as_array) {
                        for g in guilds {
                            if let Some(summary) = extract_server_info(g) {
                                if map.len() < 64 || map.contains_key(&summary.id) {
                                    map.insert(summary.id.clone(), summary);
                                }
                            }
                        }
                    }
                }
                "GUILD_CREATE" | "GUILD_UPDATE" => {
                    if let Some(summary) = extract_server_info(data) {
                        if map.len() < 64 || map.contains_key(&summary.id) {
                            map.insert(summary.id.clone(), summary);
                        }
                    }
                }
                "GUILD_DELETE" => {
                    if let Some(id) = data.get("id").and_then(Value::as_str) {
                        map.remove(id);
                    }
                }
                _ => {}
            }
        }
        if matches!(event, "READY" | "GUILD_CREATE" | "GUILD_UPDATE" | "GUILD_DELETE") {
            super::server_info_store::refresh_server_info_from_store();
        }
    }

    fn on_ui_action(&self, action: UiAction, _ctx: &PluginContext<'_>) {
        super::server_info_modal::handle_action(action);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        crate::plugins::api::menus::unregister_plugin("serverInfo");
        super::server_info_store::set_server_info_active(false);
        if let Ok(mut map) = LIVE_SERVER_INFO.write() {
            map.clear();
        }
        ctx.clear_css();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "/* Phencord: ServerInfo */\n\
             .phencord-serverinfo-grid {\n\
               display: grid;\n\
               grid-template-columns: repeat(2, minmax(0, 1fr));\n\
               gap: 12px;\n\
             }\n"
            .to_owned(),
        )
    }
}

// ============================================================================
// 27. StartupTimings (Real Monotonic Boot/Enable Timings)
// ============================================================================

const STARTUP_TIMINGS_SPEC: PluginSpec = PluginSpec {
    id: "startupTimings",
    name: "StartupTimings",
    description: "Shows how long Phencord's own loading steps took, on the Phencord settings page",
    authors: &["GibsonHF"],
    tags: &["Developers"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupTimingMark {
    pub label: String,
    pub since_boot_us: u64,
    pub delta_us: u64,
}

static PROCESS_BOOT_INSTANT: LazyLock<Instant> = LazyLock::new(Instant::now);

static STARTUP_TIMING_MARKS: LazyLock<RwLock<Vec<StartupTimingMark>>> = LazyLock::new(|| {
    let _ = *PROCESS_BOOT_INSTANT;
    RwLock::new(vec![StartupTimingMark {
        label: "boot:clock_init".to_owned(),
        since_boot_us: 0,
        delta_us: 0,
    }])
});

/// Records a real monotonic startup/lifecycle timing mark relative to process boot.
pub fn record_startup_timing(label: &str) -> StartupTimingMark {
    let since_boot_us = PROCESS_BOOT_INSTANT.elapsed().as_micros() as u64;
    let clean_label = label.trim();
    let label_str = if clean_label.is_empty() {
        "mark".to_owned()
    } else {
        clean_label.to_owned()
    };

    if let Ok(mut marks) = STARTUP_TIMING_MARKS.write() {
        let prev_us = marks.last().map(|m| m.since_boot_us).unwrap_or(0);
        let since_boot_us = since_boot_us.max(prev_us);
        let mark = StartupTimingMark {
            label: label_str,
            since_boot_us,
            delta_us: since_boot_us.saturating_sub(prev_us),
        };
        if marks.len() >= 256 {
            marks.remove(1);
        }
        marks.push(mark.clone());
        mark
    } else {
        StartupTimingMark {
            label: label_str,
            since_boot_us,
            delta_us: 0,
        }
    }
}

/// Returns all recorded monotonic startup timing marks in chronological order.
pub fn startup_timings_snapshot() -> Vec<StartupTimingMark> {
    STARTUP_TIMING_MARKS
        .read()
        .map(|v| v.clone())
        .unwrap_or_default()
}

/// Renders a human-readable diagnostics report of recorded startup timings.
pub fn format_startup_timings_report() -> String {
    let marks = startup_timings_snapshot();
    let mut out = String::from("Phencord Startup Timings:\n");
    for mark in marks {
        out.push_str(&format!(
            "  {:<32} {:>9.3} ms (+{:.3} ms)\n",
            mark.label,
            mark.since_boot_us as f64 / 1000.0,
            mark.delta_us as f64 / 1000.0,
        ));
    }
    out
}

pub(super) struct StartupTimingsPlugin;

impl NativePlugin for StartupTimingsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &STARTUP_TIMINGS_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        let mark = record_startup_timing("plugin:startupTimings:enabled");
        log::info!(
            "startupTimings: enabled at {:.3}ms (+{:.3}ms)",
            mark.since_boot_us as f64 / 1000.0,
            mark.delta_us as f64 / 1000.0,
        );
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let _ = record_startup_timing("plugin:startupTimings:disabled");
    }
}
