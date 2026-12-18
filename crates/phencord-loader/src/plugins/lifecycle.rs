//! Strictly lazy boot initialization, hot-reload synchronization, and restart-banner tracking.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};

use phencord_common::PhencordConfig;

use super::api::{HookCaps, PluginContext, PluginSpec};
use super::fakenitro;
use super::registry::{
    canonical_plugin_id, collect_active_indices, compute_desired_active, expand_dependencies,
    is_enabled, FAKENITRO_SPEC, REGISTRY,
};
use super::support::plugin_support;

pub(super) struct ManagerState {
    boot_initialized: bool,
    boot_enabled: HashSet<&'static str>,
    active: HashSet<&'static str>,
    /// Active plugins sorted stably by registration index for deterministic dispatch.
    pub(super) active_outgoing: Vec<usize>,
    pub(super) active_edit: Vec<usize>,
    pub(super) active_incoming: Vec<usize>,
    pub(super) active_gateway: Vec<usize>,
    pub(super) active_ui: Vec<usize>,
    pub(super) last_config: Arc<PhencordConfig>,
}

impl Default for ManagerState {
    fn default() -> Self {
        Self {
            boot_initialized: false,
            boot_enabled: HashSet::new(),
            active: HashSet::new(),
            active_outgoing: Vec::new(),
            active_edit: Vec::new(),
            active_incoming: Vec::new(),
            active_gateway: Vec::new(),
            active_ui: Vec::new(),
            last_config: Arc::new(PhencordConfig::default()),
        }
    }
}

pub(super) static STATE: LazyLock<RwLock<ManagerState>> =
    LazyLock::new(|| RwLock::new(ManagerState::default()));
static APPLY_LOCK: Mutex<()> = Mutex::new(());
static ACTIVE_CAPS_MASK: AtomicU32 = AtomicU32::new(0);

/// Returns whether a plugin ID is currently active in RAM.
#[allow(dead_code)]
pub fn is_active(id: &str) -> bool {
    let cid = canonical_plugin_id(id);
    if cid == FAKENITRO_SPEC.id {
        return fakenitro::was_hooked_at_boot();
    }
    STATE
        .read()
        .map(|st| st.active.contains(cid))
        .unwrap_or(false)
}

/// Returns the number of currently active (enabled) native plugins (excluding FakeNitro).
#[allow(dead_code)]
pub fn active_count() -> usize {
    STATE.read().map(|st| st.active.len()).unwrap_or(0)
}

/// Fast lock-free check whether any currently active native plugin subscribes to `cap`.
#[inline]
pub fn has_active_cap(cap: HookCaps) -> bool {
    (ACTIVE_CAPS_MASK.load(Ordering::Acquire) & cap.0) != 0
}

/// Union of all hook capabilities required by currently active native plugins.
#[inline]
pub fn active_caps() -> HookCaps {
    HookCaps(ACTIVE_CAPS_MASK.load(Ordering::Acquire))
}

/// Returns whether `FakeNitro` should install its native hooks at boot for `cfg`.
pub fn fakenitro_should_install(cfg: &PhencordConfig) -> bool {
    cfg.fake_nitro.enabled && plugin_support(FAKENITRO_SPEC.id).is_working()
}

/// Computes the combined bus hook capabilities requested at boot (active native plugins plus
/// FakeNitro's shared message pipeline only when FakeNitro is enabled and installed).
pub(crate) fn boot_bus_caps(
    native_caps: HookCaps,
    cfg: &PhencordConfig,
    fakenitro_installed: bool,
) -> HookCaps {
    if cfg.fake_nitro.enabled && fakenitro_installed {
        native_caps.union(
            HookCaps::OUTGOING_MESSAGE
                .union(HookCaps::EDIT_MESSAGE)
                .union(HookCaps::INCOMING_MESSAGE),
        )
    } else {
        native_caps
    }
}

/// Total active plugin count reported in the boot log (counts FakeNitro only when installed).
pub(crate) fn boot_active_count(native_active: usize, fakenitro_installed: bool) -> usize {
    native_active + usize::from(fakenitro_installed)
}

