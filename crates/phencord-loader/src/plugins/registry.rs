//! Native plugin inventory, slug aliases, dependency expansion, and capability bucketing.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use phencord_common::PhencordConfig;

use super::api::{HookCaps, NativePlugin, PluginSpec};
use super::{
    chat_input, core_api, css_theming, message_pipeline, network_urls, notifications_state,
    people, permissions_rpc_dev, ui_rendering_a, ui_rendering_b, voice_audio,
};

/// Returns `true` when the native `NoF1` plugin is currently enabled.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub fn is_no_f1_active() -> bool {
    chat_input::is_no_f1_active()
}

/// Returns `true` when the native `NoMiddleClickPaste` plugin is currently enabled.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub fn is_no_middle_click_paste_active() -> bool {
    chat_input::is_no_middle_click_paste_active()
}

/// Legacy slug aliases preserved so existing user `config.json` entries keep working seamlessly.
pub fn canonical_plugin_id(id: &str) -> &str {
    match id {
        "fakenitro" => "fakeNitro",
        "message-logger" => "messageLogger",
        "no-telemetry" => "_core/noTrack",
        "silent-typing" => "silentTyping",
        other => other,
    }
}

/// Returns legacy alias key (if any) for reading backwards-compatible `config.plugins` maps.
fn legacy_alias(canonical: &str) -> Option<&'static str> {
    match canonical {
        "fakeNitro" => Some("fakenitro"),
        "messageLogger" => Some("message-logger"),
        "_core/noTrack" => Some("no-telemetry"),
        "silentTyping" => Some("silent-typing"),
        _ => None,
    }
}

/// Built-in metadata for `FakeNitro` (its native hooks & config live in `plugins/fakenitro/mod.rs`).
pub const FAKENITRO_SPEC: PluginSpec = PluginSpec {
    id: "fakeNitro",
    name: "FakeNitro",
    description:
        "Allows you to send fake emojis/stickers, use nitro themes, and stream in nitro quality",
    authors: &[
        "Arjix", "D3SOX", "Ven", "fawn", "captain", "Nuckyz", "AutumnVN", "sadan",
    ],
    tags: &["Emotes", "Appearance", "Customisation", "Chat"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: true,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::OUTGOING_MESSAGE.0
            | HookCaps::EDIT_MESSAGE.0
            | HookCaps::INCOMING_MESSAGE.0
            | HookCaps::NITRO_CAPABILITIES.0,
    ),
    settings: &[],
};

pub(super) struct Registry {
    pub(super) plugins: Vec<Box<dyn NativePlugin>>,
    pub(super) by_id: HashMap<&'static str, usize>,
}

impl Registry {
    fn build() -> Self {
        let mut plugins: Vec<Box<dyn NativePlugin>> = Vec::with_capacity(192);
        plugins.extend(core_api::plugins());
        plugins.extend(message_pipeline::plugins());
        plugins.extend(chat_input::plugins());
        plugins.extend(network_urls::plugins());
        plugins.extend(css_theming::plugins());
        plugins.extend(ui_rendering_a::plugins());
        plugins.extend(ui_rendering_b::plugins());
        plugins.extend(voice_audio::plugins());
        plugins.extend(notifications_state::plugins());
        plugins.extend(permissions_rpc_dev::plugins());
        plugins.extend(people::plugins());

        let mut by_id = HashMap::with_capacity(plugins.len());
        for (idx, p) in plugins.iter().enumerate() {
            let id = p.spec().id;
            debug_assert!(
                !by_id.contains_key(id),
                "duplicate native plugin id registered: {id}"
            );
            by_id.insert(id, idx);
        }
        Self { plugins, by_id }
    }
}

pub(super) static REGISTRY: LazyLock<Registry> = LazyLock::new(Registry::build);

/// Returns all registered native plugin specifications (excluding `FakeNitro`, which is handled
/// alongside them via [`all_specs_including_fakenitro`]).
#[allow(dead_code)]
pub fn all_native_specs() -> Vec<&'static PluginSpec> {
    REGISTRY.plugins.iter().map(|p| p.spec()).collect()
}

/// Returns every built-in plugin specification including `FakeNitro`.
pub fn all_specs_including_fakenitro() -> Vec<&'static PluginSpec> {
    let mut out = Vec::with_capacity(REGISTRY.plugins.len() + 1);
    out.push(&FAKENITRO_SPEC);
    out.extend(REGISTRY.plugins.iter().map(|p| p.spec()));
    out
}

