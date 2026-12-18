//! Attaches click, right-click, mouse-down, and mouse-up listeners directly onto existing GPUI
//! `Interactivity` listener vectors using Discord's own allocator and static Rust fat-pointer
//! vtables so Discord drops and frees them cleanly without leaks or UAF.

use std::ffi::c_void;
use std::mem::{align_of, size_of};
use std::panic::catch_unwind;

use crate::plugins::api::{
    MouseButton, UiAction, UiMouseAction, MOD_ALT, MOD_CTRL, MOD_PLATFORM, MOD_SHIFT,
};

use super::alloc::{self, rc_box_layout};
use super::{raw, TapSyms, SYMS};

mod vec;
pub(super) use vec::strip_icon_interactivity;
#[cfg(test)]
use vec::{read_vec, FAT_PTR_ALIGN, FAT_PTR_SIZE};
use vec::{has_click_entry, has_mouse_entry, push_fat_ptr};

/// `ClickEvent` (`0x30` B): `up` @0, `down` @0x18; byte `+0x2E == 2` is `ClickEvent::Keyboard`.
const CLICK_EV_DOWN_OFF: usize = 0x18;
const CLICK_EV_KIND_OFF: usize = 0x2e;
const CLICK_EV_KEYBOARD_TAG: u8 = 2;

/// `MouseDownEvent` / `MouseUpEvent` (`0x18` B) field offsets.
const MOUSE_EV_POSITION_OFF: usize = 0x00;
const MOUSE_EV_CLICKS_OFF: usize = 0x08;
const MOUSE_EV_BUTTON_OFF: usize = 0x10;
const MOUSE_EV_CTRL_OFF: usize = 0x11;
const MOUSE_EV_ALT_OFF: usize = 0x12;
const MOUSE_EV_SHIFT_OFF: usize = 0x13;
const MOUSE_EV_PLATFORM_OFF: usize = 0x14;

/// `Hitbox` (`0x30` B) field offsets: `id` @0, `bounds` @8 and `content_mask` @0x18, both
/// `Bounds<Pixels>` as `x, y, width, height` floats.
const HITBOX_BOUNDS_OFF: usize = 0x08;
const HITBOX_MASK_OFF: usize = 0x18;

/// Sentinel for "no filter" on `filter_button` or `modifiers`.
const NO_FILTER: u8 = 0xff;

/// `Hitbox::is_hovered(&self, window: &Window) -> bool` ABI.
pub(super) type HitboxIsHoveredFn = unsafe extern "C" fn(*const c_void, *mut c_void) -> u8;

/// Payload stored inside an `RcBox` for `click_listeners` (`+0x2E8`) and `aux_click_listeners`
/// (`+0x300`). Plain `Copy` data with no Phencord-heap pointers so Discord frees the `RcBox`
/// safely after running `noop_drop`.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct ClickData {
    plugin: u32,
    key: u32,
    arg: u64,
    filter_button: u8,
    _pad: [u8; 7],
}

/// Payload stored inside a `Box` for `mouse_down_listeners` (`+0x198`) and `mouse_up_listeners`
/// (`+0x1B0`). Plain `Copy` data with no Phencord-heap pointers so Discord frees the `Box` cleanly.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct MouseData {
    plugin: u32,
    key: u32,
    arg: u64,
    button: u8,
    phase: u8,
    modifiers: u8,
    stop_propagation: u8,
    by_bounds: u8,
    _pad: [u8; 3],
}

const CLICK_RC_OFFSET: usize = rc_box_layout::<ClickData>().2;

/// Non-null no-op `drop_in_place` entry for plain `Copy` listener payloads.
unsafe extern "C" fn noop_drop(_ptr: *mut c_void) {}

#[repr(C)]
struct ListenerVtbl {
    drop_in_place: unsafe extern "C" fn(*mut c_void),
    size: usize,
    align: usize,
    call_once: *const c_void,
    call_mut: *const c_void,
    call: *const c_void,
}

// SAFETY: `ListenerVtbl` holds only immutable function pointers and layout constants.
unsafe impl Sync for ListenerVtbl {}

