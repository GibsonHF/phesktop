use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::{Value, json};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice, SettingDef, SettingKind,
    parse_id_list,
};

use super::helpers::read_setting_bool_tolerant;

// ---------------------------------------------------------------------------
// 14. NoF1
// ---------------------------------------------------------------------------

static NO_F1_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Returns `true` when the `NoF1` plugin is enabled and active.
pub fn is_no_f1_active() -> bool {
    NO_F1_ACTIVE.load(Ordering::Relaxed)
}

pub(super) struct NoF1;

static NO_F1_SPEC: PluginSpec = PluginSpec {
    id: "noF1",
    name: "NoF1",
    description: "Disables F1 help bind.",
    authors: &["GibsonHF"],
    tags: &["Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

impl NativePlugin for NoF1 {
    fn spec(&self) -> &'static PluginSpec {
        &NO_F1_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        NO_F1_ACTIVE.store(true, Ordering::Release);
        crate::native_input::sync_no_f1();
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        NO_F1_ACTIVE.store(false, Ordering::Release);
        crate::native_input::sync_no_f1();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            ":root { --vc-no-f1: 1; }\n\
             a[href*=\"support.discord.com\"][class*=\"anchor\"] { pointer-events: auto; }\n"
                .to_owned(),
        )
    }
}

// ---------------------------------------------------------------------------
// 16. NoMiddleClickPaste (hidden: true)
// ---------------------------------------------------------------------------

static NO_MIDDLE_CLICK_PASTE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Returns `true` when the hidden `NoMiddleClickPaste` plugin is enabled and active on Linux
/// (always `false` until a Linux middle-click paste backend exists).
#[allow(dead_code)]
pub fn is_no_middle_click_paste_active() -> bool {
    cfg!(target_os = "linux") && NO_MIDDLE_CLICK_PASTE_ACTIVE.load(Ordering::Relaxed)
}

pub(super) struct NoMiddleClickPaste;

static NO_MIDDLE_CLICK_PASTE_SPEC: PluginSpec = PluginSpec {
    id: "noMiddleClickPaste",
    name: "NoMiddleClickPaste",
    description: "Disable Linux middle-click paste - Linux only",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: true,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: &[],
};

impl NativePlugin for NoMiddleClickPaste {
    fn spec(&self) -> &'static PluginSpec {
        &NO_MIDDLE_CLICK_PASTE_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        NO_MIDDLE_CLICK_PASTE_ACTIVE.store(true, Ordering::Release);
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        NO_MIDDLE_CLICK_PASTE_ACTIVE.store(false, Ordering::Release);
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(":root { --vc-no-middle-click-paste: 1; }\n".to_owned())
    }
}

// ---------------------------------------------------------------------------
// 17. NoReplyMention
// ---------------------------------------------------------------------------

pub(super) struct NoReplyMention;

static SHOULD_PING_LISTED_OPTIONS: &[SelectChoice] = &[
    SelectChoice {
        label: "Do not ping the listed users / roles",
        value: "false",
    },
    SelectChoice {
        label: "Only ping the listed users / roles",
        value: "true",
    },
];

static NO_REPLY_MENTION_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "userList",
        label: "User List",
        description: "List of user ids to allow or exempt pings for (separated by commas or spaces)",
        kind: SettingKind::String {
            default: "1234567890123445,1234567890123445",
            placeholder: "1234567890123445,1234567890123445",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "roleList",
        label: "Role List",
        description: "List of role ids to allow or exempt pings for (separated by commas or spaces)",
        kind: SettingKind::String {
            default: "1234567890123445,1234567890123445",
            placeholder: "1234567890123445,1234567890123445",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "shouldPingListed",
        label: "Should Ping Listed",
        description: "Behaviour",
        kind: SettingKind::Select {
            default: "true",
            options: SHOULD_PING_LISTED_OPTIONS,
        },
        requires_restart: false,
    },
    // Vencord's "Inverse Shift Reply" sets the reply bar when a reply starts. The send body only
    // shows the bar's final state, where a shift-click and a switch turned OFF by hand look the
    // same, so honouring it here would ping people the bar promised not to ping.
];

static NO_REPLY_MENTION_SPEC: PluginSpec = PluginSpec {
    id: "noReplyMention",
    name: "NoReplyMention",
    description: "Disables reply pings by default",
    authors: &["GibsonHF"],
    tags: &["Chat", "Notifications"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::OUTGOING_MESSAGE.0 | HookCaps::INCOMING_MESSAGE.0),
    settings: NO_REPLY_MENTION_SETTINGS,
};

const MAX_REPLY_TARGETS: usize = 8192;

/// Authors and member roles seen in incoming messages. A reply body names only
/// `message_reference.message_id`, so the user and role lists are matched through this.
#[derive(Default)]
struct ReplyTargets {
    authors: HashMap<String, String>,
    author_order: VecDeque<String>,
    roles: HashMap<(String, String), Vec<String>>,
    role_order: VecDeque<(String, String)>,
}

