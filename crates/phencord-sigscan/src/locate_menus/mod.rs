//! Line-number-free cross-platform (`aarch64` & `x86_64`) signature locators for:
//! - Context-menu Pipeline 1 (`app_api::menu::MenuItem`, 0x210 B) choke point & target builders
//! - Context-menu Pipeline 2 (`leyline::hosted::menu::Menu`) renderer choke point & builders
//! - Search query serializer (`crates/search-query/src/query.rs`)
//! - Floating overlay/modal motion fade (`mana-gpui/src/components/floating/motion.rs`)

mod helpers;
mod sigs;
#[cfg(test)]
mod tests;

pub use sigs::MenuSigs;

use std::collections::HashSet;

use crate::image::{BinaryImage, CodeRef};
use crate::locate_actions::find_location_slots_by_file;

use helpers::{
    batch_direct_callers, classify_role_menus, detect_hosted_item_stride,
    detect_msg_target_msg_off, intersect2, intersect3, locate_convert_app_menu,
    locate_floating_motion, locate_search_query_serializers, only, Funcs,
};

/// Line-number-free string and `core::panic::Location` anchor VAs collected before the shared
/// `.text` reference scan.
#[derive(Default)]
pub(crate) struct MenuAnchors {
    workspace_menu_rs: HashSet<u64>,
    msg_ctx_menu_str: HashSet<u64>,
    chat_ctx_menu_rs: HashSet<u64>,
    copy_image_item: HashSet<u64>,
    guild_menu_rs: HashSet<u64>,
    mark_guild_read: HashSet<u64>,
    edit_security_actions: HashSet<u64>,
    channel_menu_rs: HashSet<u64>,
    spoiler_clear_agree: HashSet<u64>,
    copy_id_role: HashSet<u64>,
    copy_role_id_label: HashSet<u64>,
    roles_page_rs: HashSet<u64>,
    desktop_menus_rs: HashSet<u64>,
    search_msg_menu_rs: HashSet<u64>,
    copy_id_author: HashSet<u64>,
    search_results_rs: HashSet<u64>,
    hosted_menu_rs: HashSet<u64>,
    hosted_menu_parts: HashSet<u64>,
    mana_menu_surface: HashSet<u64>,
    expr_picker_title: HashSet<u64>,
    copy_id_emoji: HashSet<u64>,
    user_menu_rs: HashSet<u64>,
    user_overflow_menu: HashSet<u64>,
    media_viewer_view_rs: HashSet<u64>,
    media_viewer_more: HashSet<u64>,
    media_viewer_more_popout: HashSet<u64>,
    image_context_id: HashSet<u64>,
    image_actions_label: HashSet<u64>,
    search_query_rs: HashSet<u64>,
    replied_to_user_id: HashSet<u64>,
    floating_motion_rs: HashSet<u64>,
    motion_appear: HashSet<u64>,
    motion_scale: HashSet<u64>,
}

impl MenuAnchors {
    /// Collects all line-number-free string and file-path `Location` anchors from `.rodata`/data.
    pub(crate) fn collect(img: &BinaryImage<'_>) -> Self {
        let text = |needle: &str| -> HashSet<u64> {
            img.find_bytes_in_rodata(needle.as_bytes())
                .into_iter()
                .collect()
        };
        let file = |path: &str| find_location_slots_by_file(img, path);
        Self {
            workspace_menu_rs: file("discord-desktop-workspace/src/menu.rs"),
            msg_ctx_menu_str: text("MessageContextMenu"),
            chat_ctx_menu_rs: file("discord-desktop-chat/src/chat/context_menu.rs"),
            copy_image_item: text("COPY_IMAGE_MENU_ITEM"),
            guild_menu_rs: file("discord-desktop-channel-list-view/src/guild_menu.rs"),
            mark_guild_read: text("mark-guild-read"),
            edit_security_actions: text("Edit Security Actions"),
            channel_menu_rs: file("discord-desktop-channel-list/src/channel_menu.rs"),
            spoiler_clear_agree: text("SPOILER_CHANNEL_CLEAR_AGREE"),
            copy_id_role: text("COPY_ID_ROLE"),
            copy_role_id_label: text("Copy Role ID"),
            roles_page_rs: file(
                "discord-desktop-guild-settings/src/nav/settings/guild/roles_page.rs",
            ),
            desktop_menus_rs: file("discord-desktop/src/nav/menus.rs"),
            search_msg_menu_rs: file("discord-desktop-search/src/nav/menus/message_search.rs"),
            copy_id_author: text("COPY_ID_AUTHOR"),
            search_results_rs: file("discord-desktop-search/src/nav/search/results.rs"),
            hosted_menu_rs: file("leyline/src/hosted/menu.rs"),
            hosted_menu_parts: text("leyline::hosted::menu::Parts"),
            mana_menu_surface: text("ManaMenuSurface"),
            expr_picker_title: text("Expression Picker Actions"),
            copy_id_emoji: text("COPY_ID_EMOJI"),
            user_menu_rs: file("discord-desktop-profile/src/nav/user_menu.rs"),
            user_overflow_menu: text("user_profile_overflow_menu"),
            media_viewer_view_rs: file("discord-desktop-media-viewer/src/viewer/view.rs"),
            media_viewer_more: text("media-viewer-more"),
            media_viewer_more_popout: text("media-viewer-more-popout"),
            image_context_id: text("image-context"),
            image_actions_label: text("IMAGE_ACTIONS_MENU_LABEL"),
            search_query_rs: file("crates/search-query/src/query.rs"),
            replied_to_user_id: text("replied_to_user_id"),
            floating_motion_rs: file("mana-gpui/src/components/floating/motion.rs"),
            motion_appear: text("appear"),
            motion_scale: text("scale"),
        }
    }

