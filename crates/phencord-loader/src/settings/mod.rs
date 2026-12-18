//! Native Discord Phoenix User Settings integration.
//!
//! Adds a Vencord-style **Phencord Settings** category with 6 native sidebar rows
//! (`Phencord`, `Plugins`, `Themes`, `Updater`, `Cloud`, `Backup & Restore`) right after
//! Experience, renders native GPUI controls in `host::section`, sets native pane
//! header titles, and lowers `is_page_visible` so page 24 (`Phoenix`) stays visible.

mod detours;
mod entries;
mod install;
mod lifecycle;
mod placement;
mod splice;
mod visibility;

use std::cell::{Cell, RefCell};
use std::ffi::{c_void, CStr};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicUsize};
use std::sync::OnceLock;

use crate::gpui::{RawAnyElement, RcFnVtbl, SharedString};

pub use install::install;
#[cfg(all(test, target_os = "windows"))]
pub(crate) use lifecycle::is_host_window_alive;
#[cfg(test)]
pub(crate) use lifecycle::set_open_for_tests;
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(unused_imports))]
pub use lifecycle::refresh_cached_ui;
pub use lifecycle::{has_overlay_hook, is_open, notify_app, refresh_host_window, refresh_window};
pub(crate) use placement::set_location;
pub(crate) use visibility::{ensure_is_page_visible_hook, phoenix_page};

pub(super) const NO_PAGE: u8 = 0xff;
pub(super) const UNTITLED: u16 = u16::MAX;
pub(super) const MAX_ENTRY: usize = 0x200;
pub(super) const MAX_CLOSURE: usize = 0x40;

pub(super) const SECTION_KEY: &CStr = c"PHENCORD_SETTINGS_SECTION";
pub(super) const SECTION_TEXT: &CStr = c"Phencord Settings";

#[cfg(not(target_os = "linux"))]
pub(super) type RenderFn = unsafe extern "C" fn(
    sret: *mut RawAnyElement,
    host_state: *mut c_void,
    host_data: *mut c_void,
    host_vtable: *const c_void,
    window: *mut c_void,
    cx: *mut c_void,
) -> *mut RawAnyElement;

#[cfg(target_os = "linux")]
#[repr(C)]
pub(super) struct SectionArgs {
    pub(super) host_state: *mut c_void,
    pub(super) host_data: *mut c_void,
    pub(super) host_vtable: *const c_void,
    pub(super) window: *mut c_void,
    pub(super) cx: *mut c_void,
}

#[cfg(target_os = "linux")]
pub(super) type RenderFn = unsafe extern "C" fn(
    sret: *mut RawAnyElement,
    section: u32,
    args: *const SectionArgs,
) -> *mut RawAnyElement;

pub(super) type SidebarFn = unsafe extern "C" fn(
    sret: *mut RawAnyElement,
    host_state: *mut c_void,
    host_data: *mut c_void,
    window: *mut c_void,
    cx: *mut c_void,
) -> *mut RawAnyElement;

#[repr(C)]
pub(super) struct RawVecAnyElement {
    cap: usize,
    ptr: *mut RawAnyElement,
    pub(super) len: usize,
}

pub(super) type OverlayRenderFn = unsafe extern "C" fn(
    sret: *mut RawVecAnyElement,
    self_ptr: *mut c_void,
    viewport: *const c_void,
    layer_mask: u32,
    window: *mut c_void,
    cx: *mut c_void,
) -> *mut RawVecAnyElement;

#[repr(C)]
pub(super) struct RawDeferred {
    pub(super) child: RawAnyElement,
    pub(super) priority: usize,
}

/// Standard Discord Layer 1 modal priority (`0x0800_0400`): strictly above User Settings'
/// Layer 0 overlay (`0x0000_0400`) and strictly below Layer 2 Popovers (`0x1000_0400`),
/// Layer 3 Tooltips (`0x1000_0800`), and Layer 4 WindowToasts (`0x2000_0000`).
pub(super) const MODAL_DEFERRED_PRIORITY: usize = 0x0800_0400;

pub(super) type VecPushAnyFn =
    unsafe extern "C" fn(vec: *mut RawVecAnyElement, elem: *mut RawAnyElement);
pub(super) type DeferredIntoAnyFn =
    unsafe extern "C" fn(sret: *mut RawAnyElement, deferred: *mut RawDeferred) -> *mut RawAnyElement;
pub(super) type WithLayerPriorityFn = unsafe extern "C" fn(
    sret: *mut RawAnyElement,
    priority: usize,
    child: *mut RawAnyElement,
) -> *mut RawAnyElement;
pub(super) type MarkModalLayerFn = unsafe extern "C" fn(
    sret: *mut RawAnyElement,
    is_modal: u8,
    child: *mut RawAnyElement,
) -> *mut RawAnyElement;

pub(super) type WindowSetDirtyFn = unsafe extern "C" fn(inv: *mut c_void, dirty: u8);

pub(super) struct WindowRefresh {
    pub(super) set_dirty: WindowSetDirtyFn,
    pub(super) invalidator_off: usize,
    pub(super) refreshing_off: usize,
}

pub(super) type PushFn = unsafe extern "C" fn(list: *mut c_void, entry: *mut u8);
pub(super) type PageChangedFn = unsafe extern "C" fn(state: *mut c_void, cx: *mut c_void) -> usize;
pub(super) type SetterFn = unsafe extern "C" fn(state: *mut c_void, page: u8, cx: *mut c_void);
pub(super) type SelectFn = unsafe extern "C" fn(*mut c_void, usize, *mut c_void, usize) -> usize;
pub(super) type SelectedFn = unsafe extern "C" fn(page: u8) -> u8;
pub(super) type AppNotifyFn = unsafe extern "C" fn(app: *mut c_void, generation: u32, idx: u32);

