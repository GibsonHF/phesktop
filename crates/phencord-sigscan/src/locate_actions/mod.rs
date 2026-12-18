//! Cross-platform (`aarch64` & `x86_64`) line-number-free signature locators for Discord Phoenix
//! actions and derived struct/vtable layouts:
//! - App update wrapper (`AppCell::borrow_mut`, `finish_update`, guard drop, `pending_updates`)
//! - Generic entity lookup (`EntityMap::read`) and one-view repaint (`App::notify`)
//! - Signed-in account & client pointers (`try_global::<Accounts>`, `first_account`, `shared_client`, `account_key`)
//! - Deep-link navigation (`handle_deep_link`)
//! - Composer / visible chat panes (`try_global::<PlatformState>`, `window_workspace`, `composer_mention`)
//! - Native toast, confirm dialog, Discord clipboard, and external URL opener
//! - Code-derived struct offsets & vtable slots (`EntityMap`, `App::windows`, `App::this`, `App::platform`,
//!   `PlatformState`, `ChatPanesHost`, `ChatPane`)
//! - Authenticated REST client helpers, `State` store lock/getters/map offsets, and native client ops/files

mod core;
mod layouts;
mod layouts_chat;
mod notice_clip;
mod ops;
mod ops_layout;
mod ops_vtable;
mod rest;
mod rest_route;
mod shapes;
mod shapes_abi;
mod sigs;
mod store;
#[cfg(test)]
mod test_fixture;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_decoys;
#[cfg(test)]
mod tests_ops_layout;
#[cfg(test)]
mod tests_store;
#[cfg(test)]
mod tests_store_decoys;
#[cfg(test)]
mod tests_store_x64;

pub use ops::OpsActionSigs;
pub use rest::RestActionSigs;
pub use sigs::ActionSigs;
pub use store::StoreActionSigs;

use std::collections::{BTreeSet, HashSet};

use crate::image::{BinaryImage, CodeRef};
use crate::locate_plugins::find_location_slots_by_suffix;

use self::layouts::{
    derive_app_platform_and_weak_self, derive_app_windows_layout, derive_entity_map_off,
    DerivedLayouts,
};
use self::layouts_chat::derive_chat_pane_text_slots;
use self::shapes::{batch_callers, only};

type Func = (u64, u64);
type Funcs = BTreeSet<Func>;

/// Line-number-free string and `core::panic::Location` anchor VAs collected before the shared
/// `.text` reference scan.
#[derive(Default)]
pub(crate) struct ActionAnchors {
    deep_links: HashSet<u64>,
    entity_map: HashSet<u64>,
    strict_scopes: HashSet<u64>,
    nothing_in_app: HashSet<u64>,
    window_workspaces: HashSet<u64>,
    overlay_cover: HashSet<u64>,
    copied_text: HashSet<u64>,
    ok_cancel: HashSet<u64>,
    pane_msg_actions: HashSet<u64>,
    external_url: HashSet<u64>,
    active_window_id: HashSet<u64>,
    orb_stage: HashSet<u64>,
    window_not_found: HashSet<u64>,
    rest: rest::RestAnchors,
    store: store::StoreAnchors,
    ops: ops::OpsAnchors,
}

/// Finds every `core::panic::Location` slot whose path (with `\` normalized to `/`) ends with
/// `path_slash`, independent of line and column numbers.
pub(crate) fn find_location_slots_by_file(
    img: &BinaryImage<'_>,
    path_slash: &str,
) -> HashSet<u64> {
    let filename = path_slash.rsplit('/').next().unwrap_or(path_slash);
    find_location_slots_by_suffix(img, filename.as_bytes())
        .into_iter()
        .filter(|&slot| {
            let (Some(ptr), Some(len)) = (img.read_ptr(slot), img.read_u64(slot + 8)) else {
                return false;
            };
            let Some(raw) = img.read_va(ptr, len as usize) else {
                return false;
            };
            let normalized: String = raw
                .iter()
                .map(|&b| if b == b'\\' { '/' } else { b as char })
                .collect();
            normalized.ends_with(path_slash)
        })
        .collect()
}

impl ActionAnchors {
    pub(crate) fn collect(img: &BinaryImage<'_>) -> Self {
        let text = |needle: &str| -> HashSet<u64> {
            img.find_bytes_in_rodata(needle.as_bytes()).into_iter().collect()
        };
        let file = |path: &str| find_location_slots_by_file(img, path);
        Self {
            deep_links: file("discord-desktop-workspace/src/deep_links.rs"),
            entity_map: file("app/entity_map.rs"),
            strict_scopes: text("DISCORD_DESKTOP_STRICT_SCOPES"),
            nothing_in_app: text("deep link: nothing in the app"),
            window_workspaces: file("window_workspaces.rs"),
            overlay_cover: file("nav/overlay_cover.rs"),
            copied_text: text("COPIED_TEXT"),
            ok_cancel: text("OKCANCEL"),
            pane_msg_actions: file("chat/pane_message_actions.rs"),
            external_url: file("mana-foundation/src/external_url.rs"),
            active_window_id: text("active_window_id"),
            orb_stage: file("orb_void/stage.rs"),
            window_not_found: text("window not found"),
            rest: rest::RestAnchors::collect(img),
            store: store::StoreAnchors::collect(img),
            ops: ops::OpsAnchors::collect(img),
        }
    }

