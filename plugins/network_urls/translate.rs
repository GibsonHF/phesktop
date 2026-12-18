//! Translate plugin: translates received messages on demand (hover bar, context menu), shows
//! the result under the message, and can translate outgoing messages before they are sent.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use crate::plugins::api::actions::{self, ToastKind};
use crate::plugins::api::menus::{self, MenuItemSpec, MenuKind};
use crate::plugins::api::{
    mutate_json_content, HookCaps, NativePlugin, PluginContext, PluginSpec, SelectChoice,
    SettingDef, SettingKind, Ui, UiAction, UiColor, UiNode, UiTarget, CHAT_BAR_BUTTONS,
    trailing_snowflake,
};

use super::translate_service::{language_name, translate_async, translate_blocking, Service, Translation};

const MAX_TRACKED_MESSAGES: usize = 512;
const ACTION_TRANSLATE: u32 = 1;
const ACTION_DISMISS: u32 = 2;
const ACTION_OPEN_SETTINGS: u32 = 3;
const ACTION_TOGGLE_AUTO: u32 = 4;
const PLUGIN_ID: &str = "translate";

const BAR_TEXT: UiTarget = UiTarget::Id("bar-text-{}-{}");
const HOVER_BAR: UiTarget = UiTarget::ParentOf(&BAR_TEXT);
const MESSAGE_CONTENT: UiTarget = UiTarget::IdPrefix("message-content-");
const TARGETS: &[UiTarget] = &[HOVER_BAR, MESSAGE_CONTENT, CHAT_BAR_BUTTONS];

static TRANSLATE_SERVICE_CHOICES: &[SelectChoice] = &[
    SelectChoice {
        label: "Google Translate",
        value: "google",
    },
    SelectChoice {
        label: "DeepL Free \u{2014} API key required",
        value: "deepl",
    },
    SelectChoice {
        label: "DeepL Pro \u{2014} API key required",
        value: "deepl-pro",
    },
    SelectChoice {
        label: "Kagi Translate \u{2014} API key required",
        value: "kagi",
    },
];

