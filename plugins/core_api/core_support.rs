use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

use phencord_common::PhencordConfig;
use phencord_common::health;
use phencord_themes::ThemeEngine;
use serde::{Deserialize, Serialize};

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec};

use super::locks::{MAX_API_REGISTRY_ENTRIES, read_lock, write_lock};

// ---------------------------------------------------------------------------
// 5. ConcatenatedComponentExtractor (`_core/concatenatedComponentExtractor`) — Required Core
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct ExtractedComponent {
    pub name: String,
    pub module_group: String,
    pub available: bool,
}

#[derive(Default)]
struct ExtractedComponentsState {
    active: bool,
    components: BTreeMap<String, ExtractedComponent>,
}

static EXTRACTED_COMPONENTS: LazyLock<RwLock<ExtractedComponentsState>> =
    LazyLock::new(|| RwLock::new(ExtractedComponentsState::default()));

const EXTRACTOR_SPEC: PluginSpec = PluginSpec {
    id: "_core/concatenatedComponentExtractor",
    name: "ConcatenatedComponentExtractor",
    description: "Extract components that have been concatenated by the bundler",
    authors: &["GibsonHF"],
    tags: &[],
    required: true,
    hidden: false,
    requires_restart: true,
    default_enabled: true,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

pub(super) struct ConcatenatedComponentExtractorPlugin;

impl NativePlugin for ConcatenatedComponentExtractorPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &EXTRACTOR_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&EXTRACTED_COMPONENTS);
        st.active = true;
        st.components.clear();
        for (name, group) in [
            ("ColorPicker", "ui.color"),
            ("Slider", "ui.controls"),
            ("RoleMention", "chat.mentions"),
            ("Switch", "ui.controls"),
            ("Select", "ui.controls"),
        ] {
            st.components.insert(
                name.to_owned(),
                ExtractedComponent {
                    name: name.to_owned(),
                    module_group: group.to_owned(),
                    available: true,
                },
            );
        }
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&EXTRACTED_COMPONENTS);
        st.active = false;
        st.components.clear();
    }
}

#[allow(dead_code)]
pub fn register_extracted_component(name: &str, module_group: &str) -> bool {
    let mut st = write_lock(&EXTRACTED_COMPONENTS);
    if !st.active || name.trim().is_empty() {
        return false;
    }
    if !st.components.contains_key(name) && st.components.len() >= MAX_API_REGISTRY_ENTRIES {
        return false;
    }
    st.components.insert(
        name.to_owned(),
        ExtractedComponent {
            name: name.to_owned(),
            module_group: module_group.to_owned(),
            available: true,
        },
    );
    true
}

#[allow(dead_code)]
pub fn get_extracted_component(name: &str) -> Option<ExtractedComponent> {
    let st = read_lock(&EXTRACTED_COMPONENTS);
    if !st.active {
        return None;
    }
    st.components.get(name).cloned()
}

#[allow(dead_code)]
pub fn list_extracted_components() -> Vec<ExtractedComponent> {
    let st = read_lock(&EXTRACTED_COMPONENTS);
    if !st.active {
        return Vec::new();
    }
    st.components.values().cloned().collect()
}

// ---------------------------------------------------------------------------
// 6. SupportHelper (`_core/supportHelper`) — Required Core
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct SupportDiagnosticsSnapshot {
    pub active: bool,
    pub os: String,
    pub arch: String,
    pub safe_mode: bool,
    pub active_theme: Option<String>,
    pub plugin_override_count: usize,
    pub configured_enabled_plugins: Vec<String>,
    pub subsystem_states: BTreeMap<String, String>,
}

static SUPPORT_HELPER_STATE: LazyLock<RwLock<SupportDiagnosticsSnapshot>> =
    LazyLock::new(|| RwLock::new(SupportDiagnosticsSnapshot::default()));

const SUPPORT_HELPER_SPEC: PluginSpec = PluginSpec {
    id: "_core/supportHelper",
    name: "SupportHelper",
    description: "Helps us provide support to you",
    authors: &["GibsonHF"],
    tags: &[],
    required: true,
    hidden: false,
    requires_restart: true,
    default_enabled: true,
    dependencies: &["_api/userSettings"],
    capabilities: HookCaps::NONE,
    settings: &[],
};

