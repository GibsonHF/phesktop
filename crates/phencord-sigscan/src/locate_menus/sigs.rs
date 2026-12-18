//! Signature result struct and field inventory for Discord Phoenix context-menu pipelines,
//! search query serialization, and floating overlay motion hooks.

use serde::{Deserialize, Serialize};

/// Located RVAs for both native context-menu pipelines, search query serialization,
/// and floating overlay/modal enter & exit motion.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuSigs {
    // Pipeline 1 (`app_api::menu::MenuItem`, 0x210 B)
    /// Common converter turning `&[app_api::menu::MenuItem]` into `leyline::menu` items & action map.
    pub convert_app_menu_rva: Option<u64>,
    /// Message context-menu builder (`&MessageMenuTarget` -> `Vec<MenuItem>`).
    pub msg_menu_items_rva: Option<u64>,
    /// Guild context-menu builder (rail & header; captures `guild_id`).
    pub guild_menu_items_rva: Option<u64>,
    /// Channel context-menu builder (captures `channel_id`).
    pub channel_menu_items_rva: Option<u64>,
    /// Profile role pill context-menu builder (captures `role_id`).
    pub role_menu_items_rva: Option<u64>,
    /// Guild Settings role row context-menu builder (captures `role_id`).
    pub role_settings_menu_items_rva: Option<u64>,
    /// Search result context-menu builder (captures `Message`, `Option<guild_id>`).
    pub search_result_menu_rva: Option<u64>,
    /// Search result right-click handler that invokes `search_result_menu_rva`.
    pub search_result_open_rva: Option<u64>,
    /// Discord's `__rust_alloc` reused for heap-owned `RcBox` / `RowData` / `Vec` growth.
    pub alloc_rva: Option<u64>,
    /// Discord's `__rust_dealloc` paired with `alloc_rva`.
    pub dealloc_rva: Option<u64>,

    /// `app_api::menu::MenuItem` element stride in bytes (`0x210` in `2.0.101081`, `0x220` in `2.0.101686`).
    #[serde(default)]
    pub menu_item_stride: Option<usize>,
    /// `MessageMenuTarget` pointer offset to `*const Message` (`0x70` in `2.0.101081`, `0x80` in `2.0.101686`).
    #[serde(default)]
    pub msg_target_msg_off: Option<usize>,
    /// `leyline::hosted::menu::MenuItem` element stride in bytes (`0xE0` in `2.0.101081`, `0xE8` in `2.0.101686`).
    #[serde(default)]
    pub hosted_item_stride: Option<usize>,

    // Pipeline 2 (`leyline::hosted::menu::Menu`, 0xB0 B / `MenuItem` 0xE0 B / `RowData` 0x178 B)
    /// `leyline::hosted::menu::Menu::render` choke point.
    pub hosted_menu_render_rva: Option<u64>,
    /// Expression picker context-menu builder (`expression-picker`).
    pub expr_picker_menu_rva: Option<u64>,
    /// User profile overflow / user context-menu builder.
    pub user_menu_rva: Option<u64>,
    /// Media viewer "More" menu builder (`media-viewer-more`).
    pub media_viewer_more_rva: Option<u64>,
    /// Media viewer image context-menu builder (`image-context`).
    pub media_viewer_image_menu_rva: Option<u64>,

    // Search query serializer (`crates/search-query/src/query.rs`)
    /// Outer query-parameter serializer for `GET /(guilds|channels)/<id>/messages/search`.
    pub search_query_serialize_rva: Option<u64>,
    /// Paginated search body builder (`offset` / `limit` + core query serializer).
    pub search_query_params_rva: Option<u64>,
    /// Core `SearchQuery` field serializer (`query.rs`).
    pub search_query_core_rva: Option<u64>,

    // Floating overlay/modal motion (`mana-gpui/src/components/floating/motion.rs`)
    /// Floating enter transition (`kind = 0` skips fade/scale).
    pub motion_enter_rva: Option<u64>,
    /// Floating exit/fade transition (`kind = 0` skips fade/scale).
    pub motion_exit_rva: Option<u64>,
}

impl MenuSigs {
    /// Total number of tracked signature fields in `MenuSigs`.
    pub const TOTAL_FIELDS: usize = 20;

    /// Ordered `(name, value)` pairs for diagnostics and `phencord check` output.
    pub fn all_fields(&self) -> [(&'static str, Option<u64>); Self::TOTAL_FIELDS] {
        [
            ("convert_app_menu_rva", self.convert_app_menu_rva),
            ("msg_menu_items_rva", self.msg_menu_items_rva),
            ("guild_menu_items_rva", self.guild_menu_items_rva),
            ("channel_menu_items_rva", self.channel_menu_items_rva),
            ("role_menu_items_rva", self.role_menu_items_rva),
            ("role_settings_menu_items_rva", self.role_settings_menu_items_rva),
            ("search_result_menu_rva", self.search_result_menu_rva),
            ("search_result_open_rva", self.search_result_open_rva),
            ("alloc_rva", self.alloc_rva),
            ("dealloc_rva", self.dealloc_rva),
            ("hosted_menu_render_rva", self.hosted_menu_render_rva),
            ("expr_picker_menu_rva", self.expr_picker_menu_rva),
            ("user_menu_rva", self.user_menu_rva),
            ("media_viewer_more_rva", self.media_viewer_more_rva),
            ("media_viewer_image_menu_rva", self.media_viewer_image_menu_rva),
            ("search_query_serialize_rva", self.search_query_serialize_rva),
            ("search_query_params_rva", self.search_query_params_rva),
            ("search_query_core_rva", self.search_query_core_rva),
            ("motion_enter_rva", self.motion_enter_rva),
            ("motion_exit_rva", self.motion_exit_rva),
        ]
    }

    /// Number of fields in `MenuSigs` that resolved to a concrete RVA.
    pub fn resolved_count(&self) -> usize {
        self.all_fields()
            .into_iter()
            .filter(|(_, v)| v.is_some())
            .count()
    }

    /// Whether Pipeline 1 context-menu injection has its choke point and Discord allocator.
    pub const fn has_pipeline1(&self) -> bool {
        self.convert_app_menu_rva.is_some()
            && self.alloc_rva.is_some()
            && self.dealloc_rva.is_some()
    }

    /// Whether Pipeline 2 hosted-menu injection has its renderer choke point and Discord allocator.
    pub const fn has_pipeline2(&self) -> bool {
        self.hosted_menu_render_rva.is_some()
            && self.alloc_rva.is_some()
            && self.dealloc_rva.is_some()
    }

    /// Whether the search query serializer hook target resolved.
    pub const fn has_search_serializer(&self) -> bool {
        self.search_query_serialize_rva.is_some()
    }

    /// Whether both floating overlay/modal enter and exit motion hooks resolved.
    pub const fn has_motion_fade(&self) -> bool {
        self.motion_enter_rva.is_some() && self.motion_exit_rva.is_some()
    }
}
