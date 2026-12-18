//! Build-independent User Settings locators for Discord Phoenix (`aarch64` & `x86_64`).
//!
//! Resolves:
//! - `is_page_visible` guard (`pages 9..=24` -> lower to `9..=23` so page 24 is always visible)
//! - `host::section` render function + active `page_offset` in `HostState`
//! - `sidebar_render`, `PushFn`, `entry_size`, `RowFn`, Log Out `click_vtable` & `click_offset`
//! - Native sidebar category `HeadingFn`, `Experience` descriptor, and `separator` tag
//! - `selected` page map & call site, `page_changed`, `setter`, `select`, and `App::notify`
//! - `page_name`, `translate`, and `title_helper` for native header titles
//! - Native `ManaIcon` enum IDs (`Settings`, `PuzzlePiece`, `PaintbrushThin`, `Download`, `Refresh`, `Cloud`)

mod icons;
mod navigation;
mod sidebar;
mod visibility;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::func_decode::{self, StepOp};
use crate::image::{BinaryImage, CodeRef};

pub use visibility::locate_visibility_guards;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct VisibilityGuardSig {
    /// RVA of the `cmp` instruction (`cmp wN, #0xf` on arm64, `cmp r32, 0xf` on x64).
    pub cmp_rva: u64,
    /// Instruction length in bytes (`4` on arm64, `3`/`4` on x64).
    pub len: u8,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SettingsIcons {
    pub settings: u16,
    pub plugins: u16,
    pub themes: u16,
    pub updater: u16,
    pub backup: u16,
    pub cloud: u16,
    #[serde(default)]
    pub info: u16,
    #[serde(default)]
    pub close: u16,
    #[serde(default)]
    pub chevron_down: u16,
    #[serde(default)]
    pub chevron_up: u16,
    #[serde(default)]
    pub check: u16,
    #[serde(default)]
    pub star: u16,
    #[serde(default)]
    pub star_outline: u16,
    #[serde(default)]
    pub globe: u16,
    #[serde(default)]
    pub code: u16,
    #[serde(default)]
    pub image: u16,
    #[serde(default)]
    pub trash: u16,
    #[serde(default)]
    pub plus: u16,
    #[serde(default)]
    pub user: u16,
    #[serde(default)]
    pub folder: u16,
    #[serde(default)]
    pub retry: u16,
    #[serde(default)]
    pub cloud_upload: u16,
    #[serde(default)]
    pub cloud_download: u16,
    #[serde(default)]
    pub log_doc: u16,
    #[serde(default)]
    pub pencil_sparkle: u16,
    #[serde(default)]
    pub chevron_right: u16,
    #[serde(default)]
    pub close_large: u16,
    /// Every Mana icon by its index, so features can ask for an icon by name.
    #[serde(default)]
    pub names: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SettingsSigs {
    /// Functions referencing `"DESKTOP_PHOENIX"`.
    pub desktop_phoenix_rvas: Vec<u64>,
    /// `is_page_visible` range-guard `cmp` sites (`pages 9..=24`).
    pub visibility_guards: Vec<VisibilityGuardSig>,
    /// `is_page_visible(page: u8, flags: u64) -> bool` function entry RVA.
    #[serde(default)]
    pub is_page_visible_rva: Option<u64>,
    /// `Phoenix Dev` settings page enum discriminant (`24` on 2.0.101081, `25` on 2.0.101686).
    #[serde(default = "default_phoenix_page")]
    pub phoenix_page: u8,
    /// `host::section` render function RVA (`privacy-loading`).
    pub section_rva: Option<u64>,
    /// Active page byte offset inside `HostState` (`0x65c` on 2.0.101081, `0x3d0` on 2.0.101686).
    pub page_offset: Option<usize>,
    /// User Settings sidebar render function RVA (`us-logout`).
    pub sidebar_rva: Option<u64>,
    /// `Vec<Entry>::push` RVA for sidebar entries (when not inlined).
    pub push_rva: Option<u64>,
    /// `RawVec::grow_one` RVA for `Vec<Entry>` (when `Vec::push` is inlined, e.g. 2.0.101686).
    #[serde(default)]
    pub entry_grow_one_rva: Option<u64>,
    /// Bridge vtable `[+0x120]` sidebar entries renderer receiving `(top_entries, bottom_entries)`.
    #[serde(default)]
    pub sidebar_entries_rva: Option<u64>,
    /// Byte size of one sidebar `Entry` (`0xa8` on 2.0.101081).
    pub entry_size: Option<usize>,
    /// Log Out's row constructor `RowFn` RVA.
    pub row_rva: Option<u64>,
    /// Log Out's click closure vtable RVA.
    pub click_vtable_rva: Option<u64>,
    /// Byte offset of click vtable pointer inside `Entry` (`0x58` on 2.0.101081).
    pub click_offset: Option<usize>,
    /// Category constructor `HeadingFn` RVA.
    pub heading_rva: Option<u64>,
    /// `USER_SETTINGS_EXPERIENCE_SECTION` descriptor RVA (we insert Phencord right after Experience).
    pub experience_desc_rva: Option<u64>,
    /// `Heading.kind` value for normal sections (`0` on 2.0.101081).
    pub experience_kind: Option<usize>,
    /// Sidebar separator enum discriminant tag (`7` on 2.0.101081).
    pub separator_tag: Option<u32>,
    /// `fn(page: u8) -> u8` selected-page mapper RVA.
    pub selected_rva: Option<u64>,
    /// Call site of `selected` inside `sidebar_render` (rewritten on macOS arm64 where `selected` is 16 bytes).
    pub selected_call_rva: Option<u64>,
    /// `page_changed(state, cx)` RVA.
    pub page_changed_rva: Option<u64>,
    /// `setter(state, page, cx)` RVA (stores page, calls `page_changed`, tail-calls `cx.notify()`).
    pub setter_rva: Option<u64>,
    /// `select(state, page, cx)` RVA (runs on every sidebar row click).
    pub select_rva: Option<u64>,
    /// `gpui::App::notify(app, gen, idx)` RVA (tail-called by `cx.notify()`).
    pub app_notify_rva: Option<u64>,
    /// Full-window nav-overlay layer stack render function (`"nav-overlay"` + `"overlay-dialog"`).
    /// Returns `Vec<AnyElement>` rendered directly above the entire Discord window (including Settings).
    #[serde(default)]
    pub overlay_render_rva: Option<u64>,
    /// `Vec<AnyElement>::push(&mut Vec<AnyElement>, &mut AnyElement)` called by `overlay_render_rva`.
    #[serde(default)]
    pub overlay_vec_push_rva: Option<u64>,
    /// `RawVec::grow_one(&mut RawVec)` for `Vec<AnyElement>` (when `Vec::push` is inlined).
    #[serde(default)]
    pub overlay_grow_one_rva: Option<u64>,
    /// `<gpui::Deferred as IntoElement>::into_any_element(sret, &mut Deferred)` called right before `overlay_vec_push_rva`.
    #[serde(default)]
    pub overlay_deferred_into_any_rva: Option<u64>,
    /// `WithLayerPriority::new(sret, priority: usize, child: *mut AnyElement)` called in `overlay_render_rva`
    /// so nested `Mana::Select` popovers and tooltips inherit our modal's z-index layer via Discord's TLS stack.
    #[serde(default)]
    pub overlay_with_layer_priority_rva: Option<u64>,
    /// `MaybeMarkModalLayer(sret, is_modal: u8, child: *mut AnyElement)` called right before `WithLayerPriority::new`.
    #[serde(default)]
    pub overlay_mark_modal_rva: Option<u64>,
    /// `gpui::WindowInvalidator::set_dirty(inv, dirty)` RVA (refreshes the entire GPUI window).
    #[serde(default)]
    pub window_set_dirty_rva: Option<u64>,
    /// Byte offset of `Window.invalidator` pointer inside `gpui::Window` (`0x36c8`).
    #[serde(default)]
    pub window_invalidator_off: Option<usize>,
    /// Byte offset of `Window.refreshing` bool inside `gpui::Window` (`0x403a`).
    #[serde(default)]
    pub window_refreshing_off: Option<usize>,
    /// `fn(page: u8) -> Text` page-name translator RVA.
    pub page_name_rva: Option<u64>,
    /// `translate(sret, key, key_len, hash, &Untranslated)` RVA.
    pub translate_rva: Option<u64>,
    /// Header title helper (`fn(sret, page: u8) -> Titles`) RVA.
    pub title_helper_rva: Option<u64>,
    /// Second call to `page_name` inside `title_helper` RVA.
    pub title_call_rva: Option<u64>,
    /// Resolved native Mana icon IDs for Phencord sidebar rows.
    pub icons: Option<SettingsIcons>,
    /// Fallback relabel RVAs for page 24 (`Phoenix` / `PHOENIX`).
    pub phoenix_name_rva: Option<u64>,
    pub phoenix_suffix_rva: Option<u64>,
}

fn default_phoenix_page() -> u8 {
    24
}

/// Returns `true` if `va` is a tiny outlined register-setup stub (<= 24 bytes, no calls/jumps, ends in `ret`).
pub(crate) fn is_tiny_ret_stub(img: &BinaryImage<'_>, va: u64) -> bool {
    let Some(range) = img.find_function(va) else {
        return false;
    };
    let size = range.end.saturating_sub(range.start);
    if size == 0 || size > 24 {
        return false;
    }
    let steps = func_decode::decode_func(img, range.start, range.end);
    let mut saw_ret = false;
    for s in steps {
        match s.op {
            StepOp::Call { .. } | StepOp::Jump { .. } => return false,
            StepOp::Ret => {
                saw_ret = true;
                break;
            }
            _ => {}
        }
    }
    saw_ret
}

/// Resolves real call target skipping tiny outlined `ret` setup stubs and following tail-jump stubs.
pub(crate) fn resolve_real_call(img: &BinaryImage<'_>, target: u64) -> Option<u64> {
    if is_tiny_ret_stub(img, target) {
        return None;
    }
    Some(func_decode::through_outlined(img, target))
}

/// Locates User Settings anchors from batched code references + local function decoding.
#[allow(clippy::too_many_arguments)]
pub fn locate_settings_from_refs(
    img: &BinaryImage<'_>,
    desktop_phoenix_vas: &HashSet<u64>,
    family_loading_vas: &HashSet<u64>,
    accessibility_loading_vas: &HashSet<u64>,
    logout_vas: &HashSet<u64>,
    lang_time_vas: &HashSet<u64>,
    nav_overlay_vas: &HashSet<u64>,
    overlay_dialog_vas: &HashSet<u64>,
    sidebar_landmark_vas: &HashSet<u64>,
    refs: &[CodeRef],
) -> Result<SettingsSigs, String> {
    let mut dp_funcs = BTreeSet::new();
    let mut family_funcs = HashSet::new();
    let mut accessibility_funcs = HashSet::new();
    let mut logout_funcs = BTreeSet::new();
    let mut lang_funcs = HashSet::new();

    for r in refs {
        let Some(range) = img.find_function(r.insn_va) else {
            continue;
        };
        if desktop_phoenix_vas.contains(&r.target_va) {
            dp_funcs.insert(range.start);
        }
        if family_loading_vas.contains(&r.target_va) {
            family_funcs.insert(range.start);
        }
        if accessibility_loading_vas.contains(&r.target_va) {
            accessibility_funcs.insert(range.start);
        }
        if logout_vas.contains(&r.target_va) {
            logout_funcs.insert(range.start);
        }
        if lang_time_vas.contains(&r.target_va) {
            lang_funcs.insert(range.start);
        }
    }

    let visibility_guards = locate_visibility_guards(img);

    // 1. `host::section` (`family-center-loading` + `accessibility-loading`).
    let section_va = family_funcs
        .intersection(&accessibility_funcs)
        .copied()
        .next()
        .or_else(|| (family_funcs.len() == 1).then(|| *family_funcs.iter().next().unwrap()));
    let page_offset = section_va.and_then(|va| {
        let steps = func_decode::decode_func_at(img, va);
        steps.iter().take(96).find_map(|s| match s.op {
            StepOp::Load {
                base,
                offset,
                size: 1,
                ..
            } if !func_decode::is_stack_reg(img.arch, base)
                && (0x100..0x2000).contains(&offset) =>
            {
                Some(offset as usize)
            }
            _ => None,
        })
    });

    // 2. `sidebar_render`, `push`/`grow_one`, `entry_size`, `row`, `click_vtable`, `click_offset`, category `heading`, `Experience`, `separator`, `selected`.
    let sb = sidebar::locate_sidebar(
        img,
        logout_vas,
        &logout_funcs,
        sidebar_landmark_vas,
        refs,
        page_offset,
    );

    // 3. `setter`, `page_changed`, `select`, `app_notify`, plus `overlay_render_rva` & `Window::refresh`.
    let (setter_rva, page_changed_rva, select_rva, app_notify_rva) = match page_offset {
        Some(poff) => navigation::locate_page_setters(img, poff),
        None => (None, None, None, None),
    };
    let (
        overlay_render_rva,
        overlay_vec_push_rva,
        overlay_grow_one_rva,
        overlay_deferred_into_any_rva,
        overlay_with_layer_priority_rva,
        overlay_mark_modal_rva,
    ) = navigation::locate_full_window_overlay(img, nav_overlay_vas, overlay_dialog_vas, refs);
    let (window_set_dirty_rva, window_invalidator_off, window_refreshing_off) = match app_notify_rva
    {
        Some(rva) => navigation::locate_window_refresh(img, rva),
        None => (None, None, None),
    };

    // 4. `page_name`, `is_page_visible`, `phoenix_page`, `translate`, `title_helper`, `title_call`.
    let page_name_va = dp_funcs.iter().copied().find(|f| lang_funcs.contains(f));
    let (is_page_visible_rva, phoenix_page) = page_name_va
        .map(|pn| visibility::locate_page_visible_after(img, pn))
        .unwrap_or((None, 24));
    let translate_rva = page_name_va.and_then(|pn| {
        let steps = func_decode::decode_func_at(img, pn);
        steps
            .iter()
            .rev()
            .find_map(|s| match s.op {
                StepOp::Call { target } => resolve_real_call(img, target),
                _ => None,
            })
            .map(|v| img.va_to_rva(v))
    });
    let (title_helper_rva, title_call_rva) = match page_name_va {
        Some(pn) => {
            let mut set = HashSet::new();
            set.insert(pn);
            let callers = func_decode::find_callers(img, &set);
            let mut by_fn: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
            for (site, _) in callers {
                if let Some(range) = img.find_function(site) {
                    if Some(range.start) != sb.sidebar_va && range.end - range.start <= 400 {
                        by_fn.entry(range.start).or_default().push(site);
                    }
                }
            }
            let found = by_fn
                .into_iter()
                .find(|(_, sites)| sites.len() == 2)
                .map(|(fva, mut sites)| {
                    sites.sort_unstable();
                    (img.va_to_rva(fva), img.va_to_rva(sites[1]))
                });
            match found {
                Some((h, c)) => (Some(h), Some(c)),
                None => (None, None),
            }
        }
        None => (None, None),
    };

    // 5. Fallback page 24 relabel strings (`Phoenix` + `PHOENIX` inside `page_name`).
    let (phoenix_name_rva, phoenix_suffix_rva) = match page_name_va {
        Some(pn) => {
            let steps = func_decode::decode_func_at(img, pn);
            let mut name_rva = None;
            let mut suf_rva = None;
            for s in steps {
                if let StepOp::Addr { target, .. } = s.op {
                    if img.read_va(target, 7) == Some(b"Phoenix") {
                        name_rva = Some(img.va_to_rva(target));
                    }
                    if img.read_va(target, 15) == Some(b"DESKTOP_PHOENIX") {
                        suf_rva = Some(img.va_to_rva(target + 8));
                    } else if img.read_va(target, 7) == Some(b"PHOENIX") && suf_rva.is_none() {
                        suf_rva = Some(img.va_to_rva(target));
                    }
                }
            }
            (name_rva, suf_rva)
        }
        None => (None, None),
    };

    let icons = icons::locate_mana_icons(img);

    if dp_funcs.is_empty() && section_va.is_none() && sb.sidebar_va.is_none() {
        return Err("no User Settings anchors found".to_owned());
    }

    Ok(SettingsSigs {
        desktop_phoenix_rvas: dp_funcs.into_iter().map(|v| img.va_to_rva(v)).collect(),
        visibility_guards,
        is_page_visible_rva,
        phoenix_page,
        section_rva: section_va.map(|v| img.va_to_rva(v)),
        page_offset,
        sidebar_rva: sb.sidebar_va.map(|v| img.va_to_rva(v)),
        push_rva: sb.push_rva,
        entry_grow_one_rva: sb.entry_grow_one_rva,
        sidebar_entries_rva: sb.sidebar_entries_rva,
        entry_size: sb.entry_size,
        row_rva: sb.row_rva,
        click_vtable_rva: sb.click_vtable_rva,
        click_offset: sb.click_offset,
        heading_rva: sb.heading_rva,
        experience_desc_rva: sb.experience_desc_rva,
        experience_kind: sb.experience_kind,
        separator_tag: sb.separator_tag,
        selected_rva: sb.selected_rva,
        selected_call_rva: sb.selected_call_rva,
        page_changed_rva,
        setter_rva,
        select_rva,
        app_notify_rva,
        overlay_render_rva,
        overlay_vec_push_rva,
        overlay_grow_one_rva,
        overlay_deferred_into_any_rva,
        overlay_with_layer_priority_rva,
        overlay_mark_modal_rva,
        window_set_dirty_rva,
        window_invalidator_off,
        window_refreshing_off,
        page_name_rva: page_name_va.map(|v| img.va_to_rva(v)),
        translate_rva,
        title_helper_rva,
        title_call_rva,
        icons,
        phoenix_name_rva,
        phoenix_suffix_rva,
    })
}
