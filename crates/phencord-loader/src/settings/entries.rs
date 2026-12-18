//! Sidebar entries for the Phencord category and the click callbacks that open its pages.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::Ordering;

use crate::gpui::{self, RcFnVtbl, Scratch, SharedString, Tab};

use super::lifecycle::{notify_app, refresh_window};
use super::{Heading, PushFn, Rows, MAX_CLOSURE, MAX_ENTRY, OPEN, PENDING, SECTION_KEY, SECTION_TEXT};

pub(super) fn build_phencord_entries(rows: &Rows) -> Vec<Scratch<MAX_ENTRY>> {
    let mut out = Vec::with_capacity(8);
    if let Some(group) = &rows.group {
        let mut entry = Scratch::<MAX_ENTRY>::zeroed();
        let heading = Heading {
            kind: group.kind,
            key: SECTION_KEY.as_ptr().cast(),
            key_len: SECTION_KEY.count_bytes(),
            text: SECTION_TEXT.as_ptr().cast(),
            text_len: SECTION_TEXT.count_bytes(),
            hash: 0x5048_454e_434f_5244,
        };
        // SAFETY: `group.heading` initializes `entry` via sret.
        unsafe { (group.heading)(entry.as_mut_ptr(), &raw const heading) };
        out.push(entry);

        for ((tab, icon), click) in Tab::ALL.into_iter().zip(group.icons).zip(&group.clicks) {
            out.push(build_row(rows, tab, icon, click));
        }

        let mut sep = Scratch::<MAX_ENTRY>::zeroed();
        sep.put(0, group.separator);
        out.push(sep);
    } else {
        out.push(build_row(rows, Tab::General, rows.icon, &rows.click));
    }
    out
}

pub(super) fn push_phencord_entries(push: PushFn, list: *mut c_void, rows: &Rows) {
    for mut entry in build_phencord_entries(rows) {
        // SAFETY: `entry` was initialized by `build_phencord_entries` and `push` moves it into `list`.
        unsafe { push(list, entry.as_mut_ptr()) };
    }
}

fn build_row(rows: &Rows, tab: Tab, icon: u16, click: &RcFnVtbl) -> Scratch<MAX_ENTRY> {
    let id = tab.id();
    let mut entry = Scratch::<MAX_ENTRY>::zeroed();
    let closure = Scratch::<MAX_CLOSURE>::zeroed();
    let label = SharedString::from_static(tab.sidebar_label());
    let selected =
        OPEN.load(Ordering::Acquire) && (rows.group.is_none() || gpui::selected_tab() == tab);
    // SAFETY: `rows.row` initializes `entry` via sret, and `click_offset` patches the static vtable.
    unsafe {
        (rows.row)(
            entry.as_mut_ptr(),
            id.as_ptr(),
            id.len(),
            &raw const label,
            icon,
            selected,
            false,
            closure.as_ptr(),
        );
        entry.put(rows.click_offset, ptr::from_ref(click));
    }
    entry
}

/// Sidebar row click closure (`Rc<dyn Fn(&mut Window, &mut App)>` - 3 args: self, window, app).
pub(super) unsafe extern "C" fn page_clicked<const PAGE: usize>(
    _self: *const u64,
    window: *mut c_void,
    app: *mut c_void,
) {
    let _ = std::panic::catch_unwind(|| {
        gpui::select_tab(Tab::ALL[PAGE]);
        PENDING.store(true, Ordering::Release);
        OPEN.store(true, Ordering::Release);
        notify_app(app);
        refresh_window(window);
    });
}

pub(super) unsafe extern "C" fn entry_clicked(
    _self: *const u64,
    window: *mut c_void,
    app: *mut c_void,
) {
    let _ = std::panic::catch_unwind(|| {
        crate::native_input::blur();
        PENDING.store(true, Ordering::Release);
        OPEN.store(true, Ordering::Release);
        notify_app(app);
        refresh_window(window);
    });
}
