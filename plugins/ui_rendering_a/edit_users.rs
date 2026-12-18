use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec, parse_hex_color};

// ---------------------------------------------------------------------------
// 9. EditUsers
// ---------------------------------------------------------------------------

pub const EDIT_USERS_SPEC: PluginSpec = PluginSpec {
    id: "editUsers",
    name: "EditUsers",
    description: "Customize how users appear in your Discord client.",
    authors: &["GibsonHF"],
    tags: &["Appearance", "Customisation"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::INCOMING_MESSAGE.0 | HookCaps::LOCAL_STORE.0 | HookCaps::DYNAMIC_THEME.0,
    ),
    settings: &[],
};

/// Local per-user visual override managed by `EditUsers`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

const MAX_EDIT_USERS_ENTRIES: usize = 1024;

#[derive(Default)]
struct EditUsersState {
    hydrated: bool,
    users: BTreeMap<String, UserOverride>,
}

static EDIT_USERS_STATE: LazyLock<RwLock<EditUsersState>> =
    LazyLock::new(|| RwLock::new(EditUsersState::default()));

/// Parses persisted `EditUsers` store JSON into a bounded user override map.
pub fn parse_user_overrides_store(val: &Value) -> BTreeMap<String, UserOverride> {
    let source = val
        .get("users")
        .and_then(Value::as_object)
        .or_else(|| val.as_object());
    let Some(map) = source else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (uid, raw) in map {
        if out.len() >= MAX_EDIT_USERS_ENTRIES {
            break;
        }
        if let Ok(ov) = serde_json::from_value::<UserOverride>(raw.clone()) {
            out.insert(uid.clone(), ov);
        }
    }
    out
}

/// Serializes a user override map to the canonical `EditUsers` store JSON format.
#[allow(dead_code)]
pub fn serialize_user_overrides_store(users: &BTreeMap<String, UserOverride>) -> Value {
    json!({ "users": users })
}

fn hydrate_edit_users_if_needed(ctx: &PluginContext<'_>) {
    let already = EDIT_USERS_STATE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .hydrated;
    if already {
        return;
    }
    let loaded = parse_user_overrides_store(&ctx.load_store());
    let mut st = EDIT_USERS_STATE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !st.hydrated {
        for (k, v) in loaded {
            if st.users.len() >= MAX_EDIT_USERS_ENTRIES && !st.users.contains_key(&k) {
                break;
            }
            st.users.entry(k).or_insert(v);
        }
        st.hydrated = true;
    }
}

/// Sets or updates a local per-user override and persists it to `ctx.save_store()`.
#[allow(dead_code)]
pub fn set_user_override(user_id: &str, ov: UserOverride, ctx: &PluginContext<'_>) {
    hydrate_edit_users_if_needed(ctx);
    let snapshot = {
        let mut st = EDIT_USERS_STATE
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !st.users.contains_key(user_id) && st.users.len() >= MAX_EDIT_USERS_ENTRIES {
            if let Some(oldest_key) = st.users.keys().next().cloned() {
                st.users.remove(&oldest_key);
            }
        }
        st.users.insert(user_id.to_owned(), ov);
        serialize_user_overrides_store(&st.users)
    };
    ctx.save_store(&snapshot);
}

/// Removes a local per-user override and persists the change to `ctx.save_store()`.
#[allow(dead_code)]
pub fn remove_user_override(user_id: &str, ctx: &PluginContext<'_>) {
    hydrate_edit_users_if_needed(ctx);
    let snapshot = {
        let mut st = EDIT_USERS_STATE
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st.users.remove(user_id);
        serialize_user_overrides_store(&st.users)
    };
    ctx.save_store(&snapshot);
}

/// Returns the currently active local override for `user_id`, if any.
#[allow(dead_code)]
pub fn get_user_override(user_id: &str) -> Option<UserOverride> {
    EDIT_USERS_STATE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .users
        .get(user_id)
        .cloned()
}

