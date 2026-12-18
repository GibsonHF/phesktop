use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, mutate_json_content,
};

use super::locks::{MAX_API_REGISTRY_ENTRIES, read_lock, write_lock};

// ---------------------------------------------------------------------------
// 10. ChatInputButtonAPI (`_api/chatButtons`) — Lazy Hidden API
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct ChatInputButton {
    pub id: String,
    pub plugin_id: String,
    pub tooltip: String,
    pub icon_name: String,
    pub order: i32,
}

#[derive(Default)]
struct ChatButtonsState {
    active: bool,
    buttons: BTreeMap<String, ChatInputButton>,
}

static CHAT_BUTTONS_STATE: LazyLock<RwLock<ChatButtonsState>> =
    LazyLock::new(|| RwLock::new(ChatButtonsState::default()));

const CHAT_BUTTONS_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/chatButtons",
    name: "ChatInputButtonAPI",
    description: "API to add buttons to the chat input",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: true,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

pub(super) struct ChatInputButtonApiPlugin;

impl NativePlugin for ChatInputButtonApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &CHAT_BUTTONS_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&CHAT_BUTTONS_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&CHAT_BUTTONS_STATE);
        st.active = false;
        st.buttons.clear();
    }
}

#[allow(dead_code)]
pub fn register_chat_input_button(btn: ChatInputButton) -> bool {
    let mut st = write_lock(&CHAT_BUTTONS_STATE);
    if !st.active || btn.id.trim().is_empty() {
        return false;
    }
    if !st.buttons.contains_key(&btn.id) && st.buttons.len() >= MAX_API_REGISTRY_ENTRIES {
        return false;
    }
    st.buttons.insert(btn.id.clone(), btn);
    true
}

#[allow(dead_code)]
pub fn unregister_chat_input_button(id: &str) -> bool {
    write_lock(&CHAT_BUTTONS_STATE).buttons.remove(id).is_some()
}

#[allow(dead_code)]
pub fn chat_input_buttons() -> Vec<ChatInputButton> {
    let st = read_lock(&CHAT_BUTTONS_STATE);
    if !st.active {
        return Vec::new();
    }
    let mut out: Vec<ChatInputButton> = st.buttons.values().cloned().collect();
    out.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
    out
}

// ---------------------------------------------------------------------------
// 11. CommandsAPI (`_api/commands`) — Lazy Hidden API
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct CommandOptionSpec {
    pub name: String,
    pub description: String,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct CommandSpec {
    pub name: String,
    pub plugin_id: String,
    pub description: String,
    pub options: Vec<CommandOptionSpec>,
}

#[allow(dead_code)]
pub type CommandHandler = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

struct RegisteredCommand {
    spec: CommandSpec,
    handler: CommandHandler,
}

#[derive(Default)]
struct CommandsState {
    active: bool,
    commands: BTreeMap<String, RegisteredCommand>,
}

static COMMANDS_STATE: LazyLock<RwLock<CommandsState>> =
    LazyLock::new(|| RwLock::new(CommandsState::default()));

const COMMANDS_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/commands",
    name: "CommandsAPI",
    description: "Api required by anything that uses commands",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: true,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::OUTGOING_MESSAGE,
    settings: &[],
};

pub(super) struct CommandsApiPlugin;

impl NativePlugin for CommandsApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &COMMANDS_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&COMMANDS_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&COMMANDS_STATE);
        st.active = false;
        st.commands.clear();
    }

    fn on_outgoing_message(&self, msg: &mut serde_json::Value, _ctx: &PluginContext<'_>) -> bool {
        mutate_json_content(msg, execute_slash_command)
    }
}

#[allow(dead_code)]
pub fn register_command(spec: CommandSpec, handler: CommandHandler) -> bool {
    let key = spec.name.trim().trim_start_matches('/').to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    let mut st = write_lock(&COMMANDS_STATE);
    if !st.active {
        return false;
    }
    if !st.commands.contains_key(&key) && st.commands.len() >= MAX_API_REGISTRY_ENTRIES {
        return false;
    }
    st.commands.insert(key, RegisteredCommand { spec, handler });
    true
}

