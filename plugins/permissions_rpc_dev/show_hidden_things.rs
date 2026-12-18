//! ShowHiddenThings plugin: timeout icons on member rows and the paused invites indicator.

use crate::plugin_bus::invites_paused;
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, UiNode, UiTarget,
};
use crate::plugins::people::anchors::{self, Surface};
use crate::plugins::people::{decor, directory};

use super::helpers::current_epoch_secs;
use super::show_timeout_duration::format_timeout_duration;

const SHOW_HIDDEN_THINGS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "showTimeouts",
        label: "Show Timeouts",
        description: "Show member timeout icons in chat.",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
    SettingDef {
        key: "showInvitesPaused",
        label: "Show Invites Paused",
        description: "Show the invites paused tooltip in the server list.",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
    SettingDef {
        key: "showModView",
        label: "Show Mod View",
        description: "Show the member mod view context menu item in all servers. Not available on Phoenix: mod view needs member safety data only moderators receive.",
        kind: SettingKind::Bool { default: true },
        requires_restart: true,
    },
];

const SHOW_HIDDEN_THINGS_SPEC: PluginSpec = PluginSpec {
    id: "showHiddenThings",
    name: "ShowHiddenThings",
    description: "Displays various hidden & moderator-only things regardless of permissions.",
    authors: &["GibsonHF"],
    tags: &["Servers", "Utility"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::GATEWAY.0),
    settings: SHOW_HIDDEN_THINGS_SETTINGS,
};

const TIMEOUT_TARGETS: &[UiTarget] = &[anchors::MEMBER_ROW];

pub(super) struct ShowHiddenThingsPlugin;

impl NativePlugin for ShowHiddenThingsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SHOW_HIDDEN_THINGS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        invites_paused::set_wanted(ctx.bool("showInvitesPaused"));
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        invites_paused::set_wanted(ctx.bool("showInvitesPaused"));
        ctx.refresh_ui();
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        invites_paused::set_wanted(false);
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TIMEOUT_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        if !ctx.bool("showTimeouts") {
            return;
        }
        let Some(subject) = anchors::subject(node) else {
            return;
        };
        if subject.surface != Surface::MemberList {
            return;
        }
        let Some(guild_id) = subject.guild_id else {
            return;
        };
        let Some(remaining) =
            directory::timeout_remaining(guild_id, subject.user_id, current_epoch_secs())
        else {
            return;
        };
        let username = directory::display_name(Some(guild_id), subject.user_id);
        let compact = format_timeout_duration(remaining, "ssalggnikool");
        let _ = anchors::place_indicator(
            node,
            subject.surface,
            decor::timeout_text(&username, &compact, false),
        );
    }
}
