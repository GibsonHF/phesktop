//! `PinDMs` native plugin (`pinDms`).

use crate::plugins::api::{HookCaps, NativePlugin, PluginSpec};

pub struct PinDmsPlugin;

pub const PIN_DMS_SPEC: PluginSpec = PluginSpec {
    id: "pinDms",
    name: "PinDMs",
    description: "Discord already has this: right-click a DM and pin it.",
    authors: &["GibsonHF"],
    tags: &["Friends", "Organisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

impl NativePlugin for PinDmsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &PIN_DMS_SPEC
    }
}
