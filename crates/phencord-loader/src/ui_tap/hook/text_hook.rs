use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;

use crate::ui_tap::raw::IdPath;
use crate::ui_tap::text::{TextContext, UiText};
use crate::ui_tap::{ACTIVE, SYMS};
use super::{frames, table, ORIG_TEXT_MODEL, STACK};

/// Text model builder `(model, &layout, &mut text, &mut runs, window)`.
type TextModelFn =
    unsafe extern "C-unwind" fn(*mut u8, *const c_void, *mut u8, *mut c_void, *mut c_void) -> usize;

pub(in crate::ui_tap) unsafe extern "C-unwind" fn text_model_detour(
    model: *mut u8,
    layout: *const c_void,
    text: *mut u8,
    runs: *mut c_void,
    window: *mut c_void,
) -> usize {
    // SAFETY: `ORIG_TEXT_MODEL` holds the trampoline, published before the hook went live.
    let orig: TextModelFn = unsafe { std::mem::transmute(ORIG_TEXT_MODEL.load(Ordering::Acquire)) };
    // SAFETY: unchanged call of the original.
    let ret = unsafe { orig(model, layout, text, runs, window) };
    if ACTIVE.load(Ordering::Relaxed) && !model.is_null() {
        // SAFETY: the original just built `model`; nothing else uses it before this returns.
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe { after_text(model) }));
    }
    ret
}

/// Enclosing `Div`s for a text being laid out, its id path, and the layout context captured from
/// the top frame (advancing its direct text count once per text).
pub(super) fn text_ancestors() -> (Vec<*mut u8>, Option<IdPath>, TextContext) {
    STACK.with_borrow_mut(|s| {
        let ctx = frames::next_text_context(s);
        (
            s.iter().rev().map(|f| f.inter).collect(),
            s.iter().rev().find_map(|f| f.path),
            ctx,
        )
    })
}

unsafe fn after_text(model: *mut u8) {
    let mask = STACK.with_borrow(|s| s.last().map_or(0, |f| f.meta.scopes));
    if mask == 0 {
        return;
    }
    let (Some(syms), Some(table)) = (SYMS.get(), table()) else {
        return;
    };
    let (ancestors, path, text_ctx) = text_ancestors();
    for (slot, plugin) in table.plugins.iter().enumerate() {
        if slot >= u64::BITS as usize || mask & (1 << slot) == 0 {
            continue;
        }
        // SAFETY: `model` is the text model the original just built, owned by Discord's caller
        // and not used by anybody else until this detour returns.
        let mut text = unsafe { UiText::new(model, syms, &ancestors, path, text_ctx) };
        let result = catch_unwind(AssertUnwindSafe(|| {
            crate::plugins::call_on_ui_text(plugin.index, &mut text, &table.config);
        }));
        if result.is_err() {
            log::warn!("ui_tap: plugin #{} panicked in on_ui_text", plugin.index);
        }
    }
}
