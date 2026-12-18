use crate::plugins::api::{HookCaps, NativePlugin, PluginSpec};

const SUMMARIES_SPEC: PluginSpec = PluginSpec {
    id: "summaries",
    name: "Summaries",
    description: "Discord already has this: use the Show Summaries button in a channel's toolbar. Server owners turn it on under Engagement in Server Settings.",
    authors: &["GibsonHF"],
    tags: &["Chat", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

pub(super) struct SummariesPlugin;

impl NativePlugin for SummariesPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SUMMARIES_SPEC
    }
}
