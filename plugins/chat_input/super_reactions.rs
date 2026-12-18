//! `SuperReactionTweaks` native plugin and lock-free atomic settings bridge for burst detours.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

static SUPER_REACTION_STATE: AtomicU32 = AtomicU32::new(0);

/// Live runtime settings for `SuperReactionTweaks` read lock-free by native detours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SuperReactionConfig {
    pub enabled: bool,
    pub super_react_by_default: bool,
    pub unlimited: bool,
    pub playing_limit: usize,
}

fn pack_super_reaction_state(cfg: SuperReactionConfig) -> u32 {
    if !cfg.enabled {
        return 0;
    }
    let limit = (cfg.playing_limit.min(100) as u32) << 8;
    1 | (u32::from(cfg.super_react_by_default) << 1) | (u32::from(cfg.unlimited) << 2) | limit
}

pub fn super_reaction_config() -> SuperReactionConfig {
    let raw = SUPER_REACTION_STATE.load(Ordering::Acquire);
    SuperReactionConfig {
        enabled: (raw & 1) != 0,
        super_react_by_default: (raw & (1 << 1)) != 0,
        unlimited: (raw & (1 << 2)) != 0,
        playing_limit: ((raw >> 8) & 0xff) as usize,
    }
}

/// Computes the count value returned to Discord's `start_burst` (`<= 4` allows, `> 4` blocks).
pub fn effective_burst_playing_count(actual_playing: usize, cfg: SuperReactionConfig) -> usize {
    if !cfg.enabled {
        return actual_playing;
    }
    if cfg.unlimited {
        return 0;
    }
    if cfg.playing_limit == 0 || actual_playing >= cfg.playing_limit {
        usize::MAX
    } else {
        0
    }
}

pub(super) struct SuperReactionTweaks;

static SUPER_REACTION_TWEAKS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "superReactByDefault",
        label: "Super React By Default",
        description: "Reaction picker will default to Super Reactions",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "unlimitedSuperReactionPlaying",
        label: "Unlimited Super Reaction Playing",
        description: "Remove the limit on Super Reactions playing at once",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "superReactionPlayingLimit",
        label: "Super Reaction Playing Limit",
        description: "Max Super Reactions to play at once. 0 to disable playing Super Reactions",
        kind: SettingKind::Number {
            default: 20.0,
            min: 0.0,
            max: 100.0,
            step: 1.0,
            unit: "",
        },
        requires_restart: false,
    },
];

static SUPER_REACTION_TWEAKS_SPEC: PluginSpec = PluginSpec {
    id: "superReactionTweaks",
    name: "SuperReactionTweaks",
    description: "Customize the limit of Super Reactions playing at once, and super react by default",
    authors: &["GibsonHF"],
    tags: &["Reactions", "Emotes"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::CLIENT_GATES,
    settings: SUPER_REACTION_TWEAKS_SETTINGS,
};

impl NativePlugin for SuperReactionTweaks {
    fn spec(&self) -> &'static PluginSpec {
        &SUPER_REACTION_TWEAKS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let state = SuperReactionConfig {
            enabled: true,
            super_react_by_default: ctx.bool("superReactByDefault"),
            unlimited: ctx.bool("unlimitedSuperReactionPlaying"),
            playing_limit: ctx.usize("superReactionPlayingLimit").clamp(0, 100),
        };
        SUPER_REACTION_STATE.store(pack_super_reaction_state(state), Ordering::Release);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.on_enable(ctx);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        SUPER_REACTION_STATE.store(0, Ordering::Release);
    }
}
