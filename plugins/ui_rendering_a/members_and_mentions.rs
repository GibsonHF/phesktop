use serde_json::Value;

use std::sync::atomic::{AtomicU64, Ordering};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind, Ui, UiColor,
    UiNode, UiTarget,
};
use crate::plugins::people::anchors;

// ---------------------------------------------------------------------------
// 15. MemberCount
// ---------------------------------------------------------------------------

const MEMBER_COUNT_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "toolTip",
        label: "Tool Tip",
        description: "Show member count on the server tooltip",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "memberList",
        label: "Member List",
        description: "Show member count in the member list",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "voiceActivity",
        label: "Voice Activity",
        description: "Show voice activity with member count in the member list",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
];

pub const MEMBER_COUNT_SPEC: PluginSpec = PluginSpec {
    id: "memberCount",
    name: "MemberCount",
    description: "Shows the number of online members, total members, and users in voice channels on the server \u{2014} in the member list and tooltip.",
    authors: &["GibsonHF"],
    tags: &["Servers", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::GATEWAY.union(HookCaps::UI),
    settings: MEMBER_COUNT_SETTINGS,
};

fn format_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().enumerate() {
        let rem = digits.len() - idx;
        if idx > 0 && rem.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Formats online/total/voice guild counts for member list & tooltip widgets.
#[allow(dead_code)]
pub fn format_member_count_summary(
    online: u64,
    total: u64,
    in_voice: Option<u64>,
    show_voice: bool,
) -> String {
    let mut parts = vec![
        format!("{} Online", format_thousands(online)),
        format!("{} Members", format_thousands(total)),
    ];
    if show_voice {
        if let Some(v) = in_voice {
            parts.push(format!("{} In Voice", format_thousands(v)));
        }
    }
    parts.join(" • ")
}

#[derive(Clone, Debug, Default)]
pub struct GuildMemberCountEntry {
    pub name: String,
    pub total: u64,
    pub online: u64,
    pub in_voice: std::collections::BTreeSet<String>,
}

static LIVE_MEMBER_COUNTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::BTreeMap<String, GuildMemberCountEntry>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));

/// Returns live per-guild `(guild_name, formatted_summary)` rows observed from Gateway events.
pub fn live_member_counts_snapshot(show_voice: bool) -> Vec<(String, String)> {
    let map = LIVE_MEMBER_COUNTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.values()
        .map(|g| {
            let summary = format_member_count_summary(
                g.online,
                g.total,
                Some(g.in_voice.len() as u64),
                show_voice,
            );
            (g.name.clone(), summary)
        })
        .collect()
}

static OPEN_LIST_GUILD: AtomicU64 = AtomicU64::new(0);
const MEMBER_COUNT_TARGETS: &[UiTarget] = &[anchors::MEMBER_LIST_HEADING];
const ONLINE_GREEN: u32 = 0x23a55a;

fn count_chip(icon: &'static str, tooltip: String, count: u64, color: UiColor) -> Ui {
    Ui::row(
        3.0,
        vec![
            Ui::icon_tip(icon, tooltip).color(color),
            Ui::text(format_thousands(count)).color(color).size(12.0).weight(600.0),
        ],
    )
}

fn member_count_ui(entry: &GuildMemberCountEntry, show_voice: bool) -> Ui {
    let online = format_thousands(entry.online);
    let total = format_thousands(entry.total);
    let mut chips = vec![
        count_chip(
            "UserCheck",
            format!("{online} online in this channel"),
            entry.online,
            UiColor::Rgb(ONLINE_GREEN),
        ),
        count_chip(
            "Group",
            format!("{total} total server members"),
            entry.total,
            UiColor::Muted,
        ),
    ];
    let in_voice = entry.in_voice.len() as u64;
    if show_voice && in_voice > 0 {
        chips.push(count_chip(
            "VoiceNormal",
            format!("{} members in voice", format_thousands(in_voice)),
            in_voice,
            UiColor::Muted,
        ));
    }
    Ui::row(8.0, chips)
}

