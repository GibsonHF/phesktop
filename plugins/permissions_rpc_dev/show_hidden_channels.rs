//! ShowHiddenChannels plugin: voice channels you cannot see, with who is connected.

use crate::plugin_bus::hidden_channels;
use crate::plugins::api::actions::{self, StoreView};
use crate::plugins::api::menus::{self, MenuItemSpec, MenuKind};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind, Ui,
    UiAction, UiColor,
};
use crate::plugins::people::directory;

use super::helpers::read_select_setting;

const PLUGIN_ID: &str = "showHiddenChannels";
const KEY_OPEN: u32 = 1;
const AVATAR_SIZE: f32 = 24.0;
const MODAL_TITLE: &str = "Hidden Voice Channels";

const CHANNEL_FILTER_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "All hidden channels",
        value: "0",
    },
    SelectChoice {
        label: "Only voice and stage channels",
        value: "1",
    },
    SelectChoice {
        label: "Only voice and stage channels with users connected",
        value: "2",
    },
];

const SHOW_MODE_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Plain style with Lock Icon instead",
        value: "0",
    },
    SelectChoice {
        label: "Muted style with hidden eye icon on the right",
        value: "1",
    },
];

const SHOW_HIDDEN_CHANNELS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "channelFilter",
        label: "Channel Filter",
        description: "Which hidden channels to show. Other hidden channels only show their name and topic if Discord didn't hide them, but in voice channels you can still see who's connected.",
        kind: SettingKind::Select {
            default: "0",
            options: CHANNEL_FILTER_OPTIONS,
        },
        requires_restart: true,
    },
    SettingDef {
        key: "showMode",
        label: "Show Mode",
        description: "The mode used to display hidden channels.",
        kind: SettingKind::Select {
            default: "0",
            options: SHOW_MODE_OPTIONS,
        },
        requires_restart: true,
    },
    SettingDef {
        key: "sidebarRows",
        label: "List In Channel List",
        description: "Lists hidden channels in the channel list in their normal place. Experimental: not yet verified in the client, so it stays off until you turn it on.",
        kind: SettingKind::Bool { default: false },
        requires_restart: true,
    },
];

const SHOW_HIDDEN_CHANNELS_SPEC: PluginSpec = PluginSpec {
    id: PLUGIN_ID,
    name: "ShowHiddenChannels",
    description: "Shows hidden channels. Discord heavily limited this functionality. More info in the plugin settings.",
    authors: &["GibsonHF"],
    tags: &["Servers", "Utility"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::UI.0 | HookCaps::GATEWAY.0),
    settings: SHOW_HIDDEN_CHANNELS_SETTINGS,
};

