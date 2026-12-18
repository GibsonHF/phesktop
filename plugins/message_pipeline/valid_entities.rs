//! ValidUser plugin.
//!
//! It needs Discord to fetch a user it has not loaded and put it into its own state. Phencord has no
//! hook on Phoenix's state for that yet, so it attaches nothing and changes no message (listed as not
//! working yet).

use crate::plugins::api::{HookCaps, NativePlugin, PluginSpec};

// ===========================================================================
// 16. ValidUser
// ===========================================================================

static VALID_USER_SPEC: PluginSpec = PluginSpec {
    id: "validUser",
    name: "ValidUser",
    description: "Fix mentions for unknown users showing up as '@unknown-user' (hover over a mention to fix it)",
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

pub(super) struct ValidUserPlugin;

impl ValidUserPlugin {
    pub(super) fn new() -> Self {
        Self
    }
}

impl NativePlugin for ValidUserPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &VALID_USER_SPEC
    }
}
