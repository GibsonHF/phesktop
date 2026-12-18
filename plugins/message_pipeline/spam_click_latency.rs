//! iLoveSpam and MessageClickActions plugins.

use serde_json::{json, Value};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

use super::helpers::{clear_u64_flag_field, USER_FLAG_SPAMMER};

// ===========================================================================
// 1. iLoveSpam
// ===========================================================================

static ILOVE_SPAM_SPEC: PluginSpec = PluginSpec {
    id: "iLoveSpam",
    name: "iLoveSpam",
    description: "Do not hide messages from 'likely spammers'",
    authors: &["GibsonHF"],
    tags: &["Utility", "Chat"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::INCOMING_MESSAGE.0 | HookCaps::DYNAMIC_THEME.0),
    settings: &[],
};

pub(super) struct ILoveSpamPlugin;

fn strip_spam_flags_recursive(msg: &mut Value) -> bool {
    let Some(obj) = msg.as_object_mut() else {
        return false;
    };
    let mut modified = false;

    for bool_key in ["spam", "is_spam"] {
        if obj.get(bool_key).and_then(Value::as_bool) == Some(true) {
            obj.insert(bool_key.to_owned(), Value::Bool(false));
            modified = true;
        }
    }
    // Discord refreshes its app-wide user map from the author and from every `mentions[]` entry
    // (MESSAGE_CREATE 0xaed1e60..0xaed1e87 -> 0xad40950), and the collapse check 0xadf3400 reads that map.
    for (key, value) in obj.iter_mut() {
        let users: Vec<&mut Value> = match key.as_str() {
            "author" => vec![value],
            "mentions" => value.as_array_mut().map(|a| a.iter_mut().collect()).unwrap_or_default(),
            _ => continue,
        };
        for user in users.into_iter().filter_map(Value::as_object_mut) {
            if clear_u64_flag_field(user, "public_flags", USER_FLAG_SPAMMER) {
                modified = true;
            }
            if clear_u64_flag_field(user, "flags", USER_FLAG_SPAMMER) {
                modified = true;
            }
        }
    }
    if let Some(referenced) = obj.get_mut("referenced_message") {
        if strip_spam_flags_recursive(referenced) {
            modified = true;
        }
    }
    modified
}

impl NativePlugin for ILoveSpamPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &ILOVE_SPAM_SPEC
    }

    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        Some(
            "[class*=\"spamMessage\"], [data-spam=\"true\"] { display: flex !important; opacity: 1 !important; }\n\
             [class*=\"spamCollapsed\"] { display: none !important; }"
                .to_owned(),
        )
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        strip_spam_flags_recursive(msg)
    }
}

// ===========================================================================
// 2. MessageClickActions
// ===========================================================================

static MESSAGE_CLICK_ACTIONS_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "enableDeleteOnClick",
        label: "Enable Delete On Click",
        description: "Enable delete on click while holding backspace",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "enableDoubleClickToEdit",
        label: "Enable Double Click To Edit",
        description: "Enable double click to edit",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "enableDoubleClickToReply",
        label: "Enable Double Click To Reply",
        description: "Enable double click to reply",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "requireModifier",
        label: "Require Modifier",
        description: "Only do double click actions when shift/ctrl is held",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
];

static MESSAGE_CLICK_ACTIONS_SPEC: PluginSpec = PluginSpec {
    id: "messageClickActions",
    name: "MessageClickActions",
    description: "Hold Backspace and click to delete, double click to edit/reply",
    authors: &["GibsonHF"],
    tags: &["Chat", "Shortcuts"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::DYNAMIC_THEME.0 | HookCaps::LOCAL_STORE.0),
    settings: MESSAGE_CLICK_ACTIONS_SETTINGS,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum MessageClickAction {
    None,
    Delete,
    Edit,
    Reply,
}

#[derive(Clone, Copy, Debug, Default)]
#[allow(dead_code)]
pub struct ClickEventContext {
    pub click_count: u8,
    pub backspace_held: bool,
    pub shift_held: bool,
    pub ctrl_held: bool,
    pub is_own_message: bool,
    pub can_delete: bool,
    pub can_edit: bool,
    pub can_reply: bool,
    pub is_system_message: bool,
}

/// Evaluates Vencord `MessageClickActions` rules against a message click gesture.
#[allow(dead_code)]
pub fn resolve_message_click_action(
    ev: ClickEventContext,
    ctx: &PluginContext<'_>,
) -> MessageClickAction {
    if ev.is_system_message {
        return MessageClickAction::None;
    }
    if ev.click_count == 1
        && ev.backspace_held
        && ctx.bool("enableDeleteOnClick")
        && ev.can_delete
    {
        return MessageClickAction::Delete;
    }
    if ev.click_count >= 2 {
        if ctx.bool("requireModifier") && !ev.shift_held && !ev.ctrl_held {
            return MessageClickAction::None;
        }
        if ev.is_own_message && ev.can_edit && ctx.bool("enableDoubleClickToEdit") {
            return MessageClickAction::Edit;
        }
        if ev.can_reply && ctx.bool("enableDoubleClickToReply") {
            return MessageClickAction::Reply;
        }
    }
    MessageClickAction::None
}

pub(super) struct MessageClickActionsPlugin;

impl MessageClickActionsPlugin {
    fn persist_bindings(ctx: &PluginContext<'_>) {
        let state = json!({
            "enableDeleteOnClick": ctx.bool("enableDeleteOnClick"),
            "enableDoubleClickToEdit": ctx.bool("enableDoubleClickToEdit"),
            "enableDoubleClickToReply": ctx.bool("enableDoubleClickToReply"),
            "requireModifier": ctx.bool("requireModifier"),
        });
        ctx.save_store(&state);
    }
}

impl NativePlugin for MessageClickActionsPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &MESSAGE_CLICK_ACTIONS_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        Self::persist_bindings(ctx);
        self.sync_theme(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        Self::persist_bindings(ctx);
        self.sync_theme(ctx);
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let del = ctx.bool("enableDeleteOnClick");
        let edit = ctx.bool("enableDoubleClickToEdit");
        let reply = ctx.bool("enableDoubleClickToReply");
        let modifier = ctx.bool("requireModifier");
        if !del && !edit && !reply {
            return None;
        }
        Some(format!(
            ":root {{\n\
               --phencord-mca-delete: {};\n\
               --phencord-mca-edit: {};\n\
               --phencord-mca-reply: {};\n\
               --phencord-mca-require-modifier: {};\n\
             }}\n\
             [class*=\"messageListItem\"]:hover {{ cursor: pointer; }}",
            u8::from(del),
            u8::from(edit),
            u8::from(reply),
            u8::from(modifier),
        ))
    }

    fn on_incoming_message(&self, _msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        // Click gesture evaluation happens via `resolve_message_click_action` and CSS without
        // injecting unread synthetic `_phencord_*` fields into every incoming message.
        false
    }
}