#[allow(dead_code)]
pub fn unregister_command(name: &str) -> bool {
    let key = name.trim().trim_start_matches('/').to_ascii_lowercase();
    write_lock(&COMMANDS_STATE).commands.remove(&key).is_some()
}

#[allow(dead_code)]
pub fn list_commands() -> Vec<CommandSpec> {
    let st = read_lock(&COMMANDS_STATE);
    if !st.active {
        return Vec::new();
    }
    st.commands.values().map(|c| c.spec.clone()).collect()
}

#[allow(dead_code)]
pub fn execute_slash_command(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let rest = trimmed.strip_prefix('/')?;
    let (cmd_name, args) = match rest.split_once(char::is_whitespace) {
        Some((n, a)) => (n.to_ascii_lowercase(), a.trim()),
        None => (rest.to_ascii_lowercase(), ""),
    };
    let handler = {
        let st = read_lock(&COMMANDS_STATE);
        if !st.active {
            return None;
        }
        st.commands.get(&cmd_name).map(|c| Arc::clone(&c.handler))
    }?;
    handler(args)
}

// ---------------------------------------------------------------------------
// 12. DynamicImageModalAPI (`_api/dynamicImageModalApi`) — Lazy Hidden API
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct DynamicImageModalSpec {
    pub url: String,
    pub proxy_url: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub alt: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct ResolvedImageDimensions {
    pub width: u32,
    pub height: u32,
}

#[derive(Default)]
struct DynamicImageModalState {
    active: bool,
    last_modal: Option<DynamicImageModalSpec>,
}

static DYNAMIC_IMAGE_MODAL_STATE: LazyLock<RwLock<DynamicImageModalState>> =
    LazyLock::new(|| RwLock::new(DynamicImageModalState::default()));

const DYNAMIC_IMAGE_MODAL_API_SPEC: PluginSpec = PluginSpec {
    id: "_api/dynamicImageModalApi",
    name: "DynamicImageModalAPI",
    description: "Allows you to omit either width or height when opening an image modal",
    authors: &["GibsonHF"],
    tags: &[],
    required: false,
    hidden: true,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::NONE,
    settings: &[],
};

pub(super) struct DynamicImageModalApiPlugin;

impl NativePlugin for DynamicImageModalApiPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &DYNAMIC_IMAGE_MODAL_API_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        write_lock(&DYNAMIC_IMAGE_MODAL_STATE).active = true;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = write_lock(&DYNAMIC_IMAGE_MODAL_STATE);
        st.active = false;
        st.last_modal = None;
    }
}

#[allow(dead_code)]
pub fn open_dynamic_image_modal(modal: DynamicImageModalSpec) -> bool {
    let mut st = write_lock(&DYNAMIC_IMAGE_MODAL_STATE);
    if !st.active || modal.url.trim().is_empty() {
        return false;
    }
    st.last_modal = Some(modal);
    true
}

#[allow(dead_code)]
pub fn last_dynamic_image_modal() -> Option<DynamicImageModalSpec> {
    let st = read_lock(&DYNAMIC_IMAGE_MODAL_STATE);
    if !st.active {
        return None;
    }
    st.last_modal.clone()
}

/// Computes aspect-preserving dimensions when width or height is omitted.
#[allow(dead_code)]
pub fn resolve_dynamic_image_dimensions(
    modal: &DynamicImageModalSpec,
    intrinsic_width: u32,
    intrinsic_height: u32,
) -> Option<ResolvedImageDimensions> {
    let iw = intrinsic_width.max(1);
    let ih = intrinsic_height.max(1);
    match (modal.width, modal.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some(ResolvedImageDimensions {
            width: w,
            height: h,
        }),
        (Some(w), _) if w > 0 => {
            let h = ((u64::from(w) * u64::from(ih)) / u64::from(iw))
                .clamp(1, u64::from(u32::MAX)) as u32;
            Some(ResolvedImageDimensions {
                width: w,
                height: h,
            })
        }
        (_, Some(h)) if h > 0 => {
            let w = ((u64::from(h) * u64::from(iw)) / u64::from(ih))
                .clamp(1, u64::from(u32::MAX)) as u32;
            Some(ResolvedImageDimensions {
                width: w,
                height: h,
            })
        }
        _ => Some(ResolvedImageDimensions {
            width: iw,
            height: ih,
        }),
    }
}
