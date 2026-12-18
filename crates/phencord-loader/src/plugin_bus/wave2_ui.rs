//! Wave 2 native UI detours (`AlwaysExpandRoles`, `LoadingQuotes`, `NoMosaic`) and ABI tests.

use std::ffi::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::Ordering;

use super::{
    discord_alloc, discord_dealloc, ACTIVE_EXPAND_ROLES, ACTIVE_LOADING_QUOTES, ACTIVE_NO_MOSAIC,
    DISCORD_ALLOC_FN, MOSAIC_ROW_GROW_FN, MOSAIC_SINGLE_ROW_FN, ORIG_EXPAND_ROLES,
    ORIG_MOSAIC_LAYOUT, ORIG_TRANSLATE_I18N,
};

/// Detour for `compute_visible_roles(sret, roles_ptr, roles_len, limit, width_f32, expanded_bool)`.
/// When `AlwaysExpandRoles` is active, passes `limit = roles_len` and `expanded = 1` so Discord's
/// own function includes all roles and computes `hidden_count = 0` with zero struct-offset writes.
pub(super) unsafe extern "C" fn detour_expand_roles(
    sret: *mut u8,
    roles_ptr: *const u32,
    roles_len: usize,
    limit: usize,
    width: f32,
    expanded: u8,
) -> *mut u8 {
    let tramp = ORIG_EXPAND_ROLES.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    // SAFETY: `ORIG_EXPAND_ROLES` was published by `attach_sret_into` for `compute_visible_roles`.
    let orig: unsafe extern "C" fn(*mut u8, *const u32, usize, usize, f32, u8) -> *mut u8 =
        unsafe { std::mem::transmute(tramp) };
    if ACTIVE_EXPAND_ROLES.load(Ordering::Relaxed) {
        // SAFETY: Forwarding host arguments with expanded limit to the trampoline.
        unsafe { orig(sret, roles_ptr, roles_len, roles_len, width, 1) }
    } else {
        // SAFETY: Forwarding original host arguments to the trampoline.
        unsafe { orig(sret, roles_ptr, roles_len, limit, width, expanded) }
    }
}

/// GPUI `SharedString::Static(&'static str)` wire layout (24 bytes on ARM64 & Win64 PE).
#[repr(C, align(8))]
struct RawSharedString {
    tag: u64,
    ptr: *const u8,
    len: usize,
}

const SHARED_STRING_STATIC_TAG: u64 = 0x18;

/// Detour for `i18n::translate_static(sret, key_ptr, key_len, hash, fallback) -> sret`.
/// Intercepts loading quote i18n keys and writes a zero-allocation `SharedString::Static`.
pub(super) unsafe extern "C" fn detour_translate_i18n(
    sret: *mut u8,
    key_ptr: *const u8,
    key_len: usize,
    hash: u64,
    fallback: *const c_void,
) -> *mut u8 {
    let tramp = ORIG_TRANSLATE_I18N.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    if ACTIVE_LOADING_QUOTES.load(Ordering::Relaxed)
        && !sret.is_null()
        && !key_ptr.is_null()
        && (13..=64).contains(&key_len)
    {
        let replacement = panic::catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: `key_ptr`/`key_len` is a valid non-null bounded i18n key slice from Discord.
            let raw = unsafe { std::slice::from_raw_parts(key_ptr, key_len) };
            let key = std::str::from_utf8(raw).ok()?;
            if crate::plugins::ui_rendering_a::is_loading_quote_i18n_key(key) {
                crate::plugins::ui_rendering_a::active_loading_quote()
            } else {
                None
            }
        }))
        .ok()
        .flatten();

        if let Some(quote) = replacement {
            let out = RawSharedString {
                tag: SHARED_STRING_STATIC_TAG,
                ptr: quote.as_ptr(),
                len: quote.len(),
            };
            // SAFETY: `sret` is a non-null caller-allocated `SharedString` out-slot; `quote` is `'static`.
            unsafe {
                sret.cast::<RawSharedString>().write_unaligned(out);
            }
            return sret;
        }
    }
    // SAFETY: `ORIG_TRANSLATE_I18N` was published by `attach_sret_into` for `translate_static`.
    let orig: unsafe extern "C" fn(*mut u8, *const u8, usize, u64, *const c_void) -> *mut u8 =
        unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(sret, key_ptr, key_len, hash, fallback) }
}

#[repr(C, align(8))]
struct RawMosaicCol {
    indices_cap: usize,
    indices_ptr: *mut usize,
    indices_len: usize,
    width: f32,
    _pad: u32,
}