static CLICK_LISTENER_VTBL: ListenerVtbl = ListenerVtbl {
    drop_in_place: noop_drop,
    size: size_of::<ClickData>(),
    align: align_of::<ClickData>(),
    call_once: click_trampoline as *const c_void,
    call_mut: click_trampoline as *const c_void,
    call: click_trampoline as *const c_void,
};

static MOUSE_LISTENER_VTBL: ListenerVtbl = ListenerVtbl {
    drop_in_place: noop_drop,
    size: size_of::<MouseData>(),
    align: align_of::<MouseData>(),
    call_once: mouse_trampoline as *const c_void,
    call_mut: mouse_trampoline as *const c_void,
    call: mouse_trampoline as *const c_void,
};

/// Decodes `(clicks, modifiers, button)` from a GPUI `MouseDownEvent` or `MouseUpEvent`.
///
/// # Safety
/// `event` must point to a readable `0x18`-byte GPUI mouse event.
unsafe fn decode_mouse_event(event: *const u8) -> (u8, u8, u8) {
    // SAFETY: per the contract, offsets `0x08..=0x14` lie within the `0x18`-byte mouse event.
    unsafe {
        let raw_clicks = event.add(MOUSE_EV_CLICKS_OFF).cast::<u64>().read_unaligned();
        let clicks = raw_clicks.min(u64::from(u8::MAX)) as u8;
        let button = *event.add(MOUSE_EV_BUTTON_OFF);
        let mut modifiers = 0u8;
        if *event.add(MOUSE_EV_CTRL_OFF) != 0 {
            modifiers |= MOD_CTRL;
        }
        if *event.add(MOUSE_EV_SHIFT_OFF) != 0 {
            modifiers |= MOD_SHIFT;
        }
        if *event.add(MOUSE_EV_ALT_OFF) != 0 {
            modifiers |= MOD_ALT;
        }
        if *event.add(MOUSE_EV_PLATFORM_OFF) != 0 {
            modifiers |= MOD_PLATFORM;
        }
        (clicks, modifiers, button)
    }
}

/// Decodes `(clicks, modifiers, optional_mouse_button)` from a GPUI `ClickEvent` (`0x30` B).
///
/// # Safety
/// `event` must be null or point to a readable `0x30`-byte GPUI `ClickEvent`.
pub(crate) unsafe fn decode_click_event(event: *const c_void) -> (u8, u8, Option<u8>) {
    if event.is_null() {
        return (1, 0, None);
    }
    let bytes = event.cast::<u8>();
    // SAFETY: per the contract, `bytes` points to a readable `0x30`-byte `ClickEvent`.
    unsafe {
        if *bytes.add(CLICK_EV_KIND_OFF) == CLICK_EV_KEYBOARD_TAG {
            return (1, 0, None);
        }
        let (clicks, modifiers, button) = decode_mouse_event(bytes.add(CLICK_EV_DOWN_OFF));
        (clicks, modifiers, Some(button))
    }
}

unsafe extern "C" fn click_trampoline(
    data: *const ClickData,
    event: *const c_void,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    if data.is_null() {
        return;
    }
    // SAFETY: Discord calls `vt+0x28` with `data` pointing to the `ClickData` inside the live
    // `RcBox`, and `event` is null or a live `ClickEvent`.
    let (d, clicks, modifiers, button) = unsafe {
        let d = data.read();
        let (clicks, modifiers, button) = decode_click_event(event);
        (d, clicks, modifiers, button)
    };
    if d.filter_button != NO_FILTER && button != Some(d.filter_button) {
        return;
    }
    let action = UiAction {
        key: d.key,
        arg: d.arg,
        clicks,
        modifiers,
    };
    let _ = catch_unwind(|| dispatch_action(d.plugin as usize, action));
}

