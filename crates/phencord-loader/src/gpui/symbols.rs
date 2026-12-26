//! Resolved native GPUI / Mana FFI function pointers and symbol initialization.

use std::ffi::c_void;
use std::sync::OnceLock;

use phencord_sigscan::{GpuiSigs, SettingsIcons, StyleOffsets};

use super::raw_div::{
    RawAnyElement, RawButton, RawDiv, RawImg, RawSelect, RawSelectOption, RawSwitch, SharedString,
};

// ---------------------------------------------------------------------------
// Native GPUI / Mana function pointers
// ---------------------------------------------------------------------------

pub(super) type DivNewFn = unsafe extern "C" fn(*mut RawDiv, *const c_void) -> *mut RawDiv;
pub(super) type DivMutFn = unsafe extern "C" fn(*mut RawDiv, *mut RawDiv) -> *mut RawDiv;
pub(super) type DivStyleMutFn = unsafe extern "C" fn(*mut RawDiv) -> *mut u8;
pub(super) type DivIdFn =
    unsafe extern "C" fn(*mut RawDiv, *mut RawDiv, *const u8, usize) -> *mut RawDiv;
pub(super) type DivInteractivityFn = unsafe extern "C" fn(*mut RawDiv) -> *mut u8;
pub(super) type DivChildDivFn =
    unsafe extern "C" fn(*mut RawDiv, *mut RawDiv, *mut RawDiv) -> *mut RawDiv;
pub(super) type DivChildButtonFn =
    unsafe extern "C" fn(*mut RawDiv, *mut RawDiv, *mut RawButton) -> *mut RawDiv;
pub(super) type DivChildStrFn =
    unsafe extern "C" fn(*mut RawDiv, *mut RawDiv, *const SharedString) -> *mut RawDiv;
pub(super) type ImgFromUrlFn = unsafe extern "C" fn(*const u8, usize) -> *mut c_void;
pub(super) type ImgIntoElementFn =
    unsafe extern "C" fn(*mut RawImg, *mut c_void, *const u8, usize) -> *mut RawImg;
pub(super) type DivChildImgFn =
    unsafe extern "C" fn(*mut RawDiv, *mut RawDiv, *mut RawImg) -> *mut RawDiv;
pub(super) type SelectNewFn =
    unsafe extern "C" fn(*mut RawSelect, *const u8, usize) -> *mut RawSelect;
pub(super) type SelectOptionsFn = unsafe extern "C" fn(
    *mut RawSelect,
    *mut RawSelect,
    *const RawSelectOption,
    *const RawSelectOption,
) -> *mut RawSelect;
pub(super) type DivChildSelectFn =
    unsafe extern "C" fn(*mut RawDiv, *mut RawDiv, *mut RawSelect) -> *mut RawDiv;
pub(super) type DivIntoAnyFn =
    unsafe extern "C" fn(*mut RawAnyElement, *mut RawDiv) -> *mut RawAnyElement;
pub(super) type DivPushAnyFn = unsafe extern "C" fn(*mut c_void, *mut RawAnyElement);
pub(super) type RawVecGrowFn = unsafe extern "C" fn(*mut c_void);
pub(super) type DiscordAllocFn = unsafe extern "C" fn(usize, usize) -> *mut u8;
pub(super) type HitboxIsHoveredFn = unsafe extern "C" fn(*const c_void, *mut c_void) -> u8;
pub(super) type TextBlockFn =
    unsafe extern "C" fn(*mut RawDiv, *const SharedString, *const SharedString) -> *mut RawDiv;
pub(super) type SwitchNewFn =
    unsafe extern "C" fn(*mut RawSwitch, *const u8, usize, u8) -> *mut RawSwitch;
pub(super) type SwitchIntoDivFn = unsafe extern "C" fn(*mut RawDiv, *mut RawSwitch) -> *mut RawDiv;
pub(super) type ButtonNewFn =
    unsafe extern "C" fn(*mut RawButton, *const u8, usize, *const SharedString) -> *mut RawButton;
pub(super) type ActionRowFn = unsafe extern "C" fn(
    *mut RawDiv,
    *const SharedString,
    *const SharedString,
    *mut RawButton,
) -> *mut RawDiv;