#[repr(C, align(8))]
struct RawMosaicRow {
    cols_cap: usize,
    cols_ptr: *mut RawMosaicCol,
    cols_len: usize,
    height: f32,
    kind: u8,
    _pad: [u8; 3],
}

#[repr(C, align(8))]
pub(super) struct RawVecMosaicRow {
    cap: usize,
    ptr: *mut RawMosaicRow,
    len: usize,
}

/// The `cols` vector of a [`RawMosaicRow`]. Columns are 0x20 bytes with align 8 like rows, so
/// Discord's shared `RawVec::grow_one` for that layout grows both.
#[repr(C, align(8))]
struct RawVecMosaicCol {
    cap: usize,
    ptr: *mut RawMosaicCol,
    len: usize,
}

/// Tallest row `NoMosaic` gives a picture: the height Discord allows a lone picture.
const NO_MOSAIC_MAX_ROW_HEIGHT: f32 = 350.0;

/// Row height and picture width for one item of `ratio` (width / height) in a row of `max_width`.
/// The picture box keeps the picture's shape, so Discord's Cover fit of the tile crops nothing.
fn no_mosaic_item_size(ratio: f32, max_width: f32) -> Option<(f32, f32)> {
    if !ratio.is_finite() || ratio <= 0.0 {
        return None;
    }
    let height = (max_width / ratio).min(NO_MOSAIC_MAX_ROW_HEIGHT);
    Some((height, (height * ratio).min(max_width)))
}

/// Width of the empty column after a picture narrower than the row, so its box keeps its shape.
fn no_mosaic_spacer_width(max_width: f32, width: f32) -> Option<f32> {
    let rest = max_width - width;
    (rest >= 1.0).then_some(rest)
}

#[repr(C, align(8))]
struct RawRatioSlice {
    ptr: *const f32,
    len: usize,
}

#[repr(C, align(8))]
struct RawSingleRowCtx {
    max_width: *const f32,
    slice: *const RawRatioSlice,
}

