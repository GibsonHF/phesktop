//! Public `ActionSigs` data layout aggregating core action RVAs, code-derived struct/vtable
//! layouts, REST client helpers, `State` store getters/offsets, and native op/file helpers.

use serde::{Deserialize, Serialize};

use super::ops::OpsActionSigs;
use super::rest::RestActionSigs;
use super::store::StoreActionSigs;

/// Dynamically located RVAs & code-derived struct/vtable offsets powering `phencord-loader/src/actions`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActionSigs {
    /// `AppCell::borrow_mut(cell = App - 0x70, loc = &Location) -> (App, &flag)`.
    pub app_borrow_mut_rva: Option<u64>,
    /// `App::finish_update(app)` (flushes effects when `pending_updates == 1`, then decrements).
    pub app_finish_update_rva: Option<u64>,
    /// Drop glue for the `AppCell::borrow_mut` guard (`&{App, &flag}`).
    pub app_guard_drop_rva: Option<u64>,
    /// Byte offset of `App::pending_updates` (`0x5e8` on Windows x64, `0x5e0` on macOS arm64).
    pub pending_updates_off: Option<usize>,
    /// Valid `&'static core::panic::Location` slot inside Discord's read-only data.
    pub location_rva: Option<u64>,
    /// `EntityMap::read(App + entity_map_off, id.lo, id.hi) -> (*mut T, vtable)`.
    pub entity_map_read_rva: Option<u64>,
    /// `App::notify(app, id.lo, id.hi)` (also scanned by `locate_settings`).
    pub app_notify_rva: Option<u64>,
    /// `App::try_global::<Accounts>(app) -> *const Accounts` (non-panicking, TypeId-verified).
    pub try_global_accounts_rva: Option<u64>,
    /// First signed-in account lookup (`accounts -> *const Shared`).
    pub first_account_rva: Option<u64>,
    /// Returns `&Arc<Client>` from `&Shared` (`shared + 0x20`).
    pub shared_client_rva: Option<u64>,
    /// Returns the account key `(key.0, key.1)` from `&Shared`.
    pub account_key_rva: Option<u64>,
    /// Deep-link entry `handle_deep_link(url_ptr, url_len, app)`.
    pub deep_link_rva: Option<u64>,
    /// `App::try_global::<PlatformState>(app) -> *const PlatformState` (non-panicking, TypeId-verified).
    pub platform_state_rva: Option<u64>,
    /// Resolves `WeakEntity<Workspace>` from a `PlatformState` account entry (`101081`) or
    /// `(win_ver, win_idx, app)` (`101686`, indicated by `window_workspace_takes_window_id`).
    pub window_workspace_rva: Option<u64>,
    /// `true` on `2.0.101686+` where `window_workspace` takes `(sret, win_ver: u32, win_idx: u32, app)`
    /// and writes a tagged `Option` (`tag` at `+0`) instead of `(sret, entry_ptr, app)`.
    #[serde(default)]
    pub window_workspace_takes_window_id: bool,
    /// Byte offset of `WindowId` inside a `PlatformState` entry (`0xe8` in `101081`, `0xf8` in `101686`).
    pub entry_window_off: Option<usize>,
    /// Higher-level mention helper (`&mut Workspace, 1, channel_id, text_ptr, text_len, window, &mut Context`).
    pub composer_mention_rva: Option<u64>,
    /// Byte offset of the visible chat-panes host object inside `Workspace` (`0xd28`).
    pub workspace_panes_off: Option<usize>,
    /// Native bottom toast (`key.0, key.1, app, &SharedString, kind`).
    pub toast_rva: Option<u64>,
    /// Native OK/Cancel confirm dialog (`&WindowId, 1, text_ptr, text_len, rc_data, rc_vtable, app`).
    pub confirm_rva: Option<u64>,
    /// `ClipboardItem::new_string(out, &String)` (consumes a Discord-allocated `String`).
    pub clipboard_new_string_rva: Option<u64>,
    /// `App::write_to_clipboard(out_task, app, &item)`.
    pub write_to_clipboard_rva: Option<u64>,
    /// `Task::detach(&task, app, &Location)`.
    pub task_detach_rva: Option<u64>,
    /// `App::open_url(app, url_ptr, url_len)`.
    pub open_url_rva: Option<u64>,
    /// Discord's `__rust_alloc(size, align)` (from `locate_gpui::ui_tap`).
    pub alloc_rva: Option<u64>,
    /// Discord's `__rust_dealloc(ptr, size, align)` (from `locate_gpui::ui_tap`).
    pub dealloc_rva: Option<u64>,

    // --- Code-derived struct offsets & vtable slots (checked by loader before calling) ---
    /// Byte offset of `App::entities` (`EntityMap`, `0x28`).
    pub entity_map_off: Option<usize>,
    /// Byte offset of `App::windows` backing buffer pointer (`0x108`).
    pub app_windows_ptr_off: Option<usize>,
    /// Byte offset of `App::windows` length (`0x110`).
    pub app_windows_len_off: Option<usize>,
    /// Byte stride of each `App::windows` slot (`16`).
    pub app_windows_slot_size: Option<usize>,
    /// Byte offset of `App::this` (`Weak<AppCell>`, `0x300` Win / `0x2f8` Mac, points at `App - 0x80`).
    pub app_weak_self_off: Option<usize>,
    /// Byte offset of `App::platform` (`Rc<dyn Platform>`, `0x308` Win / `0x300` Mac).
    pub app_platform_off: Option<usize>,
    /// Vtable byte offset of `Platform::active_window` (`0xa0`).
    pub platform_active_window_slot: Option<usize>,
    /// Byte offset of the entries pointer inside `PlatformState` (`0x8`).
    pub platform_state_ptr_off: Option<usize>,
    /// Byte offset of the entries length inside `PlatformState` (`0x10`).
    pub platform_state_len_off: Option<usize>,
    /// Byte stride of each `PlatformState` entry (`0x138`).
    pub platform_state_entry_stride: Option<usize>,
    /// Vtable byte offset of `ChatPanesHost::list_panes` (`0x38`).
    pub panes_host_list_slot: Option<usize>,
    /// Vtable byte offset of `ChatPane::channel_id` (`0x40`).
    pub chat_pane_channel_slot: Option<usize>,
    /// Vtable byte offset of `ChatPane::is_in_window` (`0x88`).
    pub chat_pane_in_window_slot: Option<usize>,
    /// Vtable byte offset of `ChatPane::insert_text` (`0xc8`).
    pub chat_pane_insert_slot: Option<usize>,
    /// Vtable byte offset of `ChatPane::get_text` (`0x118`).
    pub chat_pane_get_text_slot: Option<usize>,
    /// Vtable byte offset of `ChatPane::replace_text` (`0x120`).
    pub chat_pane_replace_slot: Option<usize>,

    // --- REST, State store, and native client ops / file helpers ---
    /// REST HTTP client, tokio spawn, JSON value drop, and `Client` offsets.
    #[serde(default)]
    pub rest: RestActionSigs,
    /// `State` read lock, getters, and map offsets.
    #[serde(default)]
    pub store: StoreActionSigs,
    /// Read marks, status setter, and attachment/download helpers.
    #[serde(default)]
    pub ops: OpsActionSigs,
}

