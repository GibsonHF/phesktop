use serde_json::{json, Value};

use crate::plugins::api::actions;
use crate::plugins::api::{
    mutate_json_content, HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
    Ui, UiAction, UiColor, UiNode, UiTarget, CHAT_BAR_BUTTONS,
};

use super::stegcloak;

const HIDE_COMMAND: &str = "/hide ";
const COVER_SEPARATOR: &str = " | ";
const NO_COVER: &str = "d d";
const SECRET_MARK: char = '\u{200b}';
const DECRYPTED_TITLE: &str = "Decrypted Message";
const DECRYPTED_COLOR: u64 = 0x45F5F5;
const ACTION_OPEN_HELP: u32 = 1;
const ACTION_INSERT_COMMAND: u32 = 2;
const ACTION_CLOSE_HELP: u32 = 3;
const INVISIBLE_CHAT_TARGETS: &[UiTarget] = &[CHAT_BAR_BUTTONS];

static INVISIBLE_CHAT_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "savedPasswords",
        label: "Saved Passwords",
        description: "Saved Passwords (Seperated with a , )",
        kind: SettingKind::String {
            default: "password, Password",
            placeholder: "password, Password",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "encryptPassword",
        label: "Encryption Password",
        description: "Password used for messages sent with /hide <secret> | <cover words>",
        kind: SettingKind::String {
            default: "password",
            placeholder: "password",
        },
        requires_restart: false,
    },
];

static INVISIBLE_CHAT_SPEC: PluginSpec = PluginSpec {
    id: "invisibleChat",
    name: "InvisibleChat",
    description: "Encrypt your Messages in a non-suspicious way!",
    authors: &["SammCheese"],
    tags: &["Chat"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::OUTGOING_MESSAGE.0 | HookCaps::INCOMING_MESSAGE.0 | HookCaps::UI.0,
    ),
    settings: INVISIBLE_CHAT_SETTINGS,
};

pub(super) struct InvisibleChatPlugin;

pub(super) fn has_hidden_marker(content: &str) -> bool {
    let chars: Vec<char> = content.chars().collect();
    let visible_at = |i: usize| chars.get(i).is_some_and(|&c| c != SECRET_MARK);
    (0..chars.len()).any(|i| match chars[i] {
        '\u{2060}'..='\u{2064}' => visible_at(i + 1),
        ' ' => chars.get(i + 1) == Some(&'\u{200c}') && visible_at(i + 2),
        '\u{200d}' => chars.get(i + 1) == Some(&' ') && visible_at(i + 2),
        _ => false,
    })
}

pub(super) fn encrypt(
    secret: &str,
    password: &str,
    cover: &str,
    salt: [u8; 8],
    embed_roll: usize,
) -> Option<String> {
    stegcloak::hide(
        &format!("{secret}{SECRET_MARK}"),
        password,
        cover,
        salt,
        embed_roll,
    )
}

fn encrypt_for_send(secret: &str, cover: &str, password: &str) -> Option<String> {
    let mut random = [0u8; 16];
    let _ = getrandom::getrandom(&mut random);
    let mut salt = [0u8; 8];
    salt.copy_from_slice(&random[..8]);
    let embed_roll = usize::from(u16::from_le_bytes([random[8], random[9]]));
    let has_cover = cover.split(' ').filter(|w| !w.is_empty()).count() > 1;
    if has_cover {
        encrypt(secret, password, cover, salt, embed_roll)
    } else {
        encrypt(secret, password, NO_COVER, salt, embed_roll).map(|e| e.replace('d', ""))
    }
}

pub(super) fn decrypt(content: &str, password: &str) -> Option<String> {
    let starts_plain = content
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let revealed = if starts_plain {
        stegcloak::reveal(content, password)?
    } else {
        stegcloak::reveal(&format!("d {content}d"), password)?
    };
    revealed.strip_suffix(SECRET_MARK).map(str::to_owned)
}

fn decrypt_with_saved(content: &str, saved: &str) -> Option<String> {
    saved
        .split(',')
        .map(str::trim)
        .find_map(|password| decrypt(content, password))
}

fn has_decrypted_embed(msg: &Value) -> bool {
    msg.get("embeds")
        .and_then(Value::as_array)
        .is_some_and(|embeds| {
            embeds.iter().any(|e| {
                e.get("title").and_then(Value::as_str) == Some(DECRYPTED_TITLE)
                    && e.get("color").and_then(Value::as_u64) == Some(DECRYPTED_COLOR)
            })
        })
}

fn help_body() -> Ui {
    Ui::column(
        8.0,
        vec![
            Ui::text("Type /hide <secret> | <cover words> in the message box and send it."),
            Ui::text("The secret is hidden inside the cover words with zero-width characters."),
            Ui::text("A cover of fewer than two words sends the hidden text on its own."),
            Ui::text("The encryption password is set in the plugin settings.")
                .color(UiColor::Muted),
            Ui::row(
                8.0,
                vec![
                    Ui::button("Insert /hide", UiAction::new(ACTION_INSERT_COMMAND, 0)),
                    Ui::button("Close", UiAction::new(ACTION_CLOSE_HELP, 0)),
                ],
            ),
        ],
    )
}

impl NativePlugin for InvisibleChatPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &INVISIBLE_CHAT_SPEC
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        INVISIBLE_CHAT_TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {
        node.push(&Ui::icon_button(
            "Lock",
            "Encrypt Message",
            UiAction::new(ACTION_OPEN_HELP, 0),
        ));
    }

    fn on_ui_action(&self, action: UiAction, ctx: &PluginContext<'_>) {
        match action.key {
            ACTION_OPEN_HELP => {
                ctx.open_modal("InvisibleChat", help_body());
            }
            ACTION_INSERT_COMMAND => {
                actions::composer_insert(HIDE_COMMAND, true);
                ctx.close_modal();
            }
            ACTION_CLOSE_HELP => ctx.close_modal(),
            _ => {}
        }
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        mutate_json_content(msg, |content| {
            let rest = content.strip_prefix(HIDE_COMMAND)?;
            let (secret, cover) = rest.split_once(COVER_SEPARATOR).unwrap_or((rest, ""));
            let secret = secret.trim();
            if secret.is_empty() {
                return None;
            }
            encrypt_for_send(secret, cover.trim(), ctx.str("encryptPassword"))
        })
    }

    fn on_incoming_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        let Some(content) = msg.get("content").and_then(Value::as_str) else {
            return false;
        };
        if !has_hidden_marker(content) || has_decrypted_embed(msg) {
            return false;
        }
        let Some(revealed) = decrypt_with_saved(content, ctx.str("savedPasswords")) else {
            return false;
        };
        let Some(obj) = msg.as_object_mut() else {
            return false;
        };
        let embeds = obj
            .entry("embeds".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        let Some(list) = embeds.as_array_mut() else {
            return false;
        };
        list.push(json!({
            "type": "rich",
            "title": DECRYPTED_TITLE,
            "description": revealed,
            "color": DECRYPTED_COLOR,
        }));
        true
    }
}