    /// Registers every action anchor VA in the batched `.text` reference scan set.
    pub(crate) fn extend_targets(&self, targets: &mut HashSet<u64>) {
        for set in [
            &self.deep_links,
            &self.entity_map,
            &self.strict_scopes,
            &self.nothing_in_app,
            &self.window_workspaces,
            &self.overlay_cover,
            &self.copied_text,
            &self.ok_cancel,
            &self.pane_msg_actions,
            &self.external_url,
            &self.active_window_id,
            &self.orb_stage,
            &self.window_not_found,
        ] {
            targets.extend(set);
        }
        self.rest.extend_targets(targets);
        self.store.extend_targets(targets);
        self.ops.extend_targets(targets);
    }

    #[cfg(test)]
    pub(crate) fn locate(
        &self,
        img: &BinaryImage<'_>,
        refs: &[CodeRef],
        app_notify_rva: Option<u64>,
        translate_rva: Option<u64>,
        alloc_rva: Option<u64>,
        dealloc_rva: Option<u64>,
    ) -> Result<ActionSigs, String> {
        self.locate_all_actions(
            img,
            refs,
            app_notify_rva,
            translate_rva,
            alloc_rva,
            dealloc_rva,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn locate_all_actions(
        &self,
        img: &BinaryImage<'_>,
        refs: &[CodeRef],
        app_notify_rva: Option<u64>,
        translate_rva: Option<u64>,
        alloc_rva: Option<u64>,
        dealloc_rva: Option<u64>,
        parse_json_value_rva: Option<u64>,
        trigger_typing_rva: Option<u64>,
    ) -> Result<ActionSigs, String> {
        let funcs = |anchors: &HashSet<u64>| -> Funcs {
            refs.iter()
                .filter(|r| anchors.contains(&r.target_va))
                .filter_map(|r| img.find_function(r.insn_va))
                .map(|f| (f.start, f.end))
                .collect()
        };

        let upd = core::locate_app_update(img, &funcs(&self.deep_links));
        let (app_borrow_mut_rva, app_finish_update_rva, app_guard_drop_rva, pending_updates_off) = (
            upd.borrow_mut_rva,
            upd.finish_update_rva,
            upd.guard_drop_rva,
            upd.pending_updates_off,
        );
        let location_rva = refs
            .iter()
            .filter(|r| self.deep_links.contains(&r.target_va))
            .filter(|r| img.find_function(r.insn_va).is_some_and(|f| upd.handoffs.contains(&f.start)))
            .map(|r| r.target_va)
            .min()
            .map(|va| img.va_to_rva(va));

        let entity_map_read_va = core::locate_entity_map_read(img, &funcs(&self.entity_map));
        let nothing_funcs = funcs(&self.nothing_in_app);
        let overlay_funcs = funcs(&self.overlay_cover);

        // Merge all direct-caller lookups into a single `.text` scan pass.
        let mut caller_targets = Vec::new();
        if let Some((va, _)) = only(nothing_funcs.iter().copied()) {
            caller_targets.push(va);
        }
        for &(va, _) in &overlay_funcs {
            caller_targets.push(va);
        }
        if let Some(va) = entity_map_read_va {
            caller_targets.push(va);
        }
        let callers_map = batch_callers(img, &caller_targets);
        let empty = Funcs::new();
        let nothing_callers = only(nothing_funcs.iter().copied())
            .and_then(|(va, _)| callers_map.get(&va))
            .unwrap_or(&empty);
        let mut overlay_callers = Funcs::new();
        for &(va, _) in &overlay_funcs {
            if let Some(set) = callers_map.get(&va) {
                overlay_callers.extend(set.iter().copied());
            }
        }
        let entity_map_callers = entity_map_read_va
            .and_then(|va| callers_map.get(&va))
            .unwrap_or(&empty);

        let dl = core::locate_deep_link_and_shared(img, &nothing_funcs, nothing_callers);
        let plat_tid_pair = dl.try_global_plat.map(|(_, tid, goff)| (tid, goff));
        let (try_global_accounts_rva, first_account_rva) = core::locate_accounts(
            img,
            &funcs(&self.strict_scopes),
            dl.fallback_accounts_type_id,
            plat_tid_pair,
        );
        let composer = core::locate_composer(
            img,
            &funcs(&self.window_workspaces),
            &overlay_callers,
            dl.try_global_plat,
        );
        let save_to_downloads_hint = only(funcs(&self.ops.no_downloads_folder))
            .map(|(s, _)| img.va_to_rva(s));
        let (toast_rva, confirm_rva) = notice_clip::locate_notice(
            img,
            &funcs(&self.copied_text),
            &funcs(&self.ok_cancel),
            translate_rva,
            save_to_downloads_hint,
        );
        let alloc_va = alloc_rva.map(|r| img.base_va.wrapping_add(r));
        let (clipboard_new_string_rva, write_to_clipboard_rva, task_detach_rva) =
            notice_clip::locate_clipboard(img, &funcs(&self.pane_msg_actions), alloc_va);
        let open_url_rva = notice_clip::locate_open_url(img, &funcs(&self.external_url));

        let active_win_ref_vas: Vec<u64> = refs
            .iter()
            .filter(|r| self.active_window_id.contains(&r.target_va))
            .map(|r| r.insn_va)
            .collect();
        let (app_windows_ptr_off, app_windows_len_off, app_windows_slot_size) =
            derive_app_windows_layout(img, &funcs(&self.window_not_found), pending_updates_off);
        let (app_weak_self_off, app_platform_off, platform_active_window_slot) =
            derive_app_platform_and_weak_self(
                img,
                &funcs(&self.active_window_id),
                &active_win_ref_vas,
                &self.active_window_id,
                open_url_rva.map(|r| img.base_va.wrapping_add(r)),
                &funcs(&self.orb_stage),
            );
        let (chat_pane_get_text_slot, chat_pane_replace_slot) = derive_chat_pane_text_slots(
            img,
            entity_map_read_va,
            composer.chat_pane_channel_slot,
            composer.chat_pane_in_window_slot,
            composer.chat_pane_insert_slot,
        );
        let layouts = DerivedLayouts {
            entity_map_off: entity_map_read_va
                .and_then(|va| derive_entity_map_off(img, va, entity_map_callers)),
            app_windows_ptr_off,
            app_windows_len_off,
            app_windows_slot_size,
            app_weak_self_off,
            app_platform_off,
            platform_active_window_slot,
            platform_state_ptr_off: dl.plat_ptr_off,
            platform_state_len_off: dl.plat_len_off,
            platform_state_entry_stride: dl.plat_entry_stride,
            panes_host_list_slot: composer.panes_host_list_slot,
            chat_pane_channel_slot: composer.chat_pane_channel_slot,
            chat_pane_in_window_slot: composer.chat_pane_in_window_slot,
            chat_pane_insert_slot: composer.chat_pane_insert_slot,
            chat_pane_get_text_slot,
            chat_pane_replace_slot,
        };

        let store = self.store.locate(img, refs);
        let rest = self.rest.locate(
            img,
            refs,
            parse_json_value_rva,
            trigger_typing_rva,
            alloc_rva,
            dealloc_rva,
            store.read_lock_rva,
        );
        let ops = self.ops.locate(
            img,
            refs,
            confirm_rva,
            dl.account_key_rva,
            dl.shared_client_rva,
        );

        let sigs = ActionSigs {
            app_borrow_mut_rva,
            app_finish_update_rva,
            app_guard_drop_rva,
            pending_updates_off,
            location_rva,
            entity_map_read_rva: entity_map_read_va.map(|va| img.va_to_rva(va)),
            app_notify_rva,
            try_global_accounts_rva,
            first_account_rva,
            shared_client_rva: dl.shared_client_rva,
            account_key_rva: dl.account_key_rva,
            deep_link_rva: dl.deep_link_va.map(|va| img.va_to_rva(va)),
            platform_state_rva: composer.platform_state_rva,
            window_workspace_rva: composer.window_workspace_rva,
            window_workspace_takes_window_id: composer.window_workspace_takes_window_id,
            entry_window_off: composer.entry_window_off,
            composer_mention_rva: composer.composer_mention_rva,
            workspace_panes_off: composer.workspace_panes_off,
            toast_rva,
            confirm_rva,
            clipboard_new_string_rva,
            write_to_clipboard_rva,
            task_detach_rva,
            open_url_rva,
            alloc_rva,
            dealloc_rva,
            entity_map_off: layouts.entity_map_off,
            app_windows_ptr_off: layouts.app_windows_ptr_off,
            app_windows_len_off: layouts.app_windows_len_off,
            app_windows_slot_size: layouts.app_windows_slot_size,
            app_weak_self_off: layouts.app_weak_self_off,
            app_platform_off: layouts.app_platform_off,
            platform_active_window_slot: layouts.platform_active_window_slot,
            platform_state_ptr_off: layouts.platform_state_ptr_off,
            platform_state_len_off: layouts.platform_state_len_off,
            platform_state_entry_stride: layouts.platform_state_entry_stride,
            panes_host_list_slot: layouts.panes_host_list_slot,
            chat_pane_channel_slot: layouts.chat_pane_channel_slot,
            chat_pane_in_window_slot: layouts.chat_pane_in_window_slot,
            chat_pane_insert_slot: layouts.chat_pane_insert_slot,
            chat_pane_get_text_slot: layouts.chat_pane_get_text_slot,
            chat_pane_replace_slot: layouts.chat_pane_replace_slot,
            rest,
            store,
            ops,
        };
        if sigs.resolved_count() == 0 {
            return Err("no action anchors resolved".to_owned());
        }
        Ok(sigs)
    }
}
