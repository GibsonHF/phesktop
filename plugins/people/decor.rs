use crate::plugins::api::{Ui, UiAction, UiColor};

use super::directory;

pub const KEY_JUMP_TO_VOICE: u32 = 0x5001;

const ONLINE: u32 = 0x23a55a;
const IDLE: u32 = 0xf0b232;
const DND: u32 = 0xf23f43;
const OFFLINE: u32 = 0x80848e;
const CROWN: u32 = 0xf0b232;
const TIMEOUT: u32 = 0xf23f43;

pub fn status_color(status: &str) -> UiColor {
    UiColor::Rgb(match status {
        "online" => ONLINE,
        "idle" => IDLE,
        "dnd" => DND,
        _ => OFFLINE,
    })
}

fn platform_icon(platform: &str) -> &'static str {
    match platform {
        "mobile" => "MobilePhone",
        "web" => "GlobeEarth",
        "embedded" => "GameController",
        "vr" => "VrHeadset",
        _ => "Screen",
    }
}

fn platform_label(platform: &str) -> String {
    match platform {
        "embedded" => "Embedded (Console or Game)".to_owned(),
        "vr" => "VR".to_owned(),
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    }
}

pub fn platform_indicators(user_id: u64, small: bool) -> Option<Ui> {
    if directory::user(user_id).is_some_and(|u| u.bot) {
        return None;
    }
    let size = if small { 14.0 } else { 18.0 };
    let icons: Vec<Ui> = directory::clients_of(user_id)
        .into_iter()
        .map(|client| Ui::IconTip {
            icon: platform_icon(&client.platform),
            fallback: "?",
            tooltip: platform_label(&client.platform),
            size,
            color: Some(status_color(&client.status)),
        })
        .collect();
    (!icons.is_empty()).then(|| Ui::row(2.0, icons))
}

pub fn voice_indicator(user_id: u64) -> Option<Ui> {
    let voice = directory::voice_of(user_id)?;
    if let Some(guild_id) = voice.guild_id {
        if directory::channel_name(voice.channel_id).is_none() {
            directory::ensure_channels(guild_id);
            return None;
        }
    }
    let icon = if voice.deafened {
        "HeadphonesSlash"
    } else if voice.muted {
        "MicrophoneSlash"
    } else {
        "VoiceNormal"
    };
    let channel =
        directory::channel_name(voice.channel_id).unwrap_or_else(|| "a voice channel".to_owned());
    let others = directory::voice_members(voice.channel_id)
        .into_iter()
        .map(|id| directory::display_name(voice.guild_id, id))
        .collect::<Vec<_>>();
    let tooltip = format!("In Voice Chat: {channel} ({})", others.join(", "));
    Some(Ui::IconButton {
        icon,
        fallback: "?",
        tooltip,
        size: 18.0,
        action: UiAction::new(KEY_JUMP_TO_VOICE, voice.channel_id),
        color: None,
    })
}

pub fn owner_crown() -> Ui {
    Ui::IconTip {
        icon: "Crown",
        fallback: "?",
        tooltip: "Server Owner".to_owned(),
        size: 16.0,
        color: Some(UiColor::Rgb(CROWN)),
    }
}

pub fn timeout_text(username: &str, compact: &str, inline: bool) -> Ui {
    if inline {
        return Ui::text(format!("{compact} timeout remaining"))
            .color(UiColor::Rgb(TIMEOUT))
            .size(12.0);
    }
    Ui::IconTip {
        icon: "UserClock",
        fallback: "?",
        tooltip: format!("{username}'s timeout ends in {compact}"),
        size: 16.0,
        color: Some(UiColor::Rgb(TIMEOUT)),
    }
}