    /// Registers every menu/search/motion anchor VA in the batched `.text` reference scan set.
    pub(crate) fn extend_targets(&self, targets: &mut HashSet<u64>) {
        for set in [
            &self.workspace_menu_rs,
            &self.msg_ctx_menu_str,
            &self.chat_ctx_menu_rs,
            &self.copy_image_item,
            &self.guild_menu_rs,
            &self.mark_guild_read,
            &self.edit_security_actions,
            &self.channel_menu_rs,
            &self.spoiler_clear_agree,
            &self.copy_id_role,
            &self.copy_role_id_label,
            &self.roles_page_rs,
            &self.desktop_menus_rs,
            &self.search_msg_menu_rs,
            &self.copy_id_author,
            &self.search_results_rs,
            &self.hosted_menu_rs,
            &self.hosted_menu_parts,
            &self.mana_menu_surface,
            &self.expr_picker_title,
            &self.copy_id_emoji,
            &self.user_menu_rs,
            &self.user_overflow_menu,
            &self.media_viewer_view_rs,
            &self.media_viewer_more,
            &self.media_viewer_more_popout,
            &self.image_context_id,
            &self.image_actions_label,
            &self.search_query_rs,
            &self.replied_to_user_id,
            &self.floating_motion_rs,
            &self.motion_appear,
            &self.motion_scale,
        ] {
            targets.extend(set);
        }
    }