impl ActionSigs {
    /// Number of core action RVA/offset entries (first 25 entries of [`Self::all_fields`]).
    pub const CORE_FIELDS: usize = 25;
    /// Number of core + derived GPUI layout entries (first 41 entries of [`Self::all_fields`]).
    pub const CORE_AND_LAYOUT_FIELDS: usize = 41;
    /// Total number of fields tracked in [`Self::all_fields`] (`41` core/layout + `12` REST +
    /// `12` store + `10` ops/files).
    pub const TOTAL_FIELDS: usize = 75;

    /// Returns `(field_name, value)` for every action RVA, layout offset, and future size.
    pub fn all_fields(&self) -> [(&'static str, Option<u64>); Self::TOTAL_FIELDS] {
        let u = |v: Option<usize>| v.map(|x| x as u64);
        let (r, st, o) = (&self.rest, &self.store, &self.ops);
        [
            ("app_borrow_mut_rva", self.app_borrow_mut_rva),
            ("app_finish_update_rva", self.app_finish_update_rva),
            ("app_guard_drop_rva", self.app_guard_drop_rva),
            ("pending_updates_off", u(self.pending_updates_off)),
            ("location_rva", self.location_rva),
            ("entity_map_read_rva", self.entity_map_read_rva),
            ("app_notify_rva", self.app_notify_rva),
            ("try_global_accounts_rva", self.try_global_accounts_rva),
            ("first_account_rva", self.first_account_rva),
            ("shared_client_rva", self.shared_client_rva),
            ("account_key_rva", self.account_key_rva),
            ("deep_link_rva", self.deep_link_rva),
            ("platform_state_rva", self.platform_state_rva),
            ("window_workspace_rva", self.window_workspace_rva),
            ("entry_window_off", u(self.entry_window_off)),
            ("composer_mention_rva", self.composer_mention_rva),
            ("workspace_panes_off", u(self.workspace_panes_off)),
            ("toast_rva", self.toast_rva),
            ("confirm_rva", self.confirm_rva),
            ("clipboard_new_string_rva", self.clipboard_new_string_rva),
            ("write_to_clipboard_rva", self.write_to_clipboard_rva),
            ("task_detach_rva", self.task_detach_rva),
            ("open_url_rva", self.open_url_rva),
            ("alloc_rva", self.alloc_rva),
            ("dealloc_rva", self.dealloc_rva),
            ("entity_map_off", u(self.entity_map_off)),
            ("app_windows_ptr_off", u(self.app_windows_ptr_off)),
            ("app_windows_len_off", u(self.app_windows_len_off)),
            ("app_windows_slot_size", u(self.app_windows_slot_size)),
            ("app_weak_self_off", u(self.app_weak_self_off)),
            ("app_platform_off", u(self.app_platform_off)),
            ("platform_active_window_slot", u(self.platform_active_window_slot)),
            ("platform_state_ptr_off", u(self.platform_state_ptr_off)),
            ("platform_state_len_off", u(self.platform_state_len_off)),
            ("platform_state_entry_stride", u(self.platform_state_entry_stride)),
            ("panes_host_list_slot", u(self.panes_host_list_slot)),
            ("chat_pane_channel_slot", u(self.chat_pane_channel_slot)),
            ("chat_pane_in_window_slot", u(self.chat_pane_in_window_slot)),
            ("chat_pane_insert_slot", u(self.chat_pane_insert_slot)),
            ("chat_pane_get_text_slot", u(self.chat_pane_get_text_slot)),
            ("chat_pane_replace_slot", u(self.chat_pane_replace_slot)),
            ("rest.request_rva", r.request_rva),
            ("rest.options_default_rva", r.options_default_rva),
            ("rest.options_drop_rva", r.options_drop_rva),
            ("rest.boxed_future_drop_rva", r.boxed_future_drop_rva),
            ("rest.response_drop_rva", r.response_drop_rva),
            ("rest.json_parse_rva", r.json_parse_rva),
            ("rest.json_value_drop_rva", r.json_value_drop_rva),
            ("rest.http_error_drop_rva", r.http_error_drop_rva),
            ("rest.client_spawn_rva", r.client_spawn_rva),
            ("rest.join_handle_drop_rva", r.join_handle_drop_rva),
            ("rest.client_http_off", u(r.client_http_off)),
            ("rest.client_store_off", u(r.client_store_off)),
            ("store.read_lock_rva", st.read_lock_rva),
            ("store.read_unlock_rva", st.read_unlock_rva),
            ("store.user_get_rva", st.user_get_rva),
            ("store.channel_get_rva", st.channel_get_rva),
            ("store.guild_get_rva", st.guild_get_rva),
            ("store.current_user_off", u(st.current_user_off)),
            ("store.users_off", u(st.users_off)),
            ("store.channels_off", u(st.channels_off)),
            ("store.guilds_off", u(st.guilds_off)),
            ("store.read_states_off", u(st.read_states_off)),
            ("store.relationships_off", u(st.relationships_off)),
            ("store.voice_guilds_off", u(st.voice_guilds_off)),
            ("ops.save_to_downloads_rva", o.save_to_downloads_rva),
            ("ops.fetch_attachment_rva", o.fetch_attachment_rva),
            ("ops.mark_channel_read_spawn_rva", o.mark_channel_read_spawn_rva),
            ("ops.mark_channel_read_detach_rva", o.mark_channel_read_detach_rva),
            ("ops.mark_channel_read_fut_size", u(o.mark_channel_read_fut_size)),
            ("ops.mark_guilds_read_spawn_rva", o.mark_guilds_read_spawn_rva),
            ("ops.mark_guilds_read_detach_rva", o.mark_guilds_read_detach_rva),
            ("ops.mark_guilds_read_fut_size", u(o.mark_guilds_read_fut_size)),
            ("ops.pick_status_rva", o.pick_status_rva),
            ("ops.status_label_rva", o.status_label_rva),
        ]
    }

    /// Number of non-`None` action RVAs, offsets, and sizes resolved across all fields.
    pub fn resolved_count(&self) -> usize {
        self.all_fields().into_iter().filter(|(_, v)| v.is_some()).count()
    }

    /// Number of core action RVAs/offsets (first 25 entries) resolved in this scan.
    pub fn core_resolved_count(&self) -> usize {
        self.all_fields()[..Self::CORE_FIELDS]
            .iter()
            .filter(|(_, v)| v.is_some())
            .count()
    }

    /// Number of core + derived GPUI layout fields (first 41 entries) resolved in this scan.
    pub fn core_and_layout_resolved_count(&self) -> usize {
        self.all_fields()[..Self::CORE_AND_LAYOUT_FIELDS]
            .iter()
            .filter(|(_, v)| v.is_some())
            .count()
    }
}