/// Detour for `compute_mosaic_layout(sret, ratios_ptr, ratios_len, max_width_f32) -> sret`.
/// When `NoMosaic` is active with >1 media items, builds one row per item with Discord's own
/// `build_single_item_row`, sized by [`no_mosaic_item_size`]. A narrower picture gets a second,
/// empty column for the rest of the row. All memory comes from Discord's allocator through its
/// own `RawVec::grow_one`, so Discord frees it as usual.
pub(super) unsafe extern "C" fn detour_compute_mosaic_layout(
    sret: *mut RawVecMosaicRow,
    ratios_ptr: *const f32,
    ratios_len: usize,
    max_width: f32,
) -> *mut RawVecMosaicRow {
    let tramp = ORIG_MOSAIC_LAYOUT.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    // SAFETY: `ORIG_MOSAIC_LAYOUT` was published by `attach_sret_into` for `compute_mosaic_layout`.
    let orig: unsafe extern "C" fn(
        *mut RawVecMosaicRow,
        *const f32,
        usize,
        f32,
    ) -> *mut RawVecMosaicRow = unsafe { std::mem::transmute(tramp) };

    if !ACTIVE_NO_MOSAIC.load(Ordering::Relaxed)
        || sret.is_null()
        || ratios_ptr.is_null()
        || !(2..=64).contains(&ratios_len)
        || !max_width.is_finite()
        || max_width <= 0.0
    {
        // SAFETY: Forwarding original host arguments to the trampoline.
        return unsafe { orig(sret, ratios_ptr, ratios_len, max_width) };
    }

    let single_row_addr = MOSAIC_SINGLE_ROW_FN.load(Ordering::Acquire);
    let row_grow_addr = MOSAIC_ROW_GROW_FN.load(Ordering::Acquire);
    let has_alloc = DISCORD_ALLOC_FN.load(Ordering::Acquire) != 0;
    if row_grow_addr == 0 || (single_row_addr == 0 && !has_alloc) {
        // SAFETY: Forwarding original host arguments to the trampoline.
        return unsafe { orig(sret, ratios_ptr, ratios_len, max_width) };
    }

    type SingleRowFn =
        unsafe extern "C" fn(*mut RawMosaicRow, *const RawSingleRowCtx) -> *mut RawMosaicRow;
    type RowGrowFn = unsafe extern "C" fn(*mut RawVecMosaicRow);
    type ColGrowFn = unsafe extern "C" fn(*mut RawVecMosaicCol);
    // SAFETY: Both helper addresses were validated by `locate_mosaic_hooks` and wrapped for sret/C ABI.
    // The grow helper only depends on the 0x20-byte, align-8 element layout that columns share.
    let (row_vec_grow, col_vec_grow) = unsafe {
        (
            std::mem::transmute::<usize, RowGrowFn>(row_grow_addr),
            std::mem::transmute::<usize, ColGrowFn>(row_grow_addr),
        )
    };

    let mut out = RawVecMosaicRow {
        cap: 0,
        ptr: std::ptr::NonNull::<RawMosaicRow>::dangling().as_ptr(),
        len: 0,
    };

    for i in 0..ratios_len {
        let mut row_val = if single_row_addr != 0 {
            let slice = RawRatioSlice {
                // SAFETY: `i < ratios_len` within the caller-owned `ratios` slice.
                ptr: unsafe { ratios_ptr.add(i) },
                len: 1,
            };
            let ctx = RawSingleRowCtx {
                max_width: &raw const max_width,
                slice: &raw const slice,
            };
            let mut row = std::mem::MaybeUninit::<RawMosaicRow>::zeroed();
            // SAFETY: Calling Discord's own `build_single_item_row` so allocations belong to Discord.
            unsafe {
                let build_single_row: SingleRowFn = std::mem::transmute(single_row_addr);
                build_single_row(row.as_mut_ptr(), &raw const ctx);
                row.assume_init()
            }
        } else {
            // `2.0.101686+`: `build_single_item_row` was inlined; allocate the 1-item row via
            // Discord's `__rust_alloc` so Discord frees it cleanly on drop.
            let Some(idx_raw) = discord_alloc(std::mem::size_of::<usize>(), std::mem::align_of::<usize>()) else {
                continue;
            };
            let Some(col_raw) = discord_alloc(std::mem::size_of::<RawMosaicCol>(), std::mem::align_of::<RawMosaicCol>()) else {
                // SAFETY: release `idx_raw` on partial allocation failure.
                unsafe { discord_dealloc(idx_raw, std::mem::size_of::<usize>(), std::mem::align_of::<usize>()) };
                continue;
            };
            let indices_ptr = idx_raw.cast::<usize>();
            let cols_ptr = col_raw.cast::<RawMosaicCol>();
            // SAFETY: Both pointers are fresh Discord heap allocations with exact layout.
            unsafe {
                indices_ptr.write(i);
                cols_ptr.write(RawMosaicCol {
                    indices_cap: 1,
                    indices_ptr,
                    indices_len: 1,
                    width: max_width,
                    _pad: 0,
                });
            }
            RawMosaicRow {
                cols_cap: 1,
                cols_ptr,
                cols_len: 1,
                height: max_width.min(NO_MOSAIC_MAX_ROW_HEIGHT),
                kind: 0,
                _pad: [0; 3],
            }
        };
        // SAFETY: `row_val` owns Discord-allocated vectors; `row_vec_grow`/`col_vec_grow` use Discord's allocator.
        unsafe {
            if !row_val.cols_ptr.is_null() && row_val.cols_len == 1 {
                let col = &mut *row_val.cols_ptr;
                // Fix single-item column index `0 -> i` so Discord renders each attachment in
                // order.
                if !col.indices_ptr.is_null() && col.indices_len == 1 {
                    *col.indices_ptr = i;
                }
                if let Some((height, width)) = no_mosaic_item_size(*ratios_ptr.add(i), max_width) {
                    row_val.height = height;
                    col.width = width;
                    if let Some(spacer) = no_mosaic_spacer_width(max_width, width) {
                        let mut cols = RawVecMosaicCol {
                            cap: row_val.cols_cap,
                            ptr: row_val.cols_ptr,
                            len: row_val.cols_len,
                        };
                        if cols.len == cols.cap {
                            col_vec_grow(&raw mut cols);
                        }
                        cols.ptr.add(cols.len).write(RawMosaicCol {
                            indices_cap: 0,
                            indices_ptr: std::ptr::NonNull::<usize>::dangling().as_ptr(),
                            indices_len: 0,
                            width: spacer,
                            _pad: 0,
                        });
                        row_val.cols_cap = cols.cap;
                        row_val.cols_ptr = cols.ptr;
                        row_val.cols_len = cols.len + 1;
                    }
                }
            }
            if out.len == out.cap {
                row_vec_grow(&raw mut out);
            }
            out.ptr.add(out.len).write(row_val);
            out.len += 1;
        }
    }

    // SAFETY: `sret` is a non-null caller-allocated `Vec<MosaicRow>` out-slot.
    unsafe {
        sret.write_unaligned(out);
    }
    sret
}

