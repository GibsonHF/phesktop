use crate::plugins::api::{HookCaps, PluginContext, PluginSpec, SettingDef, SettingKind};

// ===========================================================================
// 9. VcNarrator (`vcNarrator`) — Settings, Types & Template Formatting
// ===========================================================================

const VC_NARRATOR_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "voice",
        label: "Voice",
        description: "",
        kind: SettingKind::String {
            default: "",
            placeholder: "System default voice",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "volume",
        label: "Volume",
        description: "Narrator Volume",
        kind: SettingKind::Number {
            default: 1.0,
            min: 0.0,
            max: 1.0,
            step: 0.05,
            unit: "",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "rate",
        label: "Rate",
        description: "Narrator Speed",
        kind: SettingKind::Number {
            default: 1.0,
            min: 0.1,
            max: 2.0,
            step: 0.1,
            unit: "x",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "sayOwnName",
        label: "Say Own Name",
        description: "Say own name",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "latinOnly",
        label: "Latin Only",
        description: "Strip non latin characters from names before saying them",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "joinMessage",
        label: "Join Message",
        description: "Join Message",
        kind: SettingKind::String {
            default: "{{USER}} joined",
            placeholder: "{{USER}} joined",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "leaveMessage",
        label: "Leave Message",
        description: "Leave Message",
        kind: SettingKind::String {
            default: "{{USER}} left",
            placeholder: "{{USER}} left",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "moveMessage",
        label: "Move Message",
        description: "Move Message",
        kind: SettingKind::String {
            default: "{{USER}} moved to {{CHANNEL}}",
            placeholder: "{{USER}} moved to {{CHANNEL}}",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "muteMessage",
        label: "Mute Message",
        description: "Mute Message (only self for now)",
        kind: SettingKind::String {
            default: "{{USER}} muted",
            placeholder: "{{USER}} muted",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "unmuteMessage",
        label: "Unmute Message",
        description: "Unmute Message (only self for now)",
        kind: SettingKind::String {
            default: "{{USER}} unmuted",
            placeholder: "{{USER}} unmuted",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "deafenMessage",
        label: "Deafen Message",
        description: "Deafen Message (only self for now)",
        kind: SettingKind::String {
            default: "{{USER}} deafened",
            placeholder: "{{USER}} deafened",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "undeafenMessage",
        label: "Undeafen Message",
        description: "Undeafen Message (only self for now)",
        kind: SettingKind::String {
            default: "{{USER}} undeafened",
            placeholder: "{{USER}} undeafened",
        },
        requires_restart: false,
    },
];

pub(super) const VC_NARRATOR_SPEC: PluginSpec = PluginSpec {
    id: "vcNarrator",
    name: "VcNarrator",
    description: "Announces when users join, leave, or move voice channels via narrator",
    authors: &["GibsonHF"],
    tags: &["Voice", "Accessibility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::NOTIFICATIONS.0 | HookCaps::GATEWAY.0),
    settings: VC_NARRATOR_SETTINGS,
};

/// Voice state event kinds announced by `VcNarrator`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum NarratorEvent {
    Join,
    Leave,
    Move,
    Mute,
    Unmute,
    Deafen,
    Undeafen,
}

/// User and channel identity fields available to `VcNarrator` message templates.
#[derive(Clone, Copy, Debug)]
pub struct NarratorIdentity<'a> {
    pub username: &'a str,
    pub display_name: Option<&'a str>,
    pub nickname: Option<&'a str>,
    pub channel_name: &'a str,
    pub is_self: bool,
}

/// Complete snapshot of all 12 `VcNarrator` settings.
#[derive(Clone, Debug, PartialEq)]
pub struct VcNarratorConfig {
    pub voice: Option<String>,
    pub volume: f64,
    pub rate: f64,
    pub say_own_name: bool,
    pub latin_only: bool,
    pub join_message: String,
    pub leave_message: String,
    pub move_message: String,
    pub mute_message: String,
    pub unmute_message: String,
    pub deafen_message: String,
    pub undeafen_message: String,
}

impl VcNarratorConfig {
    pub fn from_ctx(ctx: &PluginContext<'_>) -> Self {
        let voice_raw = ctx.str("voice").trim();
        let voice = if voice_raw.is_empty() {
            None
        } else {
            Some(voice_raw.to_owned())
        };
        let vol = ctx.f64("volume");
        let rate = ctx.f64("rate");
        Self {
            voice,
            volume: if vol.is_finite() {
                vol.clamp(0.0, 1.0)
            } else {
                1.0
            },
            rate: if rate.is_finite() {
                rate.clamp(0.1, 2.0)
            } else {
                1.0
            },
            say_own_name: ctx.bool("sayOwnName"),
            latin_only: ctx.bool("latinOnly"),
            join_message: ctx.str("joinMessage").to_owned(),
            leave_message: ctx.str("leaveMessage").to_owned(),
            move_message: ctx.str("moveMessage").to_owned(),
            mute_message: ctx.str("muteMessage").to_owned(),
            unmute_message: ctx.str("unmuteMessage").to_owned(),
            deafen_message: ctx.str("deafenMessage").to_owned(),
            undeafen_message: ctx.str("undeafenMessage").to_owned(),
        }
    }

    #[allow(dead_code)]
    pub fn template_for(&self, event: NarratorEvent) -> &str {
        match event {
            NarratorEvent::Join => &self.join_message,
            NarratorEvent::Leave => &self.leave_message,
            NarratorEvent::Move => &self.move_message,
            NarratorEvent::Mute => &self.mute_message,
            NarratorEvent::Unmute => &self.unmute_message,
            NarratorEvent::Deafen => &self.deafen_message,
            NarratorEvent::Undeafen => &self.undeafen_message,
        }
    }
}

/// Synthesized speech utterance produced by `VcNarrator`.
#[derive(Clone, Debug, PartialEq)]
pub struct NarratorUtterance {
    pub text: String,
    pub voice: Option<String>,
    pub volume: f64,
    pub rate: f64,
}

/// Returns `true` for Latin script letters (Basic Latin, Latin-1 Supplement, Latin Extended A/B/Additional),
/// ASCII digits, common name punctuation, and ASCII whitespace.
#[allow(dead_code)]
fn is_latin_narrator_char(c: char) -> bool {
    if c.is_ascii_alphanumeric() || c.is_ascii_whitespace() {
        return true;
    }
    if matches!(c, '-' | '_' | '\'' | '.' | ',' | '!' | '?' | '(' | ')') {
        return true;
    }
    matches!(
        c as u32,
        0x00C0..=0x00D6
            | 0x00D8..=0x00F6
            | 0x00F8..=0x00FF
            | 0x0100..=0x017F
            | 0x0180..=0x024F
            | 0x1E00..=0x1EFF
    )
}

/// Strips non-Latin characters from a spoken display/channel name and normalizes whitespace.
#[allow(dead_code)]
pub fn strip_non_latin(input: &str) -> String {
    let filtered: String = input
        .chars()
        .filter(|&c| is_latin_narrator_char(c))
        .collect();
    normalize_whitespace(&filtered)
}

#[allow(dead_code)]
fn normalize_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Expands `VcNarrator` template placeholders (`{{USER}}`, `{{DISPLAY_NAME}}`, `{{NICKNAME}}`,
/// `{{CHANNEL}}`) in a single pass so substituted names cannot trigger recursive expansion.
#[allow(dead_code)]
fn expand_narrator_template(
    template: &str,
    user: &str,
    display_name: &str,
    nickname: &str,
    channel: &str,
) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;

    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        if let Some(close) = after_open.find("}}") {
            let key = &after_open[..close];
            match key {
                "USER" => out.push_str(user),
                "DISPLAY_NAME" => out.push_str(display_name),
                "NICKNAME" => out.push_str(nickname),
                "CHANNEL" => out.push_str(channel),
                _ => {
                    out.push_str("{{");
                    out.push_str(key);
                    out.push_str("}}");
                }
            }
            rest = &after_open[close + 2..];
        } else {
            out.push_str("{{");
            rest = after_open;
            break;
        }
    }
    out.push_str(rest);
    normalize_whitespace(&out)
}

/// Formats a `VcNarrator` announcement utterance honoring all 12 settings (`voice`, `volume`,
/// `rate`, `sayOwnName`, `latinOnly`, and all 7 event message templates).
///
/// Returns `None` when the selected template is blank, the resulting text is empty, or `volume <= 0.0`.
#[allow(dead_code)]
pub fn format_narrator_announcement(
    cfg: &VcNarratorConfig,
    event: NarratorEvent,
    identity: NarratorIdentity<'_>,
) -> Option<NarratorUtterance> {
    if cfg.volume <= 0.0 {
        return None;
    }
    let template = cfg.template_for(event);
    if template.trim().is_empty() {
        return None;
    }

    let clean = |raw: &str| -> String {
        if cfg.latin_only {
            strip_non_latin(raw)
        } else {
            normalize_whitespace(raw)
        }
    };

    let (user, display_name, nickname) = if identity.is_self && !cfg.say_own_name {
        (String::new(), String::new(), String::new())
    } else {
        // The first name that still has characters after cleaning, so `latinOnly` falls back to
        // the login instead of dropping a non-Latin display name or nickname entirely.
        let first = |names: &[Option<&str>]| {
            names
                .iter()
                .flatten()
                .map(|raw| clean(raw))
                .find(|name| !name.is_empty())
                .unwrap_or_default()
        };
        let base_user = clean(identity.username);
        let base_display = first(&[identity.display_name, Some(identity.username)]);
        let base_nick = first(&[
            identity.nickname,
            identity.display_name,
            Some(identity.username),
        ]);
        (base_user, base_display, base_nick)
    };
    let channel = clean(identity.channel_name);

    let text = expand_narrator_template(template, &user, &display_name, &nickname, &channel);
    if text.is_empty() {
        return None;
    }

    Some(NarratorUtterance {
        text,
        voice: cfg.voice.clone(),
        volume: cfg.volume,
        rate: cfg.rate,
    })
}