pub(super) struct GpuiSymbols {
    pub(super) caller_loc: *const c_void,
    pub(super) div_new: DivNewFn,
    pub(super) div_flex: DivMutFn,
    pub(super) div_flex_col: DivMutFn,
    pub(super) div_style_mut: Option<DivStyleMutFn>,
    pub(super) div_id: Option<DivIdFn>,
    pub(super) div_interactivity: Option<DivInteractivityFn>,
    pub(super) div_child_div: DivChildDivFn,
    pub(super) div_child_button: Option<DivChildButtonFn>,
    pub(super) div_child_str: Option<DivChildStrFn>,
    #[allow(dead_code)]
    pub(super) img_from_url: Option<ImgFromUrlFn>,
    #[allow(dead_code)]
    pub(super) img_into_element: Option<ImgIntoElementFn>,
    #[allow(dead_code)]
    pub(super) div_child_img: Option<DivChildImgFn>,
    pub(super) select_new: Option<SelectNewFn>,
    pub(super) select_options: Option<SelectOptionsFn>,
    pub(super) select_options_takes_vec: bool,
    pub(super) select_options_vec_off: Option<usize>,
    pub(super) discord_alloc: Option<DiscordAllocFn>,
    pub(super) div_child_select: Option<DivChildSelectFn>,
    pub(super) select_selected_off: Option<usize>,
    pub(super) select_placeholder_off: Option<usize>,
    pub(super) select_on_change_off: Option<usize>,
    pub(super) div_into_any: DivIntoAnyFn,
    pub(super) stateful_into_any: Option<DivIntoAnyFn>,
    pub(super) div_push_any: Option<DivPushAnyFn>,
    pub(super) interactivity_occlude_off: Option<usize>,
    pub(super) interactivity_hover_style_off: Option<usize>,
    pub(super) interactivity_style_size: Option<usize>,
    pub(super) mouse_down_vec_off: Option<usize>,
    pub(super) raw_vec_grow: Option<RawVecGrowFn>,
    pub(super) hitbox_is_hovered: Option<HitboxIsHoveredFn>,
    pub(super) text_block: TextBlockFn,
    pub(super) switch_new: SwitchNewFn,
    pub(super) switch_into_div: SwitchIntoDivFn,
    pub(super) switch_label_off: usize,
    pub(super) switch_desc_off: usize,
    pub(super) switch_on_change_off: usize,
    pub(super) button_new: ButtonNewFn,
    pub(super) button_on_click_off: usize,
    pub(super) button_variant_off: Option<usize>,
    pub(super) button_scale_off: Option<usize>,
    pub(super) button_icon_off: Option<usize>,
    pub(super) button_icon_only_off: Option<usize>,
    pub(super) button_icon_size_off: Option<usize>,
    pub(super) button_label_off: Option<usize>,
    pub(super) button_min_width_off: Option<usize>,
    pub(super) button_bg_off: Option<usize>,
    pub(super) button_border_off: Option<usize>,
    pub(super) button_fg_off: Option<usize>,
    pub(super) button_hover_fg_off: Option<usize>,
    pub(super) button_height_off: Option<usize>,
    pub(super) button_pad_x_off: Option<usize>,
    pub(super) icons: Option<SettingsIcons>,
    pub(super) action_row: ActionRowFn,
    pub(super) style: Option<StyleOffsets>,
}

unsafe impl Send for GpuiSymbols {}
unsafe impl Sync for GpuiSymbols {}

pub(super) static SYMBOLS: OnceLock<GpuiSymbols> = OnceLock::new();