fn apply_single_user_override(
    user_obj: &mut Map<String, Value>,
    member_obj: Option<&mut Map<String, Value>>,
    ov: &UserOverride,
) -> bool {
    let mut modified = false;

    if let Some(ref nick) = ov.nickname {
        if !nick.is_empty() {
            let needs_global = user_obj.get("global_name").and_then(Value::as_str) != Some(nick.as_str());
            if needs_global {
                user_obj.insert("global_name".to_owned(), Value::String(nick.clone()));
                modified = true;
            }
            if let Some(member) = member_obj {
                let needs_nick = member.get("nick").and_then(Value::as_str) != Some(nick.as_str());
                if needs_nick {
                    member.insert("nick".to_owned(), Value::String(nick.clone()));
                    modified = true;
                }
            }
        }
    }

    if let Some(ref avatar) = ov.avatar {
        if !avatar.is_empty() {
            let needs_avatar = user_obj.get("avatar").and_then(Value::as_str) != Some(avatar.as_str());
            if needs_avatar {
                user_obj.insert("avatar".to_owned(), Value::String(avatar.clone()));
                modified = true;
            }
        }
    }

    modified
}

/// Applies `overrides` to author, member, mentions, and replied-to author on an incoming message.
pub fn apply_user_overrides_to_message(
    msg: &mut Value,
    overrides: &BTreeMap<String, UserOverride>,
) -> bool {
    if overrides.is_empty() {
        return false;
    }
    let mut modified = false;

    let author_id = msg
        .get("author")
        .and_then(|a| a.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(uid) = author_id {
        if let Some(ov) = overrides.get(&uid) {
            if let Some(root) = msg.as_object_mut() {
                if let Some(author) = root.get_mut("author").and_then(Value::as_object_mut) {
                    if apply_single_user_override(author, None, ov) {
                        modified = true;
                    }
                }
                if let Some(ref nick) = ov.nickname {
                    if !nick.is_empty() {
                        if let Some(member) = root.get_mut("member").and_then(Value::as_object_mut) {
                            if member.get("nick").and_then(Value::as_str) != Some(nick.as_str()) {
                                member.insert("nick".to_owned(), Value::String(nick.clone()));
                                modified = true;
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(mentions) = msg.get_mut("mentions").and_then(Value::as_array_mut) {
        for mention in mentions {
            let Some(m_obj) = mention.as_object_mut() else {
                continue;
            };
            let Some(uid) = m_obj.get("id").and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            let Some(ov) = overrides.get(&uid) else {
                continue;
            };
            if apply_single_user_override(m_obj, None, ov) {
                modified = true;
            }
            if let Some(ref nick) = ov.nickname {
                if !nick.is_empty() {
                    if let Some(member) = m_obj.get_mut("member").and_then(Value::as_object_mut) {
                        if member.get("nick").and_then(Value::as_str) != Some(nick.as_str()) {
                            member.insert("nick".to_owned(), Value::String(nick.clone()));
                            modified = true;
                        }
                    }
                }
            }
        }
    }

    if let Some(ref_msg) = msg.get_mut("referenced_message") {
        if ref_msg.is_object() && apply_user_overrides_to_message(ref_msg, overrides) {
            modified = true;
        }
    }

    modified
}

pub struct EditUsersPlugin;

impl NativePlugin for EditUsersPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &EDIT_USERS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        hydrate_edit_users_if_needed(ctx);
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut st = EDIT_USERS_STATE
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            st.users.clear();
            st.hydrated = false;
        }
        ctx.clear_css();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        let mut css = String::from(
            "/* Phencord: EditUsers */\n\
             :root {\n\
               --phencord-edit-users: 1;\n\
             }\n\
             .vc-eu-tag {\n\
               display: inline-flex;\n\
               align-items: center;\n\
               margin-left: 4px;\n\
               padding: 0 4px;\n\
               border-radius: 3px;\n\
               font-size: 0.625rem;\n\
               font-weight: 600;\n\
               text-transform: uppercase;\n\
             }\n",
        );

        let st = EDIT_USERS_STATE
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (uid, ov) in &st.users {
            if !uid.bytes().all(|b| b.is_ascii_digit()) || uid.is_empty() {
                continue;
            }
            if let Some(ref raw_color) = ov.color {
                if let Some(c) = parse_hex_color(raw_color) {
                    css.push_str(&format!(
                        "[data-author-id=\"{uid}\"] [class*=\"username_\"] {{\n\
                           color: rgba({}, {}, {}, {:.3}) !important;\n\
                         }}\n",
                        c.r,
                        c.g,
                        c.b,
                        f32::from(c.a) / 255.0
                    ));
                }
            }
        }

        Some(css)
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let st = EDIT_USERS_STATE
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        apply_user_overrides_to_message(msg, &st.users)
    }
}