unsafe extern "C" fn mouse_trampoline(
    data: *const MouseData,
    event: *const c_void,
    phase: u8,
    hitbox: *const c_void,
    window: *mut c_void,
    app: *mut c_void,
) {
    if data.is_null() || event.is_null() || hitbox.is_null() || window.is_null() {
        return;
    }
    // SAFETY: Discord calls `vt+0x28` with `data` pointing to the live `Box<MouseData>` and
    // `event` pointing to a live `MouseDownEvent` / `MouseUpEvent`.
    let (d, clicks, modifiers, button) = unsafe {
        let d = data.read();
        let (clicks, modifiers, button) = decode_mouse_event(event.cast());
        (d, clicks, modifiers, button)
    };
    if phase != d.phase || button != d.button {
        return;
    }
    if d.modifiers != NO_FILTER && modifiers != d.modifiers {
        return;
    }
    // SAFETY: `event`, `hitbox` and `window` are live GPUI references passed by Discord's mouse
    // dispatcher.
    let hit = unsafe {
        if d.by_bounds != 0 {
            pointer_in_hitbox(event.cast(), hitbox.cast())
        } else {
            is_hitbox_hovered(hitbox, window)
        }
    };
    if !hit {
        return;
    }
    if !is_plugin_active(d.plugin as usize) {
        return;
    }
    if d.stop_propagation != 0 && !app.is_null() {
        if let Some(off) = app_propagate_off() {
            // SAFETY: `app` is the live `&mut App` argument and `off` is the verified
            // `App::propagate_event` byte offset.
            unsafe { *app.cast::<u8>().add(off) = 0 };
        }
    }
    let action = UiAction {
        key: d.key,
        arg: d.arg,
        clicks,
        modifiers,
    };
    let _ = catch_unwind(|| dispatch_action(d.plugin as usize, action));
}

fn rect_contains(rect: [f32; 4], x: f32, y: f32) -> bool {
    rect.iter().all(|v| v.is_finite())
        && rect[2] > 0.0
        && rect[3] > 0.0
        && x >= rect[0]
        && y >= rect[1]
        && x < rect[0] + rect[2]
        && y < rect[1] + rect[3]
}

/// # Safety
/// `event` must point to a readable `0x18`-byte mouse event and `hitbox` to a readable `0x30`-byte
/// GPUI `Hitbox`.
unsafe fn pointer_in_hitbox(event: *const u8, hitbox: *const u8) -> bool {
    // SAFETY: per the contract, the position lies in the event and both rects in the hitbox.
    let (x, y, bounds, mask) = unsafe {
        let x = event.add(MOUSE_EV_POSITION_OFF).cast::<f32>().read_unaligned();
        let y = event.add(MOUSE_EV_POSITION_OFF + 4).cast::<f32>().read_unaligned();
        let rect = |off: usize| hitbox.add(off).cast::<[f32; 4]>().read_unaligned();
        (x, y, rect(HITBOX_BOUNDS_OFF), rect(HITBOX_MASK_OFF))
    };
    rect_contains(bounds, x, y) && rect_contains(mask, x, y)
}

unsafe fn is_hitbox_hovered(hitbox: *const c_void, window: *mut c_void) -> bool {
    #[cfg(test)]
    if let Some(hovered) = test_rt::try_hovered(hitbox, window) {
        return hovered;
    }
    let Some(f) = SYMS.get().and_then(|s| s.hitbox_is_hovered) else {
        return false;
    };
    // SAFETY: `f` is the verified `Hitbox::is_hovered` function; caller passes live refs.
    unsafe { f(hitbox, window) != 0 }
}

fn app_propagate_off() -> Option<usize> {
    #[cfg(test)]
    if let Some(off) = test_rt::try_propagate_off() {
        return off;
    }
    SYMS.get().and_then(|s| s.app_propagate_off)
}

fn is_plugin_active(plugin: usize) -> bool {
    #[cfg(test)]
    if let Some(active) = test_rt::try_is_active(plugin) {
        return active;
    }
    crate::plugins::is_ui_plugin_active(plugin)
}

fn dispatch_action(plugin: usize, action: UiAction) {
    #[cfg(test)]
    if test_rt::try_dispatch(plugin, action) {
        return;
    }
    crate::plugins::call_on_ui_action(plugin, action);
}