pub struct MemberCountPlugin;

impl NativePlugin for MemberCountPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MEMBER_COUNT_SPEC
    }

    fn on_gateway_event(&self, event: &str, data: &serde_json::Value, ctx: &PluginContext<'_>) {
        fn ingest_guild(
            map: &mut std::collections::BTreeMap<String, GuildMemberCountEntry>,
            g: &serde_json::Value,
        ) {
            let Some(id) = g.get("id").and_then(|v| v.as_str()) else {
                return;
            };
            let name = g
                .get("properties")
                .and_then(|p| p.get("name"))
                .or_else(|| g.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or(id)
                .to_owned();
            let total = g
                .get("member_count")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let mut online = g
                .get("approximate_presence_count")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            if online == 0 {
                if let Some(pres) = g.get("presences").and_then(|v| v.as_array()) {
                    online = pres
                        .iter()
                        .filter(|p| {
                            p.get("status")
                                .and_then(|v| v.as_str())
                                .is_some_and(|s| s != "offline")
                        })
                        .count() as u64;
                }
            }
            let mut in_voice = std::collections::BTreeSet::new();
            if let Some(vstates) = g.get("voice_states").and_then(|v| v.as_array()) {
                for vs in vstates {
                    if vs.get("channel_id").and_then(|v| v.as_str()).is_some() {
                        if let Some(uid) = vs.get("user_id").and_then(|v| v.as_str()) {
                            in_voice.insert(uid.to_owned());
                        }
                    }
                }
            }
            map.insert(
                id.to_owned(),
                GuildMemberCountEntry {
                    name,
                    total,
                    online,
                    in_voice,
                },
            );
        }

        fn apply_voice_state(
            map: &mut std::collections::BTreeMap<String, GuildMemberCountEntry>,
            guild_id: Option<&str>,
            vs: &serde_json::Value,
        ) {
            let gid = vs.get("guild_id").and_then(|v| v.as_str()).or(guild_id);
            if let (Some(gid), Some(uid)) = (gid, vs.get("user_id").and_then(|v| v.as_str())) {
                if let Some(entry) = map.get_mut(gid) {
                    if vs.get("channel_id").and_then(|v| v.as_str()).is_some() {
                        entry.in_voice.insert(uid.to_owned());
                    } else {
                        entry.in_voice.remove(uid);
                    }
                }
            }
        }

        let mut map = LIVE_MEMBER_COUNTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if event == "GUILD_MEMBER_LIST_UPDATE" {
            let guild = data
                .get("guild_id")
                .and_then(|v| v.as_str())
                .and_then(|id| id.parse().ok())
                .unwrap_or(0);
            OPEN_LIST_GUILD.store(guild, Ordering::Relaxed);
        }
        match event {
            "READY" => {
                if let Some(guilds) = data.get("guilds").and_then(|v| v.as_array()) {
                    for g in guilds {
                        ingest_guild(&mut map, g);
                    }
                }
            }
            "GUILD_CREATE" => ingest_guild(&mut map, data),
            "GUILD_DELETE" => {
                if let Some(id) = data.get("id").and_then(|v| v.as_str()) {
                    map.remove(id);
                }
            }
            // Voice states of the guilds in `READY` arrive only here.
            "READY_SUPPLEMENTAL" => {
                for g in data
                    .get("guilds")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    let gid = g.get("id").and_then(|v| v.as_str());
                    for vs in g
                        .get("voice_states")
                        .and_then(|v| v.as_array())
                        .into_iter()
                        .flatten()
                    {
                        apply_voice_state(&mut map, gid, vs);
                    }
                }
            }
            "VOICE_STATE_UPDATE" => apply_voice_state(&mut map, None, data),
            "VOICE_STATE_UPDATE_BATCH" => {
                for vs in data
                    .get("voice_states")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    apply_voice_state(&mut map, None, vs);
                }
            }
            // The member list of the open channel carries Discord's own online count; the
            // `everyone` list also carries the guild's member count.
            "GUILD_MEMBER_LIST_UPDATE" => {
                if let Some(entry) = data
                    .get("guild_id")
                    .and_then(|v| v.as_str())
                    .and_then(|id| map.get_mut(id))
                {
                    if let Some(online) = data.get("online_count").and_then(|v| v.as_u64()) {
                        entry.online = online;
                    }
                    let everyone = data.get("id").and_then(|v| v.as_str()) == Some("everyone");
                    if let Some(total) = data.get("member_count").and_then(|v| v.as_u64()) {
                        if everyone {
                            entry.total = total;
                        }
                    }
                }
            }
            _ => {}
        }
        drop(map);
        if matches!(event, "GUILD_MEMBER_LIST_UPDATE" | "VOICE_STATE_UPDATE" | "VOICE_STATE_UPDATE_BATCH") {
            ctx.refresh_ui();
        }
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        LIVE_MEMBER_COUNTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
        OPEN_LIST_GUILD.store(0, Ordering::Relaxed);
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        MEMBER_COUNT_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        if !ctx.bool("memberList") {
            return;
        }
        let guild = OPEN_LIST_GUILD.load(Ordering::Relaxed).to_string();
        let entry = LIVE_MEMBER_COUNTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&guild)
            .cloned();
        if let Some(entry) = entry.filter(|e| e.total > 0) {
            let _ = node.push(&member_count_ui(&entry, ctx.bool("voiceActivity")));
        }
    }
}