/// Summary returned by boot-time plugin initialization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootSummary {
    pub fakenitro_installed: bool,
    pub bus_caps: HookCaps,
    pub active_count: usize,
    pub partial_plugins: Vec<&'static str>,
}

/// Boot-time lazy initialization reading `FakeNitro` boot status from `fakenitro::was_hooked_at_boot()`.
#[cfg(test)]
pub fn init_at_boot(cfg: &PhencordConfig) -> BootSummary {
    init_at_boot_with_fakenitro(cfg, fakenitro::was_hooked_at_boot())
}

/// Boot-time initialization taking the explicit `fakenitro_installed` outcome from bootstrap.
pub fn init_at_boot_with_fakenitro(
    cfg: &PhencordConfig,
    fakenitro_installed: bool,
) -> BootSummary {
    let _apply_guard = APPLY_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    init_at_boot_locked(cfg, fakenitro_installed)
}

fn init_at_boot_locked(cfg: &PhencordConfig, fakenitro_installed: bool) -> BootSummary {
    let desired = compute_desired_active(cfg);

    // Publish `st.active` BEFORE calling `on_enable` so UI-thread jobs enqueued from `on_enable`
    // immediately observe `is_active(id) == true`, while keeping dispatch buckets (`st.active_*`)
    // unpublished until `on_enable` completes so no hook callback sees a half-initialized plugin.
    {
        let mut st = STATE.write().unwrap_or_else(PoisonError::into_inner);
        st.boot_enabled = desired.clone();
        st.active = desired.clone();
        st.last_config = Arc::new(cfg.clone());
    }

    for p in &REGISTRY.plugins {
        let spec = p.spec();
        if desired.contains(spec.id) {
            let ctx = PluginContext::new(spec, cfg);
            crate::actions::with_plugin_scope(spec.id, || p.on_enable(&ctx));
        }
    }

    let buckets = collect_active_indices(&desired);
    let caps = buckets.caps;
    {
        let mut st = STATE.write().unwrap_or_else(PoisonError::into_inner);
        st.boot_initialized = true;
        st.active_outgoing = buckets.outgoing;
        st.active_edit = buckets.edit;
        st.active_incoming = buckets.incoming;
        st.active_gateway = buckets.gateway;
        st.active_ui = buckets.ui;
    }
    ACTIVE_CAPS_MASK.store(caps.0, Ordering::Release);

    // Attach ONLY the native hooks required by enabled plugins (plus FakeNitro if installed).
    let total_bus_caps = boot_bus_caps(caps, cfg, fakenitro_installed);
    if !total_bus_caps.is_empty() {
        crate::plugin_bus::ensure_caps(total_bus_caps);
    }

    // Log one line per active plugin running with partial availability on this platform/build.
    let mut partial_plugins = Vec::new();
    if fakenitro_installed {
        if let Some((_, body)) = super::support::plugin_partial_notice(FAKENITRO_SPEC.id) {
            log::info!("plugins: {} partial at boot: {body}", FAKENITRO_SPEC.id);
            partial_plugins.push(FAKENITRO_SPEC.id);
        }
    }
    for p in &REGISTRY.plugins {
        let id = p.spec().id;
        if desired.contains(id) {
            if let Some((_, body)) = super::support::plugin_partial_notice(id) {
                log::info!("plugins: {id} partial at boot: {body}");
                partial_plugins.push(id);
            }
        }
    }

    let total = REGISTRY.plugins.len() + 1;
    let enabled_total = boot_active_count(desired.len(), fakenitro_installed);
    log::info!(
        "plugins: lazy boot complete ({total} native plugins registered, {enabled_total} active, {} skipped with 0 hooks, caps={:#x})",
        total.saturating_sub(enabled_total),
        total_bus_caps.0
    );
    BootSummary {
        fakenitro_installed,
        bus_caps: total_bus_caps,
        active_count: enabled_total,
        partial_plugins,
    }
}