/// Initializes native GPUI/Mana builder pointers from resolved signatures.
///
/// # Safety
/// `base_live` must be the live base VA of the current Discord Phoenix process image and
/// every RVA and struct offset in `sigs` must match that running image.
pub unsafe fn init(base_live: usize, sigs: &GpuiSigs, icons: Option<&SettingsIcons>) -> bool {
    if SYMBOLS.get().is_some() {
        return true;
    }
    let wrap = |rva: u64| -> Option<usize> {
        let addr = base_live.wrapping_add(rva as usize);
        phencord_hook::sret_caller(addr).ok()
    };

    let (
        Some(div_new),
        Some(div_flex),
        Some(div_flex_col),
        Some(div_child_div),
        Some(div_into_any),
        Some(text_block),
        Some(switch_new),
        Some(switch_into_div),
        Some(button_new),
        Some(action_row),
    ) = (
        wrap(sigs.div_new_rva),
        wrap(sigs.div_flex_rva),
        wrap(sigs.div_flex_col_rva),
        wrap(sigs.div_child_div_rva),
        wrap(sigs.div_into_any_rva),
        wrap(sigs.text_block_rva),
        wrap(sigs.switch_new_rva),
        wrap(sigs.switch_into_div_rva),
        wrap(sigs.button_new_rva),
        wrap(sigs.action_row_rva),
    )
    else {
        log::warn!("gpui: failed to allocate sret caller thunks");
        return false;
    };

    // `div_style_mut`, `div_interactivity`, `div_push_any`, `raw_vec_grow`, `hitbox_is_hovered` use normal C ABI (no sret).
    let div_style_mut = sigs.div_style_mut_rva.map(|rva| unsafe {
        std::mem::transmute::<usize, DivStyleMutFn>(base_live.wrapping_add(rva as usize))
    });
    let div_id = sigs
        .div_id_rva
        .and_then(wrap)
        .map(|a| unsafe { std::mem::transmute::<usize, DivIdFn>(a) });
    let div_interactivity = sigs.div_interactivity_rva.map(|rva| unsafe {
        std::mem::transmute::<usize, DivInteractivityFn>(base_live.wrapping_add(rva as usize))
    });
    let div_child_button = sigs
        .div_child_button_rva
        .and_then(wrap)
        .map(|a| unsafe { std::mem::transmute::<usize, DivChildButtonFn>(a) });
    let div_child_str = sigs
        .div_child_str_rva
        .and_then(wrap)
        .map(|a| unsafe { std::mem::transmute::<usize, DivChildStrFn>(a) });
    let img_from_url = sigs.img_from_url_rva.map(|rva| unsafe {
        std::mem::transmute::<usize, ImgFromUrlFn>(base_live.wrapping_add(rva as usize))
    });
    let img_into_element = sigs
        .img_into_element_rva
        .and_then(wrap)
        .map(|a| unsafe { std::mem::transmute::<usize, ImgIntoElementFn>(a) });
    let div_child_img = sigs
        .div_child_img_rva
        .and_then(wrap)
        .map(|a| unsafe { std::mem::transmute::<usize, DivChildImgFn>(a) });
    let select_new = sigs
        .select_new_rva
        .and_then(wrap)
        .map(|a| unsafe { std::mem::transmute::<usize, SelectNewFn>(a) });
    let select_options = sigs
        .select_options_rva
        .and_then(wrap)
        .map(|a| unsafe { std::mem::transmute::<usize, SelectOptionsFn>(a) });
    let div_child_select = sigs
        .div_child_select_rva
        .and_then(wrap)
        .map(|a| unsafe { std::mem::transmute::<usize, DivChildSelectFn>(a) });
    let stateful_into_any = sigs
        .stateful_into_any_rva
        .and_then(wrap)
        .map(|a| unsafe { std::mem::transmute::<usize, DivIntoAnyFn>(a) });
    let div_push_any = sigs.div_push_any_rva.map(|rva| unsafe {
        std::mem::transmute::<usize, DivPushAnyFn>(base_live.wrapping_add(rva as usize))
    });
    let raw_vec_grow = sigs.raw_vec_grow_rva.map(|rva| unsafe {
        std::mem::transmute::<usize, RawVecGrowFn>(base_live.wrapping_add(rva as usize))
    });
    let hitbox_is_hovered = sigs.hitbox_is_hovered_rva.map(|rva| unsafe {
        std::mem::transmute::<usize, HitboxIsHoveredFn>(base_live.wrapping_add(rva as usize))
    });
    let discord_alloc = sigs.ui_tap.map(|t| {
        // SAFETY: `t.alloc_rva` is the scanner-verified `__rust_alloc(size, align) -> *mut u8` entry
        // inside the live Discord image mapped at `base_live`.
        unsafe {
            std::mem::transmute::<usize, DiscordAllocFn>(base_live.wrapping_add(t.alloc_rva as usize))
        }
    });

    let syms = unsafe {
        GpuiSymbols {
            caller_loc: base_live.wrapping_add(sigs.caller_loc_rva as usize) as *const c_void,
            div_new: std::mem::transmute::<usize, DivNewFn>(div_new),
            div_flex: std::mem::transmute::<usize, DivMutFn>(div_flex),
            div_flex_col: std::mem::transmute::<usize, DivMutFn>(div_flex_col),
            div_style_mut,
            div_id,
            div_interactivity,
            div_child_div: std::mem::transmute::<usize, DivChildDivFn>(div_child_div),
            div_child_button,
            div_child_str,
            img_from_url,
            img_into_element,
            div_child_img,
            select_new,
            select_options,
            select_options_takes_vec: sigs.select_options_takes_vec,
            select_options_vec_off: sigs.select_options_vec_off,
            discord_alloc,
            div_child_select,
            select_selected_off: sigs.select_selected_off,
            select_placeholder_off: sigs.select_placeholder_off,
            select_on_change_off: sigs.select_on_change_off,
            div_into_any: std::mem::transmute::<usize, DivIntoAnyFn>(div_into_any),
            stateful_into_any,
            div_push_any,
            interactivity_occlude_off: sigs.interactivity_occlude_off,
            interactivity_hover_style_off: sigs.interactivity_hover_style_off,
            interactivity_style_size: sigs.interactivity_style_size,
            mouse_down_vec_off: sigs.mouse_down_vec_off,
            raw_vec_grow,
            hitbox_is_hovered,
            text_block: std::mem::transmute::<usize, TextBlockFn>(text_block),
            switch_new: std::mem::transmute::<usize, SwitchNewFn>(switch_new),
            switch_into_div: std::mem::transmute::<usize, SwitchIntoDivFn>(switch_into_div),
            switch_label_off: sigs.switch_label_off,
            switch_desc_off: sigs.switch_desc_off,
            switch_on_change_off: sigs.switch_on_change_off,
            button_new: std::mem::transmute::<usize, ButtonNewFn>(button_new),
            button_on_click_off: sigs.button_on_click_off,
            button_variant_off: sigs.button_variant_off,
            button_scale_off: sigs.button_scale_off,
            button_icon_off: sigs.button_icon_off,
            button_icon_only_off: sigs.button_icon_only_off,
            button_icon_size_off: sigs.button_icon_size_off,
            button_label_off: sigs.button_label_off,
            button_min_width_off: sigs.button_min_width_off,
            button_bg_off: sigs.button_bg_off,
            button_border_off: sigs.button_border_off,
            button_fg_off: sigs.button_fg_off,
            button_hover_fg_off: sigs.button_hover_fg_off,
            button_height_off: sigs.button_height_off,
            button_pad_x_off: sigs.button_pad_x_off,
            icons: icons.cloned(),
            action_row: std::mem::transmute::<usize, ActionRowFn>(action_row),
            style: sigs.style,
        }
    };

    let _ = SYMBOLS.set(syms);
    log::info!(
        "gpui: native builders ready (styled={}, child_btn={}, child_str={}, btn_icon={}, icon_tooltip={}, native_select={}, modal_overlay={}, scroll={}, backdrop_click={})",
        sigs.div_style_mut_rva.is_some() && sigs.style.is_some(),
        sigs.div_child_button_rva.is_some(),
        sigs.div_child_str_rva.is_some(),
        sigs.button_icon_off.is_some(),
        sigs.button_icon_only_off.is_some() && sigs.button_fg_off.is_some(),
        sigs.select_new_rva.is_some()
            && ((sigs.select_options_rva.is_some() && !sigs.select_options_takes_vec)
                || (sigs.select_options_vec_off.is_some() && sigs.ui_tap.is_some()))
            && sigs.div_child_select_rva.is_some(),
        supports_floating_modal(),
        sigs.div_id_rva.is_some() && sigs.stateful_into_any_rva.is_some(),
        sigs.mouse_down_vec_off.is_some()
            && sigs.raw_vec_grow_rva.is_some()
            && sigs.hitbox_is_hovered_rva.is_some(),
    );
    true
}

/// Returns `true` when GPUI primitives required to render a floating dimmed modal overlay are available.
pub fn supports_floating_modal() -> bool {
    let Some(s) = SYMBOLS.get() else {
        return false;
    };
    s.div_style_mut.is_some()
        && s.style.is_some()
        && s.div_interactivity.is_some()
        && s.interactivity_occlude_off.is_some()
}
