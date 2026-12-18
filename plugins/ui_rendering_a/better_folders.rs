use std::collections::BTreeSet;

use super::better_folders_sidebar as sidebar;
use crate::plugin_bus::better_folders;
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, UiAction, UiNode,
    UiTarget,
};

const BETTER_FOLDERS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "closeAllFolders",
        label: "Close All Folders",
        description: "Close all folders when selecting a server not in a folder. Not active yet: Phoenix still needs a live check for this one.",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "closeAllHomeButton",
        label: "Close All Home Button",
        description: "Close all folders when clicking on the home button. Not active yet: Phoenix still needs a live check for this one.",
        kind: SettingKind::Bool { default: false },
        requires_restart: true,
    },
    SettingDef {
        key: "closeOthers",
        label: "Close Others",
        description: "Close other folders when opening a folder",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "closeServerFolder",
        label: "Close Server Folder",
        description: "Close folder when selecting a server in that folder. Not active yet: Phoenix still needs a live check for this one.",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "forceOpen",
        label: "Force Open",
        description: "Force a folder to open when switching to a server of that folder. Not active yet: Phoenix still needs a live check for this one.",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "sidebar",
        label: "Sidebar (experimental)",
        description: "Show the icons of expanded folders in a separate column next to the server list. Clicking an icon opens that server.",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
];

pub const BETTER_FOLDERS_SPEC: PluginSpec = PluginSpec {
    id: "betterFolders",
    name: "BetterFolders",
    description: "Adds folder related improvements. The dedicated sidebar is experimental.",
    authors: &["GibsonHF"],
    tags: &["Organisation", "Servers", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::CLIENT_GATES
        .union(HookCaps::GATEWAY)
        .union(HookCaps::UI),
    settings: BETTER_FOLDERS_SETTINGS,
};

/// Resolved `BetterFolders` behavior settings snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BetterFoldersSettings {
    pub close_all_folders: bool,
    pub close_all_home_button: bool,
    pub close_others: bool,
    pub close_server_folder: bool,
    pub force_open: bool,
}

impl BetterFoldersSettings {
    pub fn from_ctx(ctx: &PluginContext<'_>) -> Self {
        Self {
            close_all_folders: ctx.bool("closeAllFolders"),
            close_all_home_button: ctx.bool("closeAllHomeButton"),
            close_others: ctx.bool("closeOthers"),
            close_server_folder: ctx.bool("closeServerFolder"),
            force_open: ctx.bool("forceOpen"),
        }
    }

    /// Computes next expanded folder set when toggling `folder_id`.
    #[allow(dead_code)]
    pub fn apply_folder_toggle(&self, expanded: &mut BTreeSet<u64>, folder_id: u64) {
        if expanded.contains(&folder_id) {
            expanded.remove(&folder_id);
        } else {
            if self.close_others {
                expanded.clear();
            }
            expanded.insert(folder_id);
        }
    }

    /// Computes next expanded folder set when navigating to a guild (or home when `is_home`).
    #[allow(dead_code)]
    pub fn apply_guild_navigation(
        &self,
        expanded: &mut BTreeSet<u64>,
        containing_folder: Option<u64>,
        is_home: bool,
    ) {
        if is_home {
            if self.close_all_home_button {
                expanded.clear();
            }
            return;
        }
        match containing_folder {
            None => {
                if self.close_all_folders {
                    expanded.clear();
                }
            }
            Some(fid) => {
                if self.close_server_folder {
                    expanded.remove(&fid);
                } else if self.force_open {
                    if self.close_others {
                        expanded.clear();
                    }
                    expanded.insert(fid);
                }
            }
        }
    }
}

pub struct BetterFoldersPlugin;

fn sync_bus(wanted: bool, ctx: &PluginContext<'_>) {
    let settings = BetterFoldersSettings::from_ctx(ctx);
    better_folders::configure(wanted, wanted && settings.close_others);
}

impl NativePlugin for BetterFoldersPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &BETTER_FOLDERS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        sync_bus(true, ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        sync_bus(true, ctx);
        ctx.refresh_ui();
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        sync_bus(false, ctx);
        sidebar::reset();
    }

    fn on_gateway_event(&self, event: &str, data: &serde_json::Value, ctx: &PluginContext<'_>) {
        sidebar::ingest_gateway(event, data, ctx);
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        sidebar::SIDEBAR_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        sidebar::on_ui(node, ctx);
    }

    fn on_ui_action(&self, action: UiAction, _ctx: &PluginContext<'_>) {
        sidebar::open_guild(action);
    }
}