impl ReplyTargets {
    fn remember_author(&mut self, message_id: &str, author_id: &str) {
        if self
            .authors
            .insert(message_id.to_owned(), author_id.to_owned())
            .is_none()
        {
            self.author_order.push_back(message_id.to_owned());
            if self.author_order.len() > MAX_REPLY_TARGETS {
                if let Some(old) = self.author_order.pop_front() {
                    self.authors.remove(&old);
                }
            }
        }
    }

    fn remember_roles(&mut self, guild_id: &str, user_id: &str, member: &Value) {
        let Some(roles) = member.get("roles").and_then(Value::as_array) else {
            return;
        };
        let roles = roles.iter().filter_map(json_id).collect();
        let key = (guild_id.to_owned(), user_id.to_owned());
        if self.roles.insert(key.clone(), roles).is_none() {
            self.role_order.push_back(key);
            if self.role_order.len() > MAX_REPLY_TARGETS {
                if let Some(old) = self.role_order.pop_front() {
                    self.roles.remove(&old);
                }
            }
        }
    }
}

static REPLY_TARGETS: LazyLock<Mutex<ReplyTargets>> =
    LazyLock::new(|| Mutex::new(ReplyTargets::default()));

fn json_id(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Author id and role ids of the message a reply body points at, as far as they were seen.
fn replied_author_and_roles(msg: &Value) -> (Option<String>, Vec<String>) {
    let reference = msg.get("message_reference");
    let Some(message_id) = reference.and_then(|r| r.get("message_id")).and_then(json_id) else {
        return (None, Vec::new());
    };
    let guild_id = reference.and_then(|r| r.get("guild_id")).and_then(json_id);
    let targets = REPLY_TARGETS.lock().unwrap_or_else(PoisonError::into_inner);
    let author = targets.authors.get(&message_id).cloned();
    let roles = match (&guild_id, &author) {
        (Some(g), Some(a)) => targets
            .roles
            .get(&(g.clone(), a.clone()))
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    (author, roles)
}

impl NativePlugin for NoReplyMention {
    fn spec(&self) -> &'static PluginSpec {
        &NO_REPLY_MENTION_SPEC
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        *REPLY_TARGETS.lock().unwrap_or_else(PoisonError::into_inner) = ReplyTargets::default();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let author_id = msg.get("author").and_then(|a| a.get("id")).and_then(json_id);
        let guild_id = msg.get("guild_id").and_then(json_id);
        let mut targets = REPLY_TARGETS.lock().unwrap_or_else(PoisonError::into_inner);
        if let (Some(id), Some(author)) = (msg.get("id").and_then(json_id), &author_id) {
            targets.remember_author(&id, author);
        }
        let Some(guild) = guild_id else {
            return false;
        };
        if let (Some(member), Some(author)) = (msg.get("member"), &author_id) {
            targets.remember_roles(&guild, author, member);
        }
        for mention in msg.get("mentions").and_then(Value::as_array).into_iter().flatten() {
            let id = mention.get("id").and_then(json_id);
            if let (Some(member), Some(id)) = (mention.get("member"), id) {
                targets.remember_roles(&guild, &id, member);
            }
        }
        false
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        // Only applies to replies (`message_reference` present and non-null).
        let is_reply = msg
            .get("message_reference")
            .is_some_and(|v| v.is_object() && !v.as_object().is_none_or(|o| o.is_empty()));
        if !is_reply {
            return false;
        }

        // Discord sends no `allowed_mentions` when the reply bar says ON and
        // `{"parse":["users","roles","everyone"],"replied_user":false}` when it says OFF
        // (also after a shift-click on Reply). A body that already says something is the
        // user's visible choice and stays as it is.
        if msg.get("allowed_mentions").is_some() {
            return false;
        }
        let user_list = parse_id_list(ctx.str("userList"));
        let role_list = parse_id_list(ctx.str("roleList"));
        let should_ping_listed = read_setting_bool_tolerant(ctx, "shouldPingListed", true);
        let (author, roles) = replied_author_and_roles(msg);
        let user_listed = author.is_some_and(|uid| user_list.contains(&uid.as_str()));
        let role_listed = roles.iter().any(|rid| role_list.contains(&rid.as_str()));
        let is_listed = user_listed || role_listed;
        if is_listed == should_ping_listed {
            return false;
        }
        // Without the object the author is pinged and so is everyone mentioned in the text;
        // Discord's own OFF body keeps the text mentions.
        let Some(root) = msg.as_object_mut() else {
            return false;
        };
        root.insert(
            "allowed_mentions".to_owned(),
            json!({ "parse": ["users", "roles", "everyone"], "replied_user": false }),
        );
        true
    }
}
