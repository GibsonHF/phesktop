//! `RevealAllSpoilers` and `ServerListIndicators` native plugins.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};

use serde_json::Value;

use super::helpers::{
    BoundedStringMap, MAX_CACHE_ENTRIES, MAX_ID_LEN, is_escaped, non_empty_str,
    setting_select_value,
};
use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind, Ui,
    UiNode, UiTarget, mutate_json_content, transform_outside_code,
};

// ===========================================================================
// 8. RevealAllSpoilers (`revealAllSpoilers`)
// ===========================================================================

fn strip_spoilers_in_plain_chunk(chunk: &str) -> String {
    let bytes = chunk.as_bytes();
    let mut out = String::with_capacity(chunk.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if i + 1 < bytes.len()
            && bytes[i] == b'|'
            && bytes[i + 1] == b'|'
            && !is_escaped(bytes, i)
        {
            let mut j = i + 2;
            let mut closing = None;
            while j + 1 < bytes.len() {
                if bytes[j] == b'|' && bytes[j + 1] == b'|' && !is_escaped(bytes, j) {
                    if j > i + 2 {
                        closing = Some(j);
                    }
                    break;
                }
                j += 1;
            }
            if let Some(end) = closing {
                out.push_str(&chunk[i + 2..end]);
                i = end + 2;
                continue;
            }
            out.push_str("||");
            i += 2;
            continue;
        }
        if let Some(ch) = chunk[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Removes Markdown `||...||` spoiler delimiters outside inline and fenced code blocks.
pub fn reveal_spoilers_in_text(text: &str) -> String {
    if !text.contains("||") {
        return text.to_owned();
    }
    transform_outside_code(text, strip_spoilers_in_plain_chunk)
}

/// Strips leading `SPOILER_` prefix(es) from a Discord attachment filename.
pub fn strip_spoiler_filename_prefix(filename: &str) -> Option<String> {
    let mut current = filename;
    let mut stripped = false;
    while let Some(rest) = current.strip_prefix("SPOILER_") {
        if rest.is_empty() {
            break;
        }
        current = rest;
        stripped = true;
    }
    if stripped {
        Some(current.to_owned())
    } else {
        None
    }
}

/// Reveals all spoilers in a single message payload when explicitly triggered by the user
/// (e.g., Ctrl-click on a spoiler).
pub fn reveal_message_spoilers(msg: &mut Value) -> bool {
    let mut modified = mutate_json_content(msg, |content| {
        let revealed = reveal_spoilers_in_text(content);
        if revealed != content {
            Some(revealed)
        } else {
            None
        }
    });

    if let Some(attachments) = msg.get_mut("attachments").and_then(Value::as_array_mut) {
        for att in attachments.iter_mut() {
            let Some(obj) = att.as_object_mut() else {
                continue;
            };
            if let Some(name) = obj.get("filename").and_then(Value::as_str) {
                if let Some(clean_name) = strip_spoiler_filename_prefix(name) {
                    obj.insert("filename".to_owned(), Value::String(clean_name));
                    modified = true;
                }
            }
            if obj.get("spoiler").and_then(Value::as_bool) == Some(true) {
                obj.insert("spoiler".to_owned(), Value::Bool(false));
                modified = true;
            }
        }
    }

    modified
}

static REVEALED_SPOILER_IDS: LazyLock<RwLock<BoundedStringMap>> =
    LazyLock::new(|| RwLock::new(BoundedStringMap::default()));

/// Marks an individual message ID as explicitly spoiler-revealed via UI trigger.
#[allow(dead_code)]
pub fn mark_message_spoilers_revealed(message_id: &str) {
    if message_id.is_empty() || message_id.len() > MAX_ID_LEN {
        return;
    }
    let mut state = REVEALED_SPOILER_IDS
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    state.insert(message_id.to_owned(), String::new(), MAX_CACHE_ENTRIES);
}

pub struct RevealAllSpoilersPlugin;

pub const REVEAL_ALL_SPOILERS_SPEC: PluginSpec = PluginSpec {
    id: "revealAllSpoilers",
    name: "RevealAllSpoilers",
    description: "Reveal all spoilers in a message by Ctrl-clicking a spoiler, or in the chat with Ctrl+Shift-click",
    authors: &["GibsonHF"],
    tags: &["Accessibility", "Chat", "Shortcuts", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0),
    settings: &[],
};

impl NativePlugin for RevealAllSpoilersPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &REVEAL_ALL_SPOILERS_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        REVEALED_SPOILER_IDS
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ":root { --phencord-reveal-all-spoilers: 1; }\n\
             .vc-reveal-all-spoilers-revealed [class*=\"spoilerContent\"][class*=\"hidden\"] { opacity: 1 !important; filter: none !important; }\n\
             .vc-reveal-all-spoilers-revealed [class*=\"obscuredTextContent\"] { opacity: 1 !important; }\n"
                .to_owned(),
        )
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        // Never destructively wipe spoilers on untriggered incoming messages.
        let Some(msg_id) = non_empty_str(msg, "id") else {
            return false;
        };
        let explicitly_revealed = REVEALED_SPOILER_IDS
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(msg_id)
            .is_some();
        if !explicitly_revealed {
            return false;
        }
        reveal_message_spoilers(msg)
    }
}