/// Synchronizes live enabled/disabled transitions and settings changes when `config.json` updates.
/// Hot-reload plugins (`requires_restart == false`) activate/deactivate immediately and attach
/// hooks lazily on demand; restart-required plugins stay in their boot state until relaunch.
pub fn apply_config(cfg: &PhencordConfig) {
    let _apply_guard = APPLY_LOCK.lock().unwrap_or_else(PoisonError::into_inner);

    let (next_active, to_enable, to_disable, to_refresh) = {
        let mut st = STATE.write().unwrap_or_else(PoisonError::into_inner);

        if !st.boot_initialized {
            drop(st);
            let _ = init_at_boot_locked(cfg, fakenitro::was_hooked_at_boot());
            return;
        }

        // Compute effective non-dependency roots first so `_api/*` dependencies stay strictly
        // synchronized with plugins that are actually active (respecting `requires_restart`).
        let mut effective_roots: HashSet<&'static str> = HashSet::new();
        for p in &REGISTRY.plugins {
            let spec = p.spec();
            if spec.id.starts_with("_api/") && !spec.required {
                continue;
            }
            if !plugin_support(spec.id).is_working() {
                continue;
            }
            let effective_on = if !spec.requires_restart {
                is_enabled(cfg, spec)
            } else {
                st.active.contains(spec.id)
            };
            if effective_on {
                effective_roots.insert(spec.id);
            }
        }
        let next_active = expand_dependencies(effective_roots);

        let mut to_enable: Vec<usize> = Vec::new();
        let mut to_disable: Vec<usize> = Vec::new();
        let mut to_refresh: Vec<usize> = Vec::new();

        for (idx, p) in REGISTRY.plugins.iter().enumerate() {
            let spec = p.spec();
            let want = next_active.contains(spec.id);
            let is_on = st.active.contains(spec.id);

            if want && !is_on {
                to_enable.push(idx);
            } else if !want && is_on {
                to_disable.push(idx);
            } else if is_on && want {
                let prev_settings = st.last_config.plugin_settings.get(spec.id);
                let next_settings = cfg.plugin_settings.get(spec.id);
                if prev_settings != next_settings {
                    to_refresh.push(idx);
                }
            }
        }

        // Remove disabled plugins from `st.active_*` BEFORE calling `on_disable`, and hold off
        // inserting newly enabled plugins until AFTER their `on_enable` completes.
        if !to_disable.is_empty() {
            for &idx in &to_disable {
                st.active.remove(REGISTRY.plugins[idx].spec().id);
            }
            let kept = collect_active_indices(&st.active);
            st.active_outgoing = kept.outgoing;
            st.active_edit = kept.edit;
            st.active_incoming = kept.incoming;
            st.active_gateway = kept.gateway;
            st.active_ui = kept.ui;
            ACTIVE_CAPS_MASK.store(kept.caps.0, Ordering::Release);
        }
        st.last_config = Arc::new(cfg.clone());

        (next_active, to_enable, to_disable, to_refresh)
    };

    for idx in to_disable {
        let p = &REGISTRY.plugins[idx];
        let id = p.spec().id;
        crate::actions::drop_plugin_jobs(id);
        crate::menus::unregister_plugin(id);
        let ctx = PluginContext::new(p.spec(), cfg);
        crate::actions::with_plugin_scope(id, || p.on_disable(&ctx));
        crate::actions::drop_plugin_jobs(id);
        crate::menus::unregister_plugin(id);
        super::dispatch::note_disabled(id);
    }
    // Mark newly enabled plugins active in `st.active` BEFORE calling `on_enable` so UI-thread
    // jobs enqueued from `on_enable` never race with `!is_owner_active(id)` and get dropped.
    // Dispatch buckets (`st.active_*`) stay untouched until after `on_enable` completes.
    if !to_enable.is_empty() {
        let mut st = STATE.write().unwrap_or_else(PoisonError::into_inner);
        for &idx in &to_enable {
            st.active.insert(REGISTRY.plugins[idx].spec().id);
        }
    }
    for idx in &to_enable {
        let p = &REGISTRY.plugins[*idx];
        let id = p.spec().id;
        let ctx = PluginContext::new(p.spec(), cfg);
        crate::actions::with_plugin_scope(id, || p.on_enable(&ctx));
        super::dispatch::note_enabled_at_runtime(p.spec());
    }
    for idx in to_refresh {
        let p = &REGISTRY.plugins[idx];
        let id = p.spec().id;
        let ctx = PluginContext::new(p.spec(), cfg);
        crate::actions::with_plugin_scope(id, || p.on_settings_changed(&ctx));
    }

    let new_caps = {
        let mut st = STATE.write().unwrap_or_else(PoisonError::into_inner);
        st.active = next_active;
        let buckets = collect_active_indices(&st.active);
        st.active_outgoing = buckets.outgoing;
        st.active_edit = buckets.edit;
        st.active_incoming = buckets.incoming;
        st.active_gateway = buckets.gateway;
        st.active_ui = buckets.ui;
        buckets.caps
    };

    ACTIVE_CAPS_MASK.store(new_caps.0, Ordering::Release);

    let mut bus_caps = new_caps;
    if cfg.fake_nitro.enabled && fakenitro::was_hooked_at_boot() {
        bus_caps = bus_caps.union(
            HookCaps::OUTGOING_MESSAGE
                .union(HookCaps::EDIT_MESSAGE)
                .union(HookCaps::INCOMING_MESSAGE),
        );
    }
    crate::plugin_bus::ensure_caps(bus_caps);
}