/// Attaches a click (`right_click == false`) or right-click (`right_click == true`) `Rc` listener
/// onto `inter`. Returns `false` if the element has no element id or listener offsets are missing.
///
/// # Safety
/// `inter` must be a live `Interactivity` of a `Div` not yet laid out; `syms` must match it.
pub(super) unsafe fn push_click(
    inter: *mut u8,
    syms: &TapSyms,
    plugin: usize,
    action: UiAction,
    right_click: bool,
) -> bool {
    let Some(vec_off) = (if right_click {
        syms.aux_click_vec_off
    } else {
        syms.click_vec_off
    }) else {
        return false;
    };
    let Ok(plugin_u32) = u32::try_from(plugin) else {
        return false;
    };
    // Discord discards click vectors on elements without an element id (`Stateful<Div>` required).
    // SAFETY: `inter` is a live `Interactivity` per the contract.
    if unsafe { raw::element_id(inter.add(syms.element_id_off)) }.is_none() {
        return false;
    }
    let payload = ClickData {
        plugin: plugin_u32,
        key: action.key,
        arg: action.arg,
        filter_button: if right_click {
            MouseButton::Right as u8
        } else {
            NO_FILTER
        },
        _pad: [0; 7],
    };
    let vtbl = (&raw const CLICK_LISTENER_VTBL) as usize;
    // SAFETY: `inter + vec_off` is a valid `Vec<Rc<dyn Fn>>` inside `inter`.
    let vec_ptr = unsafe { inter.add(vec_off) };
    // SAFETY: `vec_ptr` points to the live click listener `Vec` inside `inter`.
    if unsafe { has_click_entry(vec_ptr, vtbl, payload) } {
        return true;
    }
    let Some(rc) = alloc::rc_box(payload) else {
        return false;
    };
    // SAFETY: `vec_ptr` is a valid `Vec<[usize; 2]>` owned by `inter`; `rc` comes from Discord's
    // allocator and ownership transfers to `vec_ptr` on `true`.
    if unsafe { push_fat_ptr(vec_ptr, [rc as usize, vtbl]) } {
        true
    } else {
        let (size, align, _) = rc_box_layout::<ClickData>();
        // SAFETY: `rc` was just allocated with `(size, align)` and never exposed.
        unsafe { alloc::dealloc_bytes(rc, size, align) };
        false
    }
}

/// Attaches a raw mouse-down (`is_up == false`) or mouse-up (`is_up == true`) `Box` listener onto
/// `inter`. Works even on elements without an element id.
///
/// # Safety
/// `inter` must be a live `Interactivity` of a `Div` not yet laid out; `syms` must match it.
pub(super) unsafe fn push_mouse(
    inter: *mut u8,
    syms: &TapSyms,
    plugin: usize,
    action: UiMouseAction,
    is_up: bool,
) -> bool {
    let Some(vec_off) = (if is_up {
        syms.mouse_up_vec_off
    } else {
        syms.mouse_down_vec_off
    }) else {
        return false;
    };
    if syms.hitbox_is_hovered.is_none() {
        return false;
    }
    if action.stop_propagation && syms.app_propagate_off.is_none() {
        return false;
    }
    let Ok(plugin_u32) = u32::try_from(plugin) else {
        return false;
    };
    let payload = MouseData {
        plugin: plugin_u32,
        key: action.action.key,
        arg: action.action.arg,
        button: action.button as u8,
        phase: action.phase as u8,
        modifiers: action.modifiers.unwrap_or(NO_FILTER),
        stop_propagation: u8::from(action.stop_propagation),
        by_bounds: u8::from(action.by_bounds),
        _pad: [0; 3],
    };
    let vtbl = (&raw const MOUSE_LISTENER_VTBL) as usize;
    // SAFETY: `inter + vec_off` is a valid `Vec<Box<dyn Fn>>` inside `inter`.
    let vec_ptr = unsafe { inter.add(vec_off) };
    // SAFETY: `vec_ptr` points to the live mouse listener `Vec` inside `inter`.
    if unsafe { has_mouse_entry(vec_ptr, vtbl, payload) } {
        return true;
    }
    let Some(boxed) = alloc::box_value(payload) else {
        return false;
    };
    // SAFETY: `vec_ptr` is a valid `Vec<[usize; 2]>` owned by `inter`; `boxed` comes from
    // Discord's allocator and ownership transfers to `vec_ptr` on `true`.
    if unsafe { push_fat_ptr(vec_ptr, [boxed as usize, vtbl]) } {
        true
    } else {
        // SAFETY: `boxed` was just allocated with `(size_of, align_of)` and never exposed.
        unsafe { alloc::dealloc_bytes(boxed, size_of::<MouseData>(), align_of::<MouseData>()) };
        false
    }
}

#[cfg(test)]
mod test_rt;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod tests_bounds;