// ===========================================================================
// 9. ServerListIndicators (`serverListIndicators`)
// ===========================================================================

const SERVER_LIST_INDICATORS_MODE_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Only online friend count",
        value: "2",
    },
    SelectChoice {
        label: "Only server count",
        value: "1",
    },
    SelectChoice {
        label: "Both server and online friend counts",
        value: "3",
    },
];

const SERVER_LIST_INDICATORS_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "mode",
    label: "Mode",
    description: "Mode",
    kind: SettingKind::Select {
        default: "2",
        options: SERVER_LIST_INDICATORS_MODE_OPTIONS,
    },
    requires_restart: false,
}];

/// Formats indicator labels enabled by bitmask `mode` (`1` = servers, `2` = online friends, `3` = both).
pub fn format_server_list_indicators(
    mode: u8,
    online_friends: usize,
    server_count: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    if (mode & 2) != 0 {
        out.push(format!("{online_friends} Online"));
    }
    if (mode & 1) != 0 {
        out.push(format!("{server_count} Servers"));
    }
    out
}

pub struct ServerListIndicatorsPlugin;

const RAIL: UiTarget = UiTarget::Id("rail");
const INDICATOR_TARGETS: &[UiTarget] = &[RAIL];

#[derive(Default)]
struct IndicatorState {
    friends: HashSet<u64>,
    statuses: HashMap<u64, bool>,
    guilds: HashSet<u64>,
}

impl IndicatorState {
    fn online_friends(&self) -> usize {
        self.friends
            .iter()
            .filter(|id| self.statuses.get(id).copied().unwrap_or(false))
            .count()
    }

    fn apply(&mut self, event: &str, data: &Value) {
        match event {
            "READY" => {
                *self = Self::default();
                for guild in array_of(data, "guilds") {
                    if let Some(id) = id_of(guild, "id") {
                        self.guilds.insert(id);
                    }
                }
                for relationship in array_of(data, "relationships") {
                    self.apply_relationship(relationship);
                }
                self.apply_presences(data);
            }
            "READY_SUPPLEMENTAL" => self.apply_presences(data),
            "GUILD_CREATE" => {
                if let Some(id) = id_of(data, "id") {
                    self.guilds.insert(id);
                }
            }
            "GUILD_DELETE" => {
                if data.get("unavailable").and_then(Value::as_bool) != Some(true) {
                    if let Some(id) = id_of(data, "id") {
                        self.guilds.remove(&id);
                    }
                }
            }
            "RELATIONSHIP_ADD" => self.apply_relationship(data),
            "RELATIONSHIP_REMOVE" => {
                if let Some(id) = id_of(data, "id") {
                    self.friends.remove(&id);
                }
            }
            "PRESENCE_UPDATE" => {
                let user = data.get("user").and_then(|user| id_of(user, "id"));
                let status = data.get("status").and_then(Value::as_str);
                if let (Some(user), Some(status)) = (user, status) {
                    self.statuses.insert(user, is_online(status));
                }
            }
            _ => {}
        }
    }

    fn apply_relationship(&mut self, relationship: &Value) {
        let id = id_of(relationship, "id").or_else(|| id_of(relationship, "user_id"));
        let Some(id) = id else {
            return;
        };
        if relationship.get("type").and_then(Value::as_u64) == Some(1) {
            self.friends.insert(id);
        } else {
            self.friends.remove(&id);
        }
    }

    fn apply_presences(&mut self, data: &Value) {
        let friends = data
            .get("merged_presences")
            .map(|merged| array_of(merged, "friends"))
            .unwrap_or_default();
        for presence in friends.iter().copied() {
            if let Some(user) = presence_user(presence) {
                self.friends.insert(user);
            }
        }
        for presence in array_of(data, "presences").into_iter().chain(friends) {
            let status = presence.get("status").and_then(Value::as_str);
            if let (Some(user), Some(status)) = (presence_user(presence), status) {
                self.statuses.insert(user, is_online(status));
            }
        }
    }
}