/// A restart changes nothing for a plugin that cannot work, so such a plugin never asks for one.
pub(super) fn restart_applies(spec: &PluginSpec) -> bool {
    spec.requires_restart
        && !spec.required
        && !spec.hidden
        && plugin_support(spec.id).is_working()
}

/// Returns `true` if `FakeNitro` or any `requires_restart` native plugin's enabled state differs
/// from its boot-time state (drives the amber `Restart required!` banner in Plugins UI).
pub fn needs_restart(cfg: &PhencordConfig) -> bool {
    if super::dispatch::waiting_for_ready()
        && crate::plugin_bus::attached_caps().contains(HookCaps::GATEWAY)
    {
        return true;
    }
    if cfg.fake_nitro.enabled != fakenitro::was_hooked_at_boot()
        && plugin_support(FAKENITRO_SPEC.id).is_working()
    {
        return true;
    }
    let Ok(st) = STATE.read() else {
        return false;
    };
    if !st.boot_initialized {
        return false;
    }
    for p in &REGISTRY.plugins {
        let spec = p.spec();
        if restart_applies(spec) {
            let want = is_enabled(cfg, spec);
            let was = st.boot_enabled.contains(spec.id);
            if want != was {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
pub fn reset_for_tests() {
    // Disable every active plugin before clearing manager state so module-level static state
    // (e.g. `VolumeBooster`, `SilentTyping`) is restored even when a test assertion panics.
    let (to_disable, cfg) = {
        let st = STATE.read().unwrap_or_else(PoisonError::into_inner);
        let ids: Vec<usize> = REGISTRY
            .plugins
            .iter()
            .enumerate()
            .filter(|(_, p)| st.active.contains(p.spec().id))
            .map(|(idx, _)| idx)
            .collect();
        (ids, Arc::clone(&st.last_config))
    };
    if let Ok(mut st) = STATE.write() {
        *st = ManagerState::default();
    }
    ACTIVE_CAPS_MASK.store(0, Ordering::Release);
    for idx in to_disable {
        let p = &REGISTRY.plugins[idx];
        let ctx = PluginContext::new(p.spec(), &cfg);
        p.on_disable(&ctx);
    }
    crate::plugin_bus::reset_for_tests();
    crate::menus::reset_for_tests();
    super::api::clear_current_user_id_for_tests();
    super::availability::reset_for_tests();
    super::dispatch::reset_gateway_state_for_tests();
    crate::plugin_bus::telemetry::reset_crash_block_asked_for_tests();
    phencord_themes::ThemeEngine::global().clear_plugin_overrides();
}