static TRANSLATE_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "receivedInput",
        label: "Received Input",
        description: "Language incoming messages are translated from",
        kind: SettingKind::String {
            default: "auto",
            placeholder: "auto",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "receivedOutput",
        label: "Received Output",
        description: "Language incoming messages are translated to",
        kind: SettingKind::String {
            default: "en",
            placeholder: "en",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "sentInput",
        label: "Sent Input",
        description: "Language your messages are translated from",
        kind: SettingKind::String {
            default: "auto",
            placeholder: "auto",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "sentOutput",
        label: "Sent Output",
        description: "Language your messages are translated to",
        kind: SettingKind::String {
            default: "en",
            placeholder: "en",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "service",
        label: "Service",
        description: "Translation provider",
        kind: SettingKind::Select {
            default: "google",
            options: TRANSLATE_SERVICE_CHOICES,
        },
        requires_restart: false,
    },
    SettingDef {
        key: "deeplApiKey",
        label: "DeepL API Key",
        description: "Your DeepL API key (from deepl.com/your-account)",
        kind: SettingKind::String {
            default: "",
            placeholder: "DeepL API key",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "kagiSession",
        label: "Kagi Session",
        description: "Your Kagi session token (from kagi.com/settings?p=user_details)",
        kind: SettingKind::String {
            default: "",
            placeholder: "Kagi session token",
        },
        requires_restart: false,
    },
    SettingDef {
        key: "autoTranslate",
        label: "Auto Translate",
        description: "Automatically translate your messages before sending. You can also Shift+click or right-click the translate button to toggle this",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
    SettingDef {
        key: "showAutoTranslateTooltip",
        label: "Show Auto Translate Tooltip",
        description: "Show a tooltip on the chat bar button when a message is auto-translated",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "showChatBarButton",
        label: "Show Chat Bar Button",
        description: "Show the translate button in the chat bar",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "manageTranslateSettings",
        label: "Manage Translate Settings",
        description: "",
        kind: SettingKind::String {
            default: "",
            placeholder: "Translate settings",
        },
        requires_restart: false,
    },
];

static TRANSLATE_SPEC: PluginSpec = PluginSpec {
    id: PLUGIN_ID,
    name: "Translate",
    description: "Translate messages with Google Translate, DeepL or Kagi.",
    authors: &["GibsonHF"],
    tags: &["Chat", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::OUTGOING_MESSAGE.0 | HookCaps::INCOMING_MESSAGE.0 | HookCaps::UI.0,
    ),
    settings: TRANSLATE_SETTINGS,
};

#[derive(Default)]
struct State {
    contents: HashMap<u64, String>,
    order: VecDeque<u64>,
    results: HashMap<u64, Translation>,
    translating: Vec<u64>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);
static AUTO_FLIPPED: AtomicBool = AtomicBool::new(false);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct TranslatePlugin;

impl TranslatePlugin {
    pub(super) fn new() -> Self {
        Self
    }
}

pub(super) fn message_content(msg: &Value) -> Option<String> {
    let direct = msg.get("content").and_then(Value::as_str).filter(|c| !c.is_empty());
    let snapshot = msg
        .pointer("/message_snapshots/0/message/content")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty());
    let automod = msg
        .get("embeds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|e| e.get("type").and_then(Value::as_str) == Some("auto_moderation_message"))
        .and_then(|e| e.get("description").and_then(Value::as_str))
        .filter(|d| !d.is_empty());
    direct.or(snapshot).or(automod).map(str::to_owned)
}

fn service_of(ctx: &PluginContext<'_>) -> Service {
    Service {
        kind: ctx.str("service").to_owned(),
        deepl_key: ctx.str("deeplApiKey").trim().to_owned(),
        kagi_session: ctx.str("kagiSession").trim().to_owned(),
    }
}

fn auto_translate(ctx: &PluginContext<'_>) -> bool {
    ctx.bool("autoTranslate") != AUTO_FLIPPED.load(Ordering::Relaxed)
}

fn translate_message(msg_id: u64, ctx: &PluginContext<'_>) {
    let content = {
        let mut st = state();
        if st.translating.contains(&msg_id) {
            return;
        }
        let Some(content) = st.contents.get(&msg_id).cloned() else {
            return;
        };
        st.translating.push(msg_id);
        content
    };
    let queued = translate_async(
        service_of(ctx),
        content,
        ctx.str("receivedInput").to_owned(),
        ctx.str("receivedOutput").to_owned(),
        move |result| {
            {
                let mut st = state();
                st.translating.retain(|id| *id != msg_id);
                if let Ok(translation) = &result {
                    st.results.insert(msg_id, translation.clone());
                }
            }
            match result {
                Ok(_) => {
                    #[cfg(not(test))]
                    crate::ui_tap::request_refresh();
                }
                Err(message) => {
                    actions::toast(&message, ToastKind::Error);
                }
            }
        },
    );
    if !queued {
        state().translating.retain(|id| *id != msg_id);
    }
}

fn accessory(translation: &Translation, msg_id: u64) -> Ui {
    Ui::column(
        2.0,
        vec![
            Ui::row(
                6.0,
                vec![
                    Ui::icon("Language", 16.0).color(UiColor::Muted),
                    Ui::text(translation.text.clone()),
                ],
            ),
            Ui::row(
                4.0,
                vec![
                    Ui::text(format!("(translated from {} -", translation.source_language))
                        .color(UiColor::Muted)
                        .size(12.0),
                    Ui::button("Dismiss", UiAction::new(ACTION_DISMISS, msg_id)),
                    Ui::text(")").color(UiColor::Muted).size(12.0),
                ],
            ),
        ],
    )
}

fn settings_modal(ctx: &PluginContext<'_>) {
    let auto = auto_translate(ctx);
    let describe = |input: &str, output: &str| {
        format!("{} \u{2192} {}", language_name(input), language_name(output))
    };
    let body = Ui::column(
        8.0,
        vec![
            Ui::text(format!(
                "Received: {}",
                describe(ctx.str("receivedInput"), ctx.str("receivedOutput"))
            )),
            Ui::text(format!(
                "Sent: {}",
                describe(ctx.str("sentInput"), ctx.str("sentOutput"))
            )),
            Ui::text(format!("Service: {}", ctx.str("service"))),
            Ui::button(
                if auto {
                    "Auto-translate: on (click to turn off)"
                } else {
                    "Auto-translate: off (click to turn on)"
                },
                UiAction::new(ACTION_TOGGLE_AUTO, 0),
            ),
        ],
    );
    ctx.open_modal("Translate", body);
}

impl NativePlugin for TranslatePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &TRANSLATE_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        menus::register_contributor(PLUGIN_ID, &[MenuKind::Message], |target| {
            let known = target
                .message_id
                .is_some_and(|id| state().contents.contains_key(&id));
            if !known {
                return Vec::new();
            }
            vec![MenuItemSpec::action(
                "vc-trans",
                "Translate",
                Some("Language"),
                PLUGIN_ID,
                ACTION_TRANSLATE,
            )]
        });
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        menus::unregister_plugin(PLUGIN_ID);
        *state() = State::default();
        AUTO_FLIPPED.store(false, Ordering::Relaxed);
        ctx.clear_css();
    }

    fn on_incoming_message(&self, msg: &mut Value, _ctx: &PluginContext<'_>) -> bool {
        let id = msg
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<u64>().ok());
        let (Some(id), Some(content)) = (id, message_content(msg)) else {
            return false;
        };
        let mut st = state();
        if st.contents.insert(id, content).is_none() {
            st.order.push_back(id);
            while st.order.len() > MAX_TRACKED_MESSAGES {
                if let Some(old) = st.order.pop_front() {
                    st.contents.remove(&old);
                    st.results.remove(&old);
                }
            }
        }
        false
    }

    fn on_outgoing_message(&self, msg: &mut Value, ctx: &PluginContext<'_>) -> bool {
        if !auto_translate(ctx) {
            return false;
        }
        let service = service_of(ctx);
        let (from, to) = (ctx.str("sentInput"), ctx.str("sentOutput"));
        mutate_json_content(msg, |text| {
            if text.trim().is_empty() {
                return None;
            }
            translate_blocking(&service, text, from, to).ok().map(|t| t.text)
        })
    }

    fn ui_targets(&self) -> &'static [UiTarget] {
        TARGETS
    }

    fn on_ui(&self, node: &mut UiNode<'_>, ctx: &PluginContext<'_>) {
        match node.target() {
            HOVER_BAR => {
                let Some(msg_id) = node.ancestor_number("msg") else {
                    return;
                };
                if state().contents.contains_key(&msg_id) {
                    let button =
                        Ui::icon_button("Language", "Translate", UiAction::new(ACTION_TRANSLATE, msg_id));
                    node.insert(node.len().saturating_sub(1), &button);
                }
            }
            MESSAGE_CONTENT => {
                let Some(msg_id) = node.id_name().and_then(trailing_snowflake) else {
                    return;
                };
                let translation = state().results.get(&msg_id).cloned();
                if let Some(translation) = translation {
                    node.push(&accessory(&translation, msg_id));
                }
            }
            CHAT_BAR_BUTTONS if ctx.bool("showChatBarButton") => {
                node.push(&Ui::icon_button(
                    "Language",
                    "Translate",
                    UiAction::new(ACTION_OPEN_SETTINGS, 0),
                ));
            }
            _ => {}
        }
    }

    fn on_ui_action(&self, action: UiAction, ctx: &PluginContext<'_>) {
        match action.key {
            ACTION_TRANSLATE => translate_message(action.arg, ctx),
            ACTION_DISMISS => {
                state().results.remove(&action.arg);
                ctx.refresh_ui();
            }
            ACTION_OPEN_SETTINGS => settings_modal(ctx),
            ACTION_TOGGLE_AUTO => {
                AUTO_FLIPPED.fetch_xor(true, Ordering::Relaxed);
                settings_modal(ctx);
            }
            _ => {}
        }
    }
}
