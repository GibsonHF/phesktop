use crate::plugins::api::menus::{self, MenuItemSpec, MenuKind};
use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec, UiAction};

use super::expression_manager::sticker_link;

const ACTION_COPY_LINK: u32 = 1;

static COPY_STICKER_LINKS_SPEC: PluginSpec = PluginSpec {
    id: "copyStickerLinks",
    name: "CopyStickerLinks",
    description: "Adds a button to copy the link of a sticker",
    authors: &["GibsonHF"],
    tags: &["Emotes", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::UI,
    settings: &[],
};

pub(super) struct CopyStickerLinks;

impl NativePlugin for CopyStickerLinks {
    fn spec(&self) -> &'static PluginSpec {
        &COPY_STICKER_LINKS_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        menus::register_contributor("copyStickerLinks", &[MenuKind::ExpressionPicker], |target| {
            if target.message_id.is_none() {
                return Vec::new();
            }
            vec![MenuItemSpec::action(
                "vc-copy-sticker-link",
                "Copy Sticker Link",
                Some("Link"),
                "copyStickerLinks",
                ACTION_COPY_LINK,
            )]
        });
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        menus::unregister_plugin("copyStickerLinks");
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_ui_action(&self, action: UiAction, _ctx: &PluginContext<'_>) {
        if action.key == ACTION_COPY_LINK {
            sticker_link(action.arg, false);
        }
    }
}