pub(super) type RowFn = unsafe extern "C" fn(
    out: *mut u8,
    id: *const u8,
    id_len: usize,
    label: *const SharedString,
    icon: u16,
    selected: bool,
    danger: bool,
    closure: *const u8,
) -> *mut u8;

#[repr(C)]
pub(super) struct Heading {
    pub(super) kind: usize,
    pub(super) key: *const u8,
    pub(super) key_len: usize,
    pub(super) text: *const u8,
    pub(super) text_len: usize,
    pub(super) hash: u64,
}

pub(super) type HeadingFn = unsafe extern "C" fn(*mut u8, *const Heading) -> *mut u8;

#[repr(C)]
pub(super) struct Untranslated {
    pub(super) text: *const u8,
    pub(super) len: usize,
    pub(super) one: usize,
    pub(super) zero: usize,
}

pub(super) type PageNameFn = unsafe extern "C" fn(*mut c_void, u8) -> *mut c_void;
pub(super) type TranslateFn = unsafe extern "C" fn(
    *mut c_void,
    *const u8,
    usize,
    u64,
    *const Untranslated,
) -> *mut c_void;
pub(super) type TitleHelperFn =
    unsafe extern "C" fn(*mut c_void, usize, usize, usize, usize) -> *mut c_void;

pub(super) struct Group {
    pub(super) heading: HeadingFn,
    pub(super) kind: usize,
    pub(super) separator: u32,
    pub(super) icons: [u16; 6],
    pub(super) clicks: [RcFnVtbl; 6],
}

pub(super) struct Rows {
    pub(super) row: RowFn,
    pub(super) click_vtable: usize,
    pub(super) click_offset: usize,
    pub(super) icon: u16,
    pub(super) click: RcFnVtbl,
    pub(super) group: Option<Group>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Entry,
    TakeOver,
}

pub(super) static MODE: OnceLock<Mode> = OnceLock::new();
pub(super) static OPEN: AtomicBool = AtomicBool::new(false);
pub(super) static PENDING: AtomicBool = AtomicBool::new(false);
pub(super) static UNSELECT: AtomicBool = AtomicBool::new(false);
pub(super) static PAGE_OFFSET: AtomicUsize = AtomicUsize::new(0);
pub(super) static TITLE_PAGE: AtomicU16 = AtomicU16::new(UNTITLED);

/// Captured `EntityId { generation, idx }`, `*mut gpui::App`, and `*mut gpui::Window`.
pub(super) static SETTINGS_ENTITY_GEN: AtomicU32 = AtomicU32::new(0);
pub(super) static SETTINGS_ENTITY_IDX: AtomicU32 = AtomicU32::new(u32::MAX);
pub(super) static SETTINGS_APP_PTR: AtomicUsize = AtomicUsize::new(0);
pub(super) static SETTINGS_WINDOW_PTR: AtomicUsize = AtomicUsize::new(0);
pub(super) static APP_NOTIFY: OnceLock<AppNotifyFn> = OnceLock::new();
pub(super) static WINDOW_REFRESH: OnceLock<WindowRefresh> = OnceLock::new();

// Trampoline slots published atomically (`Ordering::Release`) via `InlineHook::attach*_into`
// strictly before overwriting target function prologues.
pub(super) static ORIG_SECTION: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_SIDEBAR: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_OVERLAY: AtomicUsize = AtomicUsize::new(0);
pub(super) static OVERLAY_VEC_PUSH: OnceLock<VecPushAnyFn> = OnceLock::new();
pub(in crate::settings) static OVERLAY_GROW_ONE: OnceLock<splice::OverlayGrowOneFn> = OnceLock::new();
pub(super) static OVERLAY_DEFERRED_INTO_ANY: OnceLock<DeferredIntoAnyFn> = OnceLock::new();
pub(super) static OVERLAY_WITH_LAYER_PRIORITY: OnceLock<WithLayerPriorityFn> = OnceLock::new();
pub(super) static OVERLAY_MARK_MODAL: OnceLock<MarkModalLayerFn> = OnceLock::new();
pub(super) static ORIG_PUSH: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_SIDEBAR_ENTRIES: AtomicUsize = AtomicUsize::new(0);
pub(in crate::settings) static ENTRY_GROW_ONE: OnceLock<splice::EntryGrowOneFn> = OnceLock::new();
pub(super) static ENTRY_SIZE: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_HEADING: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_SELECTED: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_PAGE_CHANGED: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_SELECT: AtomicUsize = AtomicUsize::new(0);
pub(super) static SETTER: OnceLock<SetterFn> = OnceLock::new();
pub(super) static ROWS: OnceLock<Rows> = OnceLock::new();
pub(super) static ORIG_PAGE_NAME: AtomicUsize = AtomicUsize::new(0);
pub(super) static TITLE_TRANSLATE: OnceLock<TranslateFn> = OnceLock::new();
pub(super) static ORIG_TITLE_HELPER: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    pub(super) static HEADING_PASS: RefCell<placement::Pass> = RefCell::new(placement::Pass::default());
    pub(super) static NEXT_CATEGORY: Cell<*mut u8> = const { Cell::new(ptr::null_mut()) };
    pub(super) static IN_SIDEBAR: Cell<bool> = const { Cell::new(false) };
    pub(super) static NEXT_CATEGORY_LABEL: RefCell<String> = const { RefCell::new(String::new()) };
    pub(super) static SELECTING: Cell<bool> = const { Cell::new(false) };
}
