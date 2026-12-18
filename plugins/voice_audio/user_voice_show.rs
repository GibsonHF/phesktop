use serde_json::Value;

use crate::plugins::api::{
    actions, HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, UiAction,
    UiNode, UiTarget,
};
use crate::plugins::people::anchors::{self, Surface};
use crate::plugins::people::decor::{self, KEY_JUMP_TO_VOICE};
use crate::plugins::people::directory;

// ===========================================================================
// 8. UserVoiceShow (`userVoiceShow`)
// ===========================================================================

const USER_VOICE_SHOW_DEPENDENCIES: &[&str] =
    &["_api/memberListDecorators", "_api/messageDecorations"];

const USER_VOICE_SHOW_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "showInUserProfileModal",
        label: "Show In User Profile Modal",
        description: "Show a user's Voice Channel indicator in their profile next to the name",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "showInMemberList",
        label: "Show In Member List",
        description: "Show a user's Voice Channel indicator in the member and DMs list",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

const USER_VOICE_SHOW_SPEC: PluginSpec = PluginSpec {
    id: "userVoiceShow",
    name: "UserVoiceShow",
    description: "Shows an indicator when a user is in a Voice Channel",
    authors: &["GibsonHF"],
    tags: &["Voice", "Appearance", "Friends"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: USER_VOICE_SHOW_DEPENDENCIES,
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::GATEWAY.0 | HookCaps::INCOMING_MESSAGE.0),
    settings: USER_VOICE_SHOW_SETTINGS,
};

const VOICE_TARGETS: &[UiTarget] = &[
    anchors::MEMBER_ROW,
    anchors::PROFILE_FRAME,
    anchors::PROFILE_BADGES,
];

pub(super) struct UserVoiceShowPlugin;

impl NativePlugin for UserVoiceShowPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &USER_VOICE_SHOW_SPEC
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        VOICE_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        let Some(subject) = anchors::subject(node) else {
            return;
        };
        let enabled = match subject.surface {
            Surface::MemberList => ctx.bool("showInMemberList"),
            Surface::Profile => ctx.bool("showInUserProfileModal"),
            Surface::Message => return,
        };
        if !enabled {
            return;
        }
        if let Some(ui) = decor::voice_indicator(subject.user_id) {
            let _ = anchors::place_indicator(node, subject.surface, ui);
        }
    }

    fn on_ui_action(&self, action: UiAction, _ctx: &PluginContext<'_>) {
        if action.key != KEY_JUMP_TO_VOICE {
            return;
        }
        let channel_id = action.arg;
        let guild_id = directory::guild_of_channel(channel_id);
        let path = match guild_id {
            Some(guild_id) => format!("/channels/{guild_id}/{channel_id}"),
            None => format!("/channels/@me/{channel_id}"),
        };
        let _ = actions::navigate(&path, |guild, channel| {
            channel == channel_id && guild == guild_id
        });
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        directory::note_message(msg);
        false
    }
}