    /// Resolves all context-menu, search-query, and floating-motion RVAs from batched code refs.
    pub(crate) fn locate(
        &self,
        img: &BinaryImage<'_>,
        refs: &[CodeRef],
        alloc_rva: Option<u64>,
        dealloc_rva: Option<u64>,
    ) -> Result<MenuSigs, String> {
        let funcs = |anchors: &HashSet<u64>| -> Funcs {
            refs.iter()
                .filter(|r| anchors.contains(&r.target_va))
                .filter_map(|r| img.find_function(r.insn_va))
                .map(|f| (f.start, f.end))
                .collect()
        };

        let (convert_app_menu_rva, menu_item_stride) =
            match locate_convert_app_menu(img, &funcs(&self.workspace_menu_rs)) {
                Some((va, stride)) => (Some(img.va_to_rva(va)), Some(stride)),
                None => (None, None),
            };

        let msg_menu_items_fn = only(intersect3(
            &funcs(&self.msg_ctx_menu_str),
            &funcs(&self.chat_ctx_menu_rs),
            &funcs(&self.copy_image_item),
        ));
        let msg_menu_items_rva = msg_menu_items_fn.map(|(va, _)| img.va_to_rva(va));
        let msg_target_msg_off = msg_menu_items_fn.and_then(|f| detect_msg_target_msg_off(img, f));

        let guild_menu_items_rva = only(intersect3(
            &funcs(&self.guild_menu_rs),
            &funcs(&self.mark_guild_read),
            &funcs(&self.edit_security_actions),
        ))
        .map(|(va, _)| img.va_to_rva(va));

        let channel_menu_items_rva = only(intersect2(
            &funcs(&self.channel_menu_rs),
            &funcs(&self.spoiler_clear_agree),
        ))
        .map(|(va, _)| img.va_to_rva(va));

        let search_result_menu_fn = only(intersect2(
            &funcs(&self.search_msg_menu_rs),
            &funcs(&self.copy_id_author),
        ));
        let search_result_menu_rva = search_result_menu_fn.map(|(va, _)| img.va_to_rva(va));

        // Tiny `"Copy Role ID"` + `"COPY_ID_ROLE"` builders (< 0x1c0 B; grew from < 0x100 B in
        // `2.0.101081` to 0x124..0x140 B in `2.0.101686`) and search result menu callers are
        // resolved in a single `.text` caller scan pass.
        let role_candidates: Funcs = intersect2(
            &funcs(&self.copy_id_role),
            &funcs(&self.copy_role_id_label),
        )
        .into_iter()
        .filter(|&(s, e)| {
            let sz = e.saturating_sub(s);
            sz > 0 && sz < 0x1c0
        })
        .collect();
        let mut caller_targets: Vec<u64> = role_candidates.iter().map(|&(s, _)| s).collect();
        if let Some((va, _)) = search_result_menu_fn {
            caller_targets.push(va);
        }
        let callers_map = batch_direct_callers(img, &caller_targets);

        let (role_menu_items_rva, role_settings_menu_items_rva) = classify_role_menus(
            img,
            &role_candidates,
            &callers_map,
            &funcs(&self.roles_page_rs),
            &funcs(&self.desktop_menus_rs),
        );

        let search_results_funcs = funcs(&self.search_results_rs);
        let search_result_open_rva = search_result_menu_fn
            .and_then(|(va, _)| callers_map.get(&va))
            .and_then(|callers| only(intersect2(callers, &search_results_funcs)))
            .map(|(va, _)| img.va_to_rva(va));

        let hosted_menu_render_fn = only(intersect3(
            &funcs(&self.hosted_menu_rs),
            &funcs(&self.hosted_menu_parts),
            &funcs(&self.mana_menu_surface),
        ));
        let hosted_menu_render_rva = hosted_menu_render_fn.map(|(va, _)| img.va_to_rva(va));

        let expr_picker_menu_fn = only(intersect2(
            &funcs(&self.expr_picker_title),
            &funcs(&self.copy_id_emoji),
        ));
        let expr_picker_menu_rva = expr_picker_menu_fn.map(|(va, _)| img.va_to_rva(va));
        let hosted_item_stride =
            detect_hosted_item_stride(img, hosted_menu_render_fn, expr_picker_menu_fn);

        let user_menu_rva = only(intersect2(
            &funcs(&self.user_menu_rs),
            &funcs(&self.user_overflow_menu),
        ))
        .map(|(va, _)| img.va_to_rva(va));

        let mv_view_funcs = funcs(&self.media_viewer_view_rs);
        let media_viewer_image_menu_rva = only(intersect3(
            &mv_view_funcs,
            &funcs(&self.image_context_id),
            &funcs(&self.image_actions_label),
        ))
        .map(|(va, _)| img.va_to_rva(va));

        let popout_funcs = funcs(&self.media_viewer_more_popout);
        let media_viewer_more_rva = only(
            intersect2(&mv_view_funcs, &funcs(&self.media_viewer_more))
                .into_iter()
                .filter(|f| !popout_funcs.contains(f)),
        )
        .map(|(va, _)| img.va_to_rva(va));

        let (search_query_serialize_rva, search_query_params_rva, search_query_core_rva) =
            locate_search_query_serializers(
                img,
                &funcs(&self.search_query_rs),
                &funcs(&self.replied_to_user_id),
            );

        let (motion_enter_rva, motion_exit_rva) = locate_floating_motion(
            img,
            &funcs(&self.floating_motion_rs),
            &funcs(&self.motion_appear),
            &funcs(&self.motion_scale),
        );

        let sigs = MenuSigs {
            convert_app_menu_rva,
            menu_item_stride,
            msg_target_msg_off,
            hosted_item_stride,
            msg_menu_items_rva,
            guild_menu_items_rva,
            channel_menu_items_rva,
            role_menu_items_rva,
            role_settings_menu_items_rva,
            search_result_menu_rva,
            search_result_open_rva,
            alloc_rva,
            dealloc_rva,
            hosted_menu_render_rva,
            expr_picker_menu_rva,
            user_menu_rva,
            media_viewer_more_rva,
            media_viewer_image_menu_rva,
            search_query_serialize_rva,
            search_query_params_rva,
            search_query_core_rva,
            motion_enter_rva,
            motion_exit_rva,
        };
        if sigs.resolved_count() == 0 {
            return Err("no context-menu, search, or motion anchors resolved".to_owned());
        }
        Ok(sigs)
    }
}