/// Looks up a registered native plugin spec by canonical or legacy ID.
pub fn find_spec(id: &str) -> Option<&'static PluginSpec> {
    let cid = canonical_plugin_id(id);
    if cid == FAKENITRO_SPEC.id {
        return Some(&FAKENITRO_SPEC);
    }
    let idx = *REGISTRY.by_id.get(cid)?;
    Some(REGISTRY.plugins[idx].spec())
}

/// Computes whether `spec` is enabled under `cfg`, honoring `required`, legacy aliases,
/// and `default_enabled`.
pub fn is_enabled(cfg: &PhencordConfig, spec: &PluginSpec) -> bool {
    if spec.required {
        return true;
    }
    if spec.id == FAKENITRO_SPEC.id {
        return cfg.fake_nitro.enabled;
    }
    if spec.id == "_core/accessGate" {
        return cfg.access_gate_bypass;
    }
    if let Some(&v) = cfg.plugins.get(spec.id) {
        return v;
    }
    if let Some(alias) = legacy_alias(spec.id) {
        if let Some(&v) = cfg.plugins.get(alias) {
            return v;
        }
    }
    spec.default_enabled
}

pub(super) fn expand_dependencies_with<'a, F>(
    seeds: HashSet<&'static str>,
    mut deps_of: F,
) -> HashSet<&'static str>
where
    F: FnMut(&'static str) -> &'a [&'static str],
{
    let mut result = seeds;
    let mut stack: Vec<&'static str> = result.iter().copied().collect();

    while let Some(id) = stack.pop() {
        for &dep in deps_of(id) {
            if let Some(&dep_idx) = REGISTRY.by_id.get(dep) {
                let dep_id = REGISTRY.plugins[dep_idx].spec().id;
                if !super::support::plugin_support(dep_id).is_working() {
                    continue;
                }
                if result.insert(dep_id) {
                    stack.push(dep_id);
                }
            }
        }
    }

    result
}

/// Expands transitive `_api/*` (and non-restart dependency) closure starting from `seeds`,
/// skipping any dependency whose support status is not `Native`.
pub(super) fn expand_dependencies(seeds: HashSet<&'static str>) -> HashSet<&'static str> {
    expand_dependencies_with(seeds, |id| {
        REGISTRY
            .by_id
            .get(id)
            .map_or(&[], |&idx| REGISTRY.plugins[idx].spec().dependencies)
    })
}

/// Resolves the desired active set including transitive `_api/*` dependencies.
/// Non-Native plugins (NotYetWorking, UnsupportedOnPhoenix, BuiltIntoDiscord, and
/// UnavailableOnPlatform) never activate so they attach no hooks and do no work.
pub(super) fn compute_desired_active(cfg: &PhencordConfig) -> HashSet<&'static str> {
    let mut seeds: HashSet<&'static str> = HashSet::new();

    for p in &REGISTRY.plugins {
        let spec = p.spec();
        if !super::support::plugin_support(spec.id).is_working() {
            continue;
        }
        if is_enabled(cfg, spec) {
            seeds.insert(spec.id);
        }
    }

    // Lazily pull in dependencies of enabled plugins only (disabled plugins never pull deps).
    expand_dependencies(seeds)
}

pub(super) struct ActiveBuckets {
    pub(super) outgoing: Vec<usize>,
    pub(super) edit: Vec<usize>,
    pub(super) incoming: Vec<usize>,
    pub(super) gateway: Vec<usize>,
    pub(super) ui: Vec<usize>,
    pub(super) caps: HookCaps,
}

pub(super) fn collect_active_indices(active: &HashSet<&'static str>) -> ActiveBuckets {
    let mut caps = HookCaps::NONE;
    let mut outgoing = Vec::new();
    let mut edit = Vec::new();
    let mut incoming = Vec::new();
    let mut gateway = Vec::new();
    let mut ui = Vec::new();

    for (idx, p) in REGISTRY.plugins.iter().enumerate() {
        let spec = p.spec();
        if active.contains(spec.id) {
            caps = caps.union(spec.capabilities);
            if spec.capabilities.contains(HookCaps::OUTGOING_MESSAGE) {
                outgoing.push(idx);
            }
            if spec.capabilities.contains(HookCaps::EDIT_MESSAGE) {
                edit.push(idx);
            }
            if spec.capabilities.contains(HookCaps::INCOMING_MESSAGE) {
                incoming.push(idx);
            }
            if spec.capabilities.contains(HookCaps::GATEWAY) {
                gateway.push(idx);
            }
            if spec.capabilities.contains(HookCaps::UI) {
                ui.push(idx);
            }
        }
    }

    ActiveBuckets {
        outgoing,
        edit,
        incoming,
        gateway,
        ui,
        caps,
    }
}
