//! Core required plugins and lazy `_api/*` dependency modules ported natively from Vencord
//! (plus Phencord's built-in `AccessGate`).
//!
//! - Required plugins (`required: true, hidden: false, default_enabled: true`) appear in
//!   Settings -> Plugins -> **Required Plugins** and activate at boot.
//! - Non-required `_api/*` modules (`required: false, hidden: true, default_enabled: false`)
//!   stay hidden from the main Plugins grid and activate strictly lazily when a dependent
//!   plugin enables them, cleaning up all state in `on_disable()`.

mod api_chat_commands;
mod api_decorators;
mod api_layout_settings;
mod api_message_hooks;
mod api_notices_badges;
mod core_privacy_css;
mod core_settings;
mod core_support;
mod locks;
#[cfg(test)]
mod tests_apis;
#[cfg(test)]
mod tests_core;

use crate::plugins::api::NativePlugin;

use self::api_chat_commands::{
    ChatInputButtonApiPlugin, CommandsApiPlugin, DynamicImageModalApiPlugin,
};
use self::api_decorators::{
    MemberListDecoratorsApiPlugin, MessageAccessoriesApiPlugin, MessageDecorationsApiPlugin,
};
use self::api_layout_settings::{ServerListApiPlugin, UserSettingsApiPlugin};
use self::api_message_hooks::{
    MessageEventsApiPlugin, MessagePopoverApiPlugin, MessageUpdaterApiPlugin,
};
use self::api_notices_badges::{BadgeApiPlugin, ContextMenuApiPlugin, NoticesApiPlugin};
use self::core_privacy_css::{FixDiscordCssPlugin, NoTrackPlugin};
use self::core_settings::{AccessGatePlugin, SettingsPlugin};
use self::core_support::{ConcatenatedComponentExtractorPlugin, SupportHelperPlugin};

#[allow(unused_imports)]
pub use self::api_chat_commands::{
    ChatInputButton, CommandHandler, CommandOptionSpec, CommandSpec, DynamicImageModalSpec,
    ResolvedImageDimensions, chat_input_buttons, execute_slash_command, last_dynamic_image_modal,
    list_commands, open_dynamic_image_modal, register_chat_input_button, register_command,
    resolve_dynamic_image_dimensions, unregister_chat_input_button, unregister_command,
};
#[allow(unused_imports)]
pub use self::api_decorators::{
    MemberListDecorator, MessageAccessory, MessageDecoration, member_list_decorators,
    message_accessories, message_decorations, register_member_list_decorator,
    register_message_accessory, register_message_decoration, unregister_member_list_decorator,
    unregister_message_accessory, unregister_message_decoration,
};
#[allow(unused_imports)]
pub use self::api_layout_settings::{
    ServerListElement, ServerListRenderPosition, UserSettingEntry, add_server_list_element,
    get_user_setting, list_user_settings_in_group, remove_server_list_element,
    server_list_elements, set_user_setting,
};
#[allow(unused_imports)]
pub use self::api_message_hooks::{
    MessageClickListener, MessagePopoverButton, PreEditListener, PreSendListener,
    add_message_click_listener, add_message_pre_edit_listener, add_message_pre_send_listener,
    emit_message_click, message_popover_buttons, message_update_revision,
    register_message_popover_button, remove_message_pre_edit_listener,
    remove_message_pre_send_listener, request_message_update, take_pending_message_updates,
    unregister_message_popover_button,
};
#[allow(unused_imports)]
pub use self::api_notices_badges::{
    BadgePosition, ContextMenuItem, NoticeEntry, NoticeType, UserBadge, add_context_menu_patch,
    badges_for_user, context_menu_items, current_notice, dismiss_notice, pending_notice_count,
    push_notice, register_badge, remove_context_menu_patch, unregister_badge,
};
#[allow(unused_imports)]
pub use self::core_privacy_css::{
    NoTrackSnapshot, analytics_switch_on, is_fix_discord_css_active, no_track_snapshot,
    set_analytics_switch, should_block_telemetry_endpoint, should_block_track_event,
};
#[allow(unused_imports)]
pub use self::core_settings::{access_gate_status, is_access_gate_active};
#[allow(unused_imports)]
pub use self::core_support::{
    ExtractedComponent, SupportDiagnosticsSnapshot, format_support_debug_report,
    get_extracted_component, list_extracted_components, redact_local_paths,
    register_extracted_component, support_debug_report, support_diagnostics_snapshot,
};

pub fn plugins() -> Vec<Box<dyn NativePlugin>> {
    vec![
        // Required core & API plugins (9 total — visible in `Required Plugins`)
        Box::new(AccessGatePlugin),
        Box::new(BadgeApiPlugin),
        Box::new(ConcatenatedComponentExtractorPlugin),
        Box::new(ContextMenuApiPlugin),
        Box::new(FixDiscordCssPlugin),
        Box::new(NoticesApiPlugin),
        Box::new(NoTrackPlugin),
        Box::new(SettingsPlugin),
        Box::new(SupportHelperPlugin),
        // Non-required `_api/*` modules (11 total — hidden & strictly lazy)
        Box::new(ChatInputButtonApiPlugin),
        Box::new(CommandsApiPlugin),
        Box::new(DynamicImageModalApiPlugin),
        Box::new(MemberListDecoratorsApiPlugin),
        Box::new(MessageAccessoriesApiPlugin),
        Box::new(MessageDecorationsApiPlugin),
        Box::new(MessageEventsApiPlugin),
        Box::new(MessagePopoverApiPlugin),
        Box::new(MessageUpdaterApiPlugin),
        Box::new(ServerListApiPlugin),
        Box::new(UserSettingsApiPlugin),
    ]
}