fn array_of<'a>(data: &'a Value, key: &str) -> Vec<&'a Value> {
    data.get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

fn id_of(value: &Value, key: &str) -> Option<u64> {
    value.get(key)?.as_str()?.parse().ok()
}

fn presence_user(presence: &Value) -> Option<u64> {
    id_of(presence, "user_id").or_else(|| presence.get("user").and_then(|user| id_of(user, "id")))
}

fn is_online(status: &str) -> bool {
    status != "offline" && status != "invisible"
}

static INDICATORS: LazyLock<Mutex<IndicatorState>> =
    LazyLock::new(|| Mutex::new(IndicatorState::default()));

fn indicator_mode(ctx: &PluginContext<'_>) -> u8 {
    match setting_select_value(ctx, "mode").as_str() {
        "1" => 1,
        "3" => 3,
        _ => 2,
    }
}

pub const SERVER_LIST_INDICATORS_SPEC: PluginSpec = PluginSpec {
    id: "serverListIndicators",
    name: "ServerListIndicators",
    description: "Add online friend count or server count in the server list",
    authors: &["GibsonHF"],
    tags: &["Servers", "Appearance"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &["_api/serverList"],
    capabilities: HookCaps::GATEWAY.union(HookCaps::UI),
    settings: SERVER_LIST_INDICATORS_SETTINGS,
};

impl NativePlugin for ServerListIndicatorsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &SERVER_LIST_INDICATORS_SPEC
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        *INDICATORS.lock().unwrap_or_else(PoisonError::into_inner) = IndicatorState::default();
    }

    fn on_gateway_event(&self, event: &str, data: &Value, ctx: &PluginContext<'_>) {
        let mut state = INDICATORS.lock().unwrap_or_else(PoisonError::into_inner);
        let before = (state.online_friends(), state.guilds.len());
        state.apply(event, data);
        let changed = before != (state.online_friends(), state.guilds.len());
        drop(state);
        if changed {
            ctx.refresh_ui();
        }
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        INDICATOR_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        if node.target() != RAIL {
            return;
        }
        let (online, servers) = {
            let state = INDICATORS.lock().unwrap_or_else(PoisonError::into_inner);
            (state.online_friends(), state.guilds.len())
        };
        let labels = format_server_list_indicators(indicator_mode(ctx), online, servers);
        let lines = labels
            .into_iter()
            .map(|label| Ui::text(label.to_uppercase()).size(12.0).weight(600.0))
            .collect();
        node.insert(0, &Ui::column(0.0, lines));
    }
}

#[cfg(test)]
mod indicator_tests {
    use serde_json::json;

    use super::IndicatorState;

    #[test]
    fn merged_friend_presences_count_when_relationships_are_missing() {
        let mut state = IndicatorState::default();
        state.apply("READY", &json!({"guilds": [{"id": "1"}], "relationships": []}));
        state.apply(
            "READY_SUPPLEMENTAL",
            &json!({"merged_presences": {
                "friends": [
                    {"user_id": "10", "status": "online"},
                    {"user_id": "11", "status": "offline"}
                ],
                "guilds": [[{"user": {"id": "99"}, "status": "online"}]]
            }}),
        );
        assert_eq!(state.online_friends(), 1);
    }

    #[test]
    fn counts_online_friends_and_servers_from_gateway_events() {
        let mut state = IndicatorState::default();
        state.apply(
            "READY",
            &json!({
                "guilds": [{"id": "1"}, {"id": "2"}],
                "relationships": [
                    {"id": "10", "type": 1},
                    {"id": "11", "type": 1},
                    {"id": "12", "type": 2}
                ],
                "merged_presences": {"friends": [
                    {"user_id": "10", "status": "online"},
                    {"user_id": "11", "status": "offline"}
                ]}
            }),
        );
        assert_eq!((state.online_friends(), state.guilds.len()), (1, 2));

        state.apply(
            "PRESENCE_UPDATE",
            &json!({"user": {"id": "11"}, "status": "idle"}),
        );
        state.apply("PRESENCE_UPDATE", &json!({"user": {"id": "12"}, "status": "online"}));
        assert_eq!(state.online_friends(), 2);

        state.apply("RELATIONSHIP_REMOVE", &json!({"id": "10"}));
        state.apply("GUILD_DELETE", &json!({"id": "1"}));
        state.apply("GUILD_DELETE", &json!({"id": "2", "unavailable": true}));
        assert_eq!((state.online_friends(), state.guilds.len()), (1, 1));
    }
}