#[cfg(test)]
mod wave2_tests {
    use super::*;

    #[test]
    fn wave2_ffi_struct_layouts_match_discord_abi() {
        assert_eq!(std::mem::size_of::<RawSharedString>(), 24);
        assert_eq!(std::mem::offset_of!(RawSharedString, tag), 0x00);
        assert_eq!(std::mem::offset_of!(RawSharedString, ptr), 0x08);
        assert_eq!(std::mem::offset_of!(RawSharedString, len), 0x10);

        assert_eq!(std::mem::size_of::<RawMosaicCol>(), 0x20);
        assert_eq!(std::mem::offset_of!(RawMosaicCol, indices_ptr), 0x08);
        assert_eq!(std::mem::offset_of!(RawMosaicCol, indices_len), 0x10);
        assert_eq!(std::mem::offset_of!(RawMosaicCol, width), 0x18);

        assert_eq!(std::mem::size_of::<RawMosaicRow>(), 0x20);
        assert_eq!(std::mem::offset_of!(RawMosaicRow, cols_ptr), 0x08);
        assert_eq!(std::mem::offset_of!(RawMosaicRow, cols_len), 0x10);
        assert_eq!(std::mem::offset_of!(RawMosaicRow, height), 0x18);
        assert_eq!(std::mem::offset_of!(RawMosaicRow, kind), 0x1c);

        assert_eq!(std::mem::size_of::<RawVecMosaicRow>(), 24);
        assert_eq!(std::mem::size_of::<RawVecMosaicCol>(), 24);
        assert_eq!(std::mem::offset_of!(RawMosaicRow, cols_cap), 0x00);
        assert_eq!(std::mem::size_of::<RawSingleRowCtx>(), 16);
    }

    #[test]
    fn no_mosaic_rows_keep_the_shape_of_each_picture() {
        // Landscape fills the width with the exact height, nothing is cut.
        assert_eq!(no_mosaic_item_size(4.0, 550.0), Some((137.5, 550.0)));
        // Square and portrait get the lone-picture height and a narrower box of the same shape.
        assert_eq!(no_mosaic_item_size(1.0, 550.0), Some((350.0, 350.0)));
        let (h, w) = no_mosaic_item_size(0.75, 550.0).unwrap();
        assert_eq!(h, NO_MOSAIC_MAX_ROW_HEIGHT);
        assert!((w / h - 0.75).abs() < 1e-6);
        // A picture just wider than the cap ratio still fits the row.
        let (h, w) = no_mosaic_item_size(1.6, 550.0).unwrap();
        assert!(h <= NO_MOSAIC_MAX_ROW_HEIGHT && w <= 550.0 && (w / h - 1.6).abs() < 1e-5);
        // A narrower picture gets an empty column for the rest of the row, a full-width one none.
        assert_eq!(no_mosaic_spacer_width(550.0, 350.0), Some(200.0));
        assert_eq!(no_mosaic_spacer_width(550.0, 550.0), None);
        assert_eq!(no_mosaic_spacer_width(550.0, 549.5), None);
        // Unknown ratios keep Discord's own row.
        assert_eq!(no_mosaic_item_size(0.0, 550.0), None);
        assert_eq!(no_mosaic_item_size(f32::NAN, 550.0), None);
        assert_eq!(no_mosaic_item_size(f32::INFINITY, 550.0), None);
    }

    #[test]
    fn loading_quote_key_matcher_accepts_tips_and_skips_heading() {
        use crate::plugins::ui_rendering_a::is_loading_quote_i18n_key;

        let _theme_guard = crate::plugins::api::THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        assert!(is_loading_quote_i18n_key(
            "POLLS_MARKETING_EASTER_EGG_LOADING_LINE"
        ));
        assert!(is_loading_quote_i18n_key("LOADING_TIP_12"));
        assert!(is_loading_quote_i18n_key("LOADING_LINE_6"));
        assert!(is_loading_quote_i18n_key("ACCESSIBILITY_LOADING_TIP_1"));
        assert!(is_loading_quote_i18n_key("LOADING_KEYBIND_TIP_3"));

        assert!(!is_loading_quote_i18n_key("LOADING_DID_YOU_KNOW"));
        assert!(!is_loading_quote_i18n_key("LANGUAGE_AND_TIME"));
        assert!(!is_loading_quote_i18n_key("MESSAGE_REQUESTS"));
    }
}