/// Redacts OS user home directories and local filesystem paths from support debug strings so
/// usernames and machine paths are never accidentally leaked into public support channels.
pub fn redact_local_paths(raw: &str) -> String {
    let mut text = raw.to_owned();
    for env_key in ["HOME", "USERPROFILE"] {
        if let Ok(home) = std::env::var(env_key) {
            let trimmed = home.trim_end_matches(['/', '\\']);
            if trimmed.len() >= 3 {
                text = text.replace(trimmed, "<home>");
            }
        }
    }

    // Redact generic `/Users/<name>` and `/home/<name>` prefixes.
    for prefix in ["/Users/", "/home/"] {
        let mut out = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some(pos) = rest.find(prefix) {
            out.push_str(&rest[..pos]);
            let after = &rest[pos + prefix.len()..];
            let user_len = after
                .find(['/', '\\', ' ', '\t', '\n', '\r', '"', '\'', ')', '`', ',', ';'])
                .unwrap_or(after.len());
            if user_len > 0 {
                out.push_str("<home>");
                rest = &after[user_len..];
            } else {
                out.push_str(prefix);
                rest = after;
            }
        }
        out.push_str(rest);
        text = out;
    }

    // Redact Windows `C:\Users\<name>` / `C:/Users/<name>` prefixes (any ASCII drive letter).
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 9 <= bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && matches!(bytes[i + 2], b'\\' | b'/')
            && bytes[i + 3..i + 8].eq_ignore_ascii_case(b"users")
            && matches!(bytes[i + 8], b'\\' | b'/')
        {
            let after = &text[i + 9..];
            let user_len = after
                .find(['/', '\\', ' ', '\t', '\n', '\r', '"', '\'', ')', '`', ',', ';'])
                .unwrap_or(after.len());
            if user_len > 0 {
                out.push_str("<home>");
                i += 9 + user_len;
                continue;
            }
        }
        if let Some(ch) = text[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn sanitize_theme_name_for_support(raw: &str) -> String {
    if raw.contains('/') || raw.contains('\\') {
        let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
        if !base.is_empty() {
            return base.to_owned();
        }
    }
    redact_local_paths(raw)
}

fn collect_support_snapshot(cfg: &PhencordConfig) -> SupportDiagnosticsSnapshot {
    let health_snap = health::snapshot();
    let theme_snap = ThemeEngine::global().snapshot();
    let mut configured_enabled: Vec<String> = cfg
        .plugins
        .iter()
        .filter_map(|(k, &v)| if v { Some(k.clone()) } else { None })
        .collect();
    if cfg.fake_nitro.enabled {
        configured_enabled.push("fakeNitro".to_owned());
    }
    configured_enabled.sort();
    configured_enabled.dedup();

    let subsystem_states = health_snap
        .subsystems
        .into_iter()
        .map(|(k, v)| (k, format!("{:?}: {}", v.state, redact_local_paths(&v.detail))))
        .collect();

    SupportDiagnosticsSnapshot {
        active: true,
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        safe_mode: cfg.safe_mode || health_snap.safe_mode,
        active_theme: theme_snap
            .active_theme
            .map(|t| sanitize_theme_name_for_support(&t)),
        plugin_override_count: ThemeEngine::global().plugin_override_count(),
        configured_enabled_plugins: configured_enabled,
        subsystem_states,
    }
}

#[allow(dead_code)]
pub fn support_diagnostics_snapshot() -> SupportDiagnosticsSnapshot {
    read_lock(&SUPPORT_HELPER_STATE).clone()
}

/// Debug report for a support request, built from the live state. Behind the Copy Debug Info
/// button on the Phencord page.
pub fn support_debug_report(cfg: &PhencordConfig) -> String {
    format_support_debug_report(&collect_support_snapshot(cfg))
}

pub fn format_support_debug_report(snap: &SupportDiagnosticsSnapshot) -> String {
    let theme = snap
        .active_theme
        .as_deref()
        .map(sanitize_theme_name_for_support)
        .unwrap_or_else(|| "none".to_owned());
    let mut lines = vec![
        "**Phencord Debug Info**".to_owned(),
        format!("- Platform: `{}/{}`", snap.os, snap.arch),
        format!("- Safe Mode: `{}`", snap.safe_mode),
        format!("- Active Theme: `{theme}`"),
        format!("- Theme Plugin Overrides: `{}`", snap.plugin_override_count),
        format!(
            "- Enabled Plugins (config): `{}`",
            snap.configured_enabled_plugins.len()
        ),
    ];
    for (name, status) in &snap.subsystem_states {
        lines.push(format!("- Subsystem `{name}`: {}", redact_local_paths(status)));
    }
    lines.join("\n")
}

pub(super) struct SupportHelperPlugin;

impl NativePlugin for SupportHelperPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SUPPORT_HELPER_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        *write_lock(&SUPPORT_HELPER_STATE) = collect_support_snapshot(ctx.config);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        *write_lock(&SUPPORT_HELPER_STATE) = collect_support_snapshot(ctx.config);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        *write_lock(&SUPPORT_HELPER_STATE) = SupportDiagnosticsSnapshot::default();
    }
}