// ---------------------------------------------------------------------------
// 16. MentionAvatars
// ---------------------------------------------------------------------------

const MENTION_AVATARS_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "showAtSymbol",
    label: "Show @ Symbol",
    description: "Whether the the @ symbol should be displayed on user mentions",
    kind: SettingKind::Bool { default: true },
    requires_restart: false,
}];

pub const MENTION_AVATARS_SPEC: PluginSpec = PluginSpec {
    id: "mentionAvatars",
    name: "MentionAvatars",
    description: "Shows user avatars and role icons inside mentions",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: MENTION_AVATARS_SETTINGS,
};

/// Resolves inline avatar CDN URLs for every user present in `msg["mentions"]`.
#[allow(dead_code)]
pub fn extract_mention_avatar_urls(msg: &Value) -> Vec<(String, String)> {
    let Some(mentions) = msg.get("mentions").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(mentions.len());
    for u in mentions {
        let Some(id) = u.get("id").and_then(Value::as_str) else {
            continue;
        };
        let url = match u.get("avatar").and_then(Value::as_str).filter(|a| !a.is_empty()) {
            Some(hash) => {
                let ext = if hash.starts_with("a_") { "gif" } else { "webp" };
                format!("https://cdn.discordapp.com/avatars/{id}/{hash}.{ext}?size=32")
            }
            None => {
                let idx = id
                    .parse::<u64>()
                    .map(|n| (n >> 22) % 6)
                    .unwrap_or(0);
                format!("https://cdn.discordapp.com/embed/avatars/{idx}.png")
            }
        };
        out.push((id.to_owned(), url));
    }
    out
}

pub struct MentionAvatarsPlugin;

impl NativePlugin for MentionAvatarsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MENTION_AVATARS_SPEC
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let show_at = ctx.bool("showAtSymbol");
        let at_display = if show_at { "inline" } else { "none" };
        Some(format!(
            "/* Phencord: MentionAvatars */\n\
             :root {{\n\
               --phencord-mention-avatars: 1;\n\
               --phencord-mention-show-at: {};\n\
             }}\n\
             .vc-mentionAvatars-avatar,\n\
             .vc-mentionAvatars-role-icon {{\n\
               width: 1em;\n\
               height: 1em;\n\
               border-radius: 50%;\n\
               vertical-align: -0.15em;\n\
               margin-right: 0.25em;\n\
               object-fit: cover;\n\
             }}\n\
             .vc-mentionAvatars-at {{\n\
               display: {at_display} !important;\n\
             }}\n",
            u8::from(show_at),
        ))
    }
}
