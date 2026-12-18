//! `NoMosaic`, `NoOnboardingDelay`, and `OverrideForumDefaults` native plugins.

use super::helpers::setting_select_value;
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
};

// ===========================================================================
// 2. NoMosaic (`noMosaic`)
// ===========================================================================

pub struct NoMosaicPlugin;

pub const NO_MOSAIC_SPEC: PluginSpec = PluginSpec {
    id: "noMosaic",
    name: "NoMosaic",
    description: "Removes Discord image mosaic",
    authors: &["GibsonHF"],
    tags: &["Media", "Appearance", "Chat"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::DYNAMIC_THEME.0 | HookCaps::NO_MOSAIC.0),
    settings: &[],
};

impl NativePlugin for NoMosaicPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NO_MOSAIC_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ":root { --phencord-no-mosaic: 1; }\n\
             [class*=\"mediaAttachmentsContainer\"] [class*=\"oneByOneGrid\"],\n\
             [class*=\"mediaAttachmentsContainer\"] [class*=\"twoByTwoGrid\"],\n\
             [class*=\"mediaAttachmentsContainer\"] [class*=\"threeByThreeGrid\"],\n\
             [class*=\"mediaAttachmentsContainer\"] [class*=\"imageGrid\"] {\n\
               display: flex !important;\n\
               flex-direction: column !important;\n\
               gap: 8px !important;\n\
               grid-template-columns: none !important;\n\
               max-width: 550px !important;\n\
             }\n\
             [class*=\"mediaAttachmentsContainer\"] [class*=\"imageWrapper\"],\n\
             [class*=\"mediaAttachmentsContainer\"] [class*=\"mosaicItem\"] {\n\
               width: auto !important;\n\
               height: auto !important;\n\
               max-width: 550px !important;\n\
               aspect-ratio: auto !important;\n\
               overflow: visible !important;\n\
             }\n\
             [class*=\"mediaAttachmentsContainer\"] img {\n\
               object-fit: contain !important;\n\
               width: auto !important;\n\
               height: auto !important;\n\
               max-height: 350px !important;\n\
             }\n"
            .to_owned(),
        )
    }
}

// ===========================================================================
// 3. NoOnboardingDelay (`noOnboardingDelay`)
// ===========================================================================

/// Returns the effective onboarding transition delay in milliseconds (`0` when active).
pub fn onboarding_delay_ms(plugin_enabled: bool) -> u64 {
    if plugin_enabled { 0 } else { 3_000 }
}

pub struct NoOnboardingDelayPlugin;

pub const NO_ONBOARDING_DELAY_SPEC: PluginSpec = PluginSpec {
    id: "noOnboardingDelay",
    name: "NoOnboardingDelay",
    description: "Skips the slow and annoying onboarding delay",
    authors: &["GibsonHF"],
    tags: &["Utility", "Servers"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

impl NativePlugin for NoOnboardingDelayPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &NO_ONBOARDING_DELAY_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        let delay = onboarding_delay_ms(true);
        Some(format!(
            ":root {{ --phencord-onboarding-delay: {delay}ms; }}\n\
             [class*=\"onboarding\"],\n\
             [class*=\"onboarding\"] *,\n\
             [class*=\"promptContent\"],\n\
             [class*=\"welcomeScreen\"] {{\n\
               animation-delay: 0ms !important;\n\
               animation-duration: 0ms !important;\n\
               transition-delay: 0ms !important;\n\
               transition-duration: 0ms !important;\n\
             }}\n"
        ))
    }
}

// ===========================================================================
// 4. OverrideForumDefaults (`overrideForumDefaults`)
// ===========================================================================

const FORUM_LAYOUT_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "List",
        value: "1",
    },
    SelectChoice {
        label: "Gallery",
        value: "2",
    },
];

const FORUM_SORT_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Recently Active",
        value: "0",
    },
    SelectChoice {
        label: "Date Posted",
        value: "1",
    },
];

const OVERRIDE_FORUM_DEFAULTS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "defaultLayout",
        label: "Default Layout",
        description: "Which layout to use as default",
        kind: SettingKind::Select {
            default: "1",
            options: FORUM_LAYOUT_OPTIONS,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "defaultSortOrder",
        label: "Default Sort Order",
        description: "Which sort order to use as default",
        kind: SettingKind::Select {
            default: "0",
            options: FORUM_SORT_OPTIONS,
        },
        requires_restart: false,
    },
];

/// Resolves `(layout, sort_order)` for a forum channel, keeping any explicit per-channel choice.
pub fn resolve_forum_defaults(
    channel_layout: Option<u8>,
    channel_sort: Option<u8>,
    default_layout: u8,
    default_sort: u8,
) -> (u8, u8) {
    let layout = match channel_layout {
        Some(v) if v == 1 || v == 2 => v,
        _ => if default_layout == 2 { 2 } else { 1 },
    };
    let sort = match channel_sort {
        Some(v) if v <= 1 => v,
        _ => if default_sort == 1 { 1 } else { 0 },
    };
    (layout, sort)
}

pub struct OverrideForumDefaultsPlugin;

pub const OVERRIDE_FORUM_DEFAULTS_SPEC: PluginSpec = PluginSpec {
    id: "overrideForumDefaults",
    name: "OverrideForumDefaults",
    description: "Allows you to override default forum layout/sort order. you can still change it on a per-channel basis",
    authors: &["GibsonHF"],
    tags: &["Servers", "Organisation", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: OVERRIDE_FORUM_DEFAULTS_SETTINGS,
};

impl NativePlugin for OverrideForumDefaultsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &OVERRIDE_FORUM_DEFAULTS_SPEC
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let layout_raw = setting_select_value(ctx, "defaultLayout");
        let sort_raw = setting_select_value(ctx, "defaultSortOrder");
        let (layout, sort) = resolve_forum_defaults(
            None,
            None,
            layout_raw.parse::<u8>().unwrap_or(1),
            sort_raw.parse::<u8>().unwrap_or(0),
        );
        let layout_name = if layout == 2 { "gallery" } else { "list" };
        let sort_name = if sort == 1 {
            "date-posted"
        } else {
            "recently-active"
        };
        let grid_rule = if layout == 2 {
            "[class*=\"forumOrHome\"] [class*=\"list\"] { display: grid; grid-template-columns: repeat(auto-fill, minmax(260px, 1fr)); gap: 12px; }\n"
        } else {
            "[class*=\"forumOrHome\"] [class*=\"list\"] { display: flex; flex-direction: column; gap: 8px; }\n"
        };
        Some(format!(
            ":root {{\n\
               --phencord-forum-default-layout: {layout};\n\
               --phencord-forum-default-layout-name: \"{layout_name}\";\n\
               --phencord-forum-default-sort-order: {sort};\n\
               --phencord-forum-default-sort-name: \"{sort_name}\";\n\
             }}\n\
             {grid_rule}"
        ))
    }
}