/// Evaluates whether a locked/hidden channel should be displayed in the channel sidebar
/// according to `channelFilter` (Discord channel types: 2 = GuildVoice, 13 = GuildStageVoice).
pub fn should_show_hidden_channel(
    channel_type: u8,
    connected_users: usize,
    ctx: &PluginContext<'_>,
) -> bool {
    let is_voice_or_stage = matches!(channel_type, 2 | 13);
    match read_select_setting(ctx, "channelFilter", "0").trim() {
        "1" => is_voice_or_stage,
        "2" => is_voice_or_stage && connected_users > 0,
        _ => true,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HiddenVoiceChannel {
    pub(super) channel_id: u64,
    pub(super) user_ids: Vec<u64>,
}

pub(super) fn hidden_voice_channels(
    listed: &[u64],
    occupied: Vec<(u64, Vec<u64>)>,
) -> Vec<HiddenVoiceChannel> {
    occupied
        .into_iter()
        .filter(|(channel_id, user_ids)| !user_ids.is_empty() && !listed.contains(channel_id))
        .map(|(channel_id, user_ids)| HiddenVoiceChannel {
            channel_id,
            user_ids,
        })
        .collect()
}

fn occupant_row(guild_id: u64, user_id: u64) -> Ui {
    Ui::row(
        8.0,
        vec![
            Ui::avatar(directory::avatar_url(Some(guild_id), user_id, 64), AVATAR_SIZE),
            Ui::text(directory::display_name(Some(guild_id), user_id)),
        ],
    )
}

fn channel_block(guild_id: u64, channel: &HiddenVoiceChannel) -> Ui {
    let heading = Ui::row(
        6.0,
        vec![
            Ui::icon("Lock", 16.0),
            Ui::text(format!("Locked voice channel {}", channel.channel_id)).weight(600.0),
        ],
    );
    let mut children = vec![heading];
    children.extend(
        channel
            .user_ids
            .iter()
            .map(|&user_id| occupant_row(guild_id, user_id)),
    );
    Ui::column(6.0, children)
}

pub(super) fn modal_body(guild_id: u64, channels: &[HiddenVoiceChannel]) -> Ui {
    if channels.is_empty() {
        return Ui::text("Nobody is connected to a voice channel you cannot see.");
    }
    let mut children: Vec<Ui> = channels
        .iter()
        .map(|channel| channel_block(guild_id, channel))
        .collect();
    children.push(
        Ui::text("Discord no longer sends names or topics for channels you cannot access.")
            .color(UiColor::Muted)
            .size(12.0),
    );
    Ui::column(14.0, children)
}

fn listed_channels(view: &StoreView<'_>, guild_id: u64) -> Option<Vec<u64>> {
    view.guild(guild_id)
        .map(|guild| guild.channel_ids)
        .filter(|ids| !ids.is_empty())
}

fn show_modal(body: Ui) {
    let Some(index) = crate::plugins::ui_plugin_index(PLUGIN_ID) else {
        return;
    };
    crate::gpui::open_ui_modal(index, MODAL_TITLE.to_owned(), body);
    #[cfg(not(test))]
    crate::ui_tap::request_refresh();
}

fn open_for_guild(guild_id: u64) {
    let requested = actions::read(
        move |view| listed_channels(view, guild_id),
        move |listed| {
            let Some(listed) = listed.flatten() else {
                show_modal(Ui::text(
                    "Discord's channel list for this server could not be read, so hidden channels cannot be told apart.",
                ));
                return;
            };
            let hidden = hidden_voice_channels(&listed, directory::voice_channels(guild_id));
            log::info!(
                "showHiddenChannels: {} listed channels, {} hidden voice channels",
                listed.len(),
                hidden.len()
            );
            show_modal(modal_body(guild_id, &hidden));
        },
    );
    if !requested {
        show_modal(Ui::text("Discord's store is not available right now."));
    }
}

fn sync_sidebar_rows(ctx: &PluginContext<'_>) {
    let mode = match read_select_setting(ctx, "channelFilter", "0").trim() {
        "1" => hidden_channels::MODE_VOICE,
        "2" => hidden_channels::MODE_VOICE_OCCUPIED,
        _ => hidden_channels::MODE_ALL,
    };
    hidden_channels::configure(ctx.bool("sidebarRows"), mode);
}

pub(super) struct ShowHiddenChannelsPlugin;

impl NativePlugin for ShowHiddenChannelsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SHOW_HIDDEN_CHANNELS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        sync_sidebar_rows(ctx);
        menus::register_contributor(PLUGIN_ID, &[MenuKind::Guild], |target| {
            if target.guild_id.is_none() {
                return Vec::new();
            }
            vec![MenuItemSpec::action(
                "show-hidden-channels",
                MODAL_TITLE,
                Some("Lock"),
                PLUGIN_ID,
                KEY_OPEN,
            )]
        });
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        sync_sidebar_rows(ctx);
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        hidden_channels::configure(false, hidden_channels::MODE_ALL);
        menus::unregister_plugin(PLUGIN_ID);
    }

    fn on_ui_action(&self, action: UiAction, _ctx: &PluginContext<'_>) {
        if action.key != KEY_OPEN {
            return;
        }
        if let Some(guild_id) = menus::clicked_target().and_then(|target| target.guild_id) {
            open_for_guild(guild_id);
        }
    }
}
