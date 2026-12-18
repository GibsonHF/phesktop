//! Synchronous startup hook installation for User Settings, overlay, sidebar, and titles.

use std::ffi::c_void;
use std::sync::atomic::Ordering;

use phencord_hook::InlineHook;
use phencord_sigscan::{GpuiSigs, SettingsSigs};

use crate::gpui::{self, RcFnVtbl};

use super::detours::{
    heading_detour, overlay_detour, page_changed_detour, page_name_detour, push_detour,
    section_detour, select_detour, selected_detour, sidebar_detour, title_helper_detour,
};
use super::entries::{entry_clicked, page_clicked};
use super::splice::{sidebar_entries_detour, EntryGrowOneFn, OverlayGrowOneFn};
use super::visibility::install_visibility;
use super::{
    AppNotifyFn, DeferredIntoAnyFn, Group, HeadingFn, MarkModalLayerFn, Mode, RowFn, Rows,
    SetterFn, TranslateFn, VecPushAnyFn, WindowRefresh, WindowSetDirtyFn, WithLayerPriorityFn,
    APP_NOTIFY, ENTRY_GROW_ONE, ENTRY_SIZE, MAX_CLOSURE, MAX_ENTRY, MODE, ORIG_HEADING,
    ORIG_OVERLAY, ORIG_PAGE_CHANGED, ORIG_PAGE_NAME, ORIG_PUSH, ORIG_SECTION, ORIG_SELECT,
    ORIG_SELECTED, ORIG_SIDEBAR, ORIG_SIDEBAR_ENTRIES, ORIG_TITLE_HELPER,
    OVERLAY_DEFERRED_INTO_ANY, OVERLAY_GROW_ONE, OVERLAY_MARK_MODAL, OVERLAY_VEC_PUSH,
    OVERLAY_WITH_LAYER_PRIORITY, PAGE_OFFSET, ROWS, SETTER, TITLE_TRANSLATE, WINDOW_REFRESH,
};

/// Installs all User Settings hooks synchronously at loader startup (before Discord threads run).
/// Returns a human-readable health summary.
pub unsafe fn install(
    base_live: usize,
    s: &SettingsSigs,
    g: Option<&GpuiSigs>,
) -> Result<String, String> {
    // 1. Keep `SettingsPage::Phoenix` visible (range guard patch on `2.0.101081`, shared
    //    `is_page_visible` detour on `2.0.101686+`).
    // SAFETY: `base_live` and `s` were verified against the live Discord Phoenix process image.
    unsafe { install_visibility(base_live, s) };

    if let Some(notify_rva) = s.app_notify_rva {
        let notify_addr = base_live.wrapping_add(notify_rva as usize);
        // SAFETY: `notify_addr` is a validated `App::notify` entry in the live image.
        let _ = APP_NOTIFY.set(unsafe { std::mem::transmute::<usize, AppNotifyFn>(notify_addr) });
    }
    if let (Some(dirty_rva), Some(inv_off), Some(ref_off)) = (
        s.window_set_dirty_rva,
        s.window_invalidator_off,
        s.window_refreshing_off,
    ) {
        let dirty_addr = base_live.wrapping_add(dirty_rva as usize);
        let _ = WINDOW_REFRESH.set(WindowRefresh {
            // SAFETY: `dirty_addr` is a validated `WindowInvalidator::set_dirty` entry.
            set_dirty: unsafe { std::mem::transmute::<usize, WindowSetDirtyFn>(dirty_addr) },
            invalidator_off: inv_off,
            refreshing_off: ref_off,
        });
    }

    // 2. Initialize native GPUI builders.
    // SAFETY: `base_live` and `sigs` were verified against the live Discord Phoenix process image.
    let gpui_ready =
        g.is_some_and(|sigs| unsafe { gpui::init(base_live, sigs, s.icons.as_ref()) });
    if !gpui_ready {
        return Err("GPUI widget builders not resolved".to_owned());
    }
    if let Some(sigs) = g {
        // SAFETY: same verified `base_live` and `sigs` as `gpui::init` above.
        unsafe { crate::ui_tap::init(base_live, sigs) };
    }

    // 2b. Hook full-window nav-overlay layer stack so Phencord modals float dead-center above the
    // entire dimmed Discord window (wrapped in `gpui::Deferred` at priority > User Settings).
    if gpui::supports_floating_modal() {
        let has_overlay_append =
            s.overlay_vec_push_rva.is_some() || s.overlay_grow_one_rva.is_some();
        if let (Some(overlay_rva), Some(defer_rva)) =
            (s.overlay_render_rva, s.overlay_deferred_into_any_rva)
        {
            if has_overlay_append {
                if let Ok(defer_callable) =
                    phencord_hook::sret_caller(base_live.wrapping_add(defer_rva as usize))
                {
                    if let Some(push_rva) = s.overlay_vec_push_rva {
                        let push_addr = base_live.wrapping_add(push_rva as usize);
                        // SAFETY: `push_addr` is a validated `Vec<AnyElement>::push` entry.
                        let _ = OVERLAY_VEC_PUSH
                            .set(unsafe { std::mem::transmute::<usize, VecPushAnyFn>(push_addr) });
                    }
                    if let Some(grow_rva) = s.overlay_grow_one_rva {
                        let grow_addr = base_live.wrapping_add(grow_rva as usize);
                        // SAFETY: `grow_addr` is a validated `RawVec::grow_one` entry.
                        let _ = OVERLAY_GROW_ONE.set(unsafe {
                            std::mem::transmute::<usize, OverlayGrowOneFn>(grow_addr)
                        });
                    }
                    // SAFETY: `defer_callable` is a validated sret caller thunk for `Deferred::into_any`.
                    let _ = OVERLAY_DEFERRED_INTO_ANY.set(unsafe {
                        std::mem::transmute::<usize, DeferredIntoAnyFn>(defer_callable)
                    });
                    if let Some(prio_rva) = s.overlay_with_layer_priority_rva {
                        if let Ok(callable) =
                            phencord_hook::sret_caller(base_live.wrapping_add(prio_rva as usize))
                        {
                            // SAFETY: `callable` is a validated sret caller thunk for `WithLayerPriority`.
                            let _ = OVERLAY_WITH_LAYER_PRIORITY.set(unsafe {
                                std::mem::transmute::<usize, WithLayerPriorityFn>(callable)
                            });
                        }
                    }
                    if let Some(mark_rva) = s.overlay_mark_modal_rva {
                        if let Ok(callable) =
                            phencord_hook::sret_caller(base_live.wrapping_add(mark_rva as usize))
                        {
                            // SAFETY: `callable` is a validated sret caller thunk for `MaybeMarkModalLayer`.
                            let _ = OVERLAY_MARK_MODAL.set(unsafe {
                                std::mem::transmute::<usize, MarkModalLayerFn>(callable)
                            });
                        }
                    }
                    let overlay_addr = base_live.wrapping_add(overlay_rva as usize);
                    // SAFETY: `overlay_addr` is a validated `overlay_render` entry; `attach_sret_into`
                    // publishes the trampoline into `ORIG_OVERLAY` strictly before patching.
                    match unsafe {
                        InlineHook::attach_sret_into(
                            overlay_addr,
                            overlay_detour as *const () as usize,
                            &ORIG_OVERLAY,
                        )
                    } {
                        Ok(h) => {
                            let _ = h.leak();
                            log::info!(
                                "settings: hooked full-window nav-overlay @ {overlay_rva:#x} (vec_push={:?}, grow={:?}, defer={defer_rva:#x}, layer_prio={:?}, mark_modal={:?}, floating modals active)",
                                s.overlay_vec_push_rva.map(|r| format!("{r:#x}")),
                                s.overlay_grow_one_rva.map(|r| format!("{r:#x}")),
                                s.overlay_with_layer_priority_rva.map(|r| format!("{r:#x}")),
                                s.overlay_mark_modal_rva.map(|r| format!("{r:#x}")),
                            );
                        }
                        Err(e) => log::warn!("settings: overlay render hook skipped: {e}"),
                    }
                }
            }
        }
    }

    // 3. Hook `host::section` (`sret` ABI). Publish `PAGE_OFFSET` before attaching detour.
    let section_rva = s.section_rva.ok_or("missing host::section RVA")?;
    let page_offset = s.page_offset.ok_or("missing HostState page_offset")?;
    PAGE_OFFSET.store(page_offset, Ordering::Release);
    let section_addr = base_live.wrapping_add(section_rva as usize);
    // SAFETY: `section_addr` is a validated `host::section` entry; `attach_sret_into` publishes
    // the trampoline into `ORIG_SECTION` strictly before patching.
    let _ = unsafe {
        InlineHook::attach_sret_into(
            section_addr,
            section_detour as *const () as usize,
            &ORIG_SECTION,
        )
        .map_err(|e| format!("host::section hook failed: {e}"))?
        .leak()
    };
    log::info!(
        "settings: hooked host::section @ {section_rva:#x} (page_offset={page_offset:#x})"
    );

    // 4. Install native sidebar category + 6 Vencord-style rows.
    // SAFETY: `base_live` and `s` were verified against the live Discord Phoenix image.
    if unsafe { install_sidebar_entry(base_live, s) } {
        let _ = MODE.set(Mode::Entry);
        // SAFETY: `base_live` and `s` were verified against the live Discord Phoenix image.
        unsafe { install_title_hooks(base_live, s) };
        let msg = "native Phencord Settings sidebar (6 tabs) + GPUI pages active".to_owned();
        log::info!("settings: {msg}");
        return Ok(msg);
    }

    // 5. Fallback: take over page 24 relabeled in place to `Phencrd` (7 bytes == "Phoenix").
    if let (Some(name_rva), Some(suf_rva)) = (s.phoenix_name_rva, s.phoenix_suffix_rva) {
        let name_addr = base_live.wrapping_add(name_rva as usize);
        let suf_addr = base_live.wrapping_add(suf_rva as usize);
        // SAFETY: `name_addr` and `suf_addr` are verified 7-byte static label literals in live rodata.
        let ok = unsafe {
            phencord_hook::patch_bytes(name_addr, b"Phencrd").is_ok()
                && phencord_hook::patch_bytes(suf_addr, b"PHENCRD").is_ok()
        };
        if ok {
            let _ = MODE.set(Mode::TakeOver);
            let msg = "fallback mode: page 24 taken over for Phencord Settings".to_owned();
            log::info!("settings: {msg}");
            return Ok(msg);
        }
    }

    Err("sidebar entry hooks could not be installed".to_owned())
}

unsafe fn install_sidebar_entry(base_live: usize, s: &SettingsSigs) -> bool {
    let (
        Some(sidebar_rva),
        Some(entry_size),
        Some(row_rva),
        Some(click_vt_rva),
        Some(click_offset),
        Some(changed_rva),
        Some(setter_rva),
    ) = (
        s.sidebar_rva,
        s.entry_size,
        s.row_rva,
        s.click_vtable_rva,
        s.click_offset,
        s.page_changed_rva,
        s.setter_rva,
    )
    else {
        log::warn!("settings: incomplete sidebar signatures, falling back");
        return false;
    };

    let splice_pair = s.sidebar_entries_rva.zip(s.entry_grow_one_rva);
    if s.push_rva.is_none() && splice_pair.is_none() {
        log::warn!("settings: missing both Vec<Entry>::push and sidebar_entries splice signatures");
        return false;
    }

    if entry_size > MAX_ENTRY {
        log::warn!("settings: sidebar entry_size {entry_size:#x} > MAX_ENTRY");
        return false;
    }
    ENTRY_SIZE.store(entry_size, Ordering::Release);

    let click_vt_addr = base_live.wrapping_add(click_vt_rva as usize);
    // SAFETY: `click_vt_addr` is a Rust trait-object vtable (`size` at +8, `align` at +16).
    let (closure_size, closure_align) = unsafe {
        (
            *(click_vt_addr.wrapping_add(8) as *const usize),
            *(click_vt_addr.wrapping_add(16) as *const usize),
        )
    };
    if closure_size > MAX_CLOSURE || closure_align == 0 || !closure_align.is_power_of_two() {
        log::warn!(
            "settings: unexpected Log Out click closure layout (size={closure_size:#x}, align={closure_align:#x})"
        );
        return false;
    }

    let Ok(row_callable) = phencord_hook::sret_caller(base_live.wrapping_add(row_rva as usize))
    else {
        log::warn!("settings: failed to wrap RowFn sret caller");
        return false;
    };

    let setter_addr = base_live.wrapping_add(setter_rva as usize);
    // SAFETY: `setter_addr` is a validated page-setter function address in the live image.
    let _ = SETTER.set(unsafe { std::mem::transmute::<usize, SetterFn>(setter_addr) });

    // Optional native category group ("Phencord Settings" at the configured location).
    // SAFETY: `base_live`, `s`, `closure_size`, and `closure_align` were validated above.
    let group = unsafe { install_category_group(base_live, s, closure_size, closure_align) };

    let default_icon = s.icons.as_ref().map(|i| i.settings).unwrap_or(547);
    let _ = ROWS.set(Rows {
        // SAFETY: `row_callable` is a validated `sret_caller` thunk for `RowFn`.
        row: unsafe { std::mem::transmute::<usize, RowFn>(row_callable) },
        click_vtable: click_vt_addr,
        click_offset,
        icon: default_icon,
        click: RcFnVtbl::sized(entry_clicked as *const c_void, closure_size, closure_align),
        group,
    });

    // Hook `page_changed`.
    let changed_addr = base_live.wrapping_add(changed_rva as usize);
    // SAFETY: `changed_addr` is a validated `page_changed` entry; trampoline published atomically.
    let Ok(changed_hook) = (unsafe {
        InlineHook::attach_into(
            changed_addr,
            page_changed_detour as *const () as usize,
            &ORIG_PAGE_CHANGED,
        )
    }) else {
        log::warn!("settings: page_changed hook failed");
        return false;
    };
    let _ = changed_hook.leak();

    // Hook `select` (closes Phencord when clicking any Discord sidebar row, even the active one).
    if let Some(select_rva) = s.select_rva {
        let select_addr = base_live.wrapping_add(select_rva as usize);
        // SAFETY: `select_addr` is a validated `select` entry; trampoline published atomically.
        if let Ok(sel_hook) = unsafe {
            InlineHook::attach_into(
                select_addr,
                select_detour as *const () as usize,
                &ORIG_SELECT,
            )
        } {
            let _ = sel_hook.leak();
        }
    }

    // Hook `selected` (`fn(page: u8) -> u8`) so Discord's own row deselects while Phencord is open.
    if let Some(selected_rva) = s.selected_rva {
        let selected_addr = base_live.wrapping_add(selected_rva as usize);
        // SAFETY: `selected_addr` is a validated `selected` entry; trampoline published atomically.
        match unsafe {
            InlineHook::attach_into(
                selected_addr,
                selected_detour as *const () as usize,
                &ORIG_SELECTED,
            )
        } {
            Ok(h) => {
                let _ = h.leak();
                log::info!("settings: hooked selected map @ {selected_rva:#x}");
            }
            Err(e) => log::warn!("settings: selected map hook skipped: {e}"),
        }
    }

    // Hook `sidebar_render` (`sret` ABI).
    let sidebar_addr = base_live.wrapping_add(sidebar_rva as usize);
    // SAFETY: `sidebar_addr` is a validated `sidebar_render` entry; trampoline published atomically.
    let Ok(sidebar_hook) = (unsafe {
        InlineHook::attach_sret_into(
            sidebar_addr,
            sidebar_detour as *const () as usize,
            &ORIG_SIDEBAR,
        )
    }) else {
        log::warn!("settings: sidebar_render hook failed");
        return false;
    };
    let _ = sidebar_hook.leak();

    // Hook either `Vec<Entry>::push` (`2.0.101081`) or `sidebar_entries` + `RawVec::grow_one` (`2.0.101686+`).
    if let Some(push_rva) = s.push_rva {
        let push_addr = base_live.wrapping_add(push_rva as usize);
        // SAFETY: `push_addr` is a validated `Vec<Entry>::push` entry; trampoline published atomically.
        let Ok(push_hook) = (unsafe {
            InlineHook::attach_into(push_addr, push_detour as *const () as usize, &ORIG_PUSH)
        }) else {
            log::warn!("settings: sidebar push hook failed");
            return false;
        };
        let _ = push_hook.leak();
    } else if let Some((entries_rva, grow_rva)) = splice_pair {
        let grow_addr = base_live.wrapping_add(grow_rva as usize);
        // SAFETY: `grow_addr` is a validated `RawVec<Entry>::grow_one` entry.
        let _ = ENTRY_GROW_ONE
            .set(unsafe { std::mem::transmute::<usize, EntryGrowOneFn>(grow_addr) });
        let entries_addr = base_live.wrapping_add(entries_rva as usize);
        // SAFETY: `entries_addr` is a validated `sidebar_entries` sret entry; trampoline published atomically.
        let Ok(entries_hook) = (unsafe {
            InlineHook::attach_sret_into(
                entries_addr,
                sidebar_entries_detour as *const () as usize,
                &ORIG_SIDEBAR_ENTRIES,
            )
        }) else {
            log::warn!("settings: sidebar_entries hook failed");
            return false;
        };
        let _ = entries_hook.leak();
        log::info!(
            "settings: hooked sidebar_entries @ {entries_rva:#x} (grow={grow_rva:#x}, entry_sz={entry_size:#x})"
        );
    }

    true
}

unsafe fn install_category_group(
    base_live: usize,
    s: &SettingsSigs,
    closure_size: usize,
    closure_align: usize,
) -> Option<Group> {
    let (Some(heading_rva), Some(kind), Some(sep)) = (
        s.heading_rva,
        s.experience_kind,
        s.separator_tag,
    ) else {
        return None;
    };

    let heading_addr = base_live.wrapping_add(heading_rva as usize);
    // SAFETY: `heading_addr` is a validated `heading` entry; trampoline published atomically.
    let heading_hook = unsafe {
        InlineHook::attach_sret_into(
            heading_addr,
            heading_detour as *const () as usize,
            &ORIG_HEADING,
        )
    }
    .map_err(|e| log::warn!("settings: heading hook failed: {e}"))
    .ok()?;
    // SAFETY: `heading_hook.leak()` returns the valid sret trampoline for `HeadingFn`.
    let heading: HeadingFn = unsafe { std::mem::transmute(heading_hook.leak()) };

    let icons = match &s.icons {
        Some(ic) => [ic.settings, ic.plugins, ic.themes, ic.updater, ic.cloud, ic.backup],
        None => [547, 506, 435, 166, 141, 524],
    };

    let callbacks: [*const c_void; 6] = [
        page_clicked::<0> as *const c_void,
        page_clicked::<1> as *const c_void,
        page_clicked::<2> as *const c_void,
        page_clicked::<3> as *const c_void,
        page_clicked::<4> as *const c_void,
        page_clicked::<5> as *const c_void,
    ];

    Some(Group {
        heading,
        kind,
        separator: sep,
        icons,
        clicks: callbacks.map(|cb| RcFnVtbl::sized(cb, closure_size, closure_align)),
    })
}

unsafe fn install_title_hooks(base_live: usize, s: &SettingsSigs) {
    let (Some(pn_rva), Some(tr_rva), Some(th_rva)) =
        (s.page_name_rva, s.translate_rva, s.title_helper_rva)
    else {
        return;
    };
    let Ok(tr_callable) = phencord_hook::sret_caller(base_live.wrapping_add(tr_rva as usize))
    else {
        return;
    };
    // Publish `TITLE_TRANSLATE` strictly before attaching `page_name_detour`.
    // SAFETY: `tr_callable` is a validated sret caller thunk for `TranslateFn`.
    let _ = TITLE_TRANSLATE.set(unsafe { std::mem::transmute::<usize, TranslateFn>(tr_callable) });

    let pn_addr = base_live.wrapping_add(pn_rva as usize);
    // SAFETY: `pn_addr` is a validated `page_name` entry; trampoline published atomically.
    let Ok(pn_hook) = (unsafe {
        InlineHook::attach_sret_into(
            pn_addr,
            page_name_detour as *const () as usize,
            &ORIG_PAGE_NAME,
        )
    }) else {
        return;
    };
    let _ = pn_hook.leak();

    let th_addr = base_live.wrapping_add(th_rva as usize);
    // SAFETY: `th_addr` is a validated `title_helper` entry; trampoline published atomically.
    if let Ok(th_hook) = unsafe {
        InlineHook::attach_sret_into(
            th_addr,
            title_helper_detour as *const () as usize,
            &ORIG_TITLE_HELPER,
        )
    } {
        let _ = th_hook.leak();
        log::info!("settings: hooked native pane title helper @ {th_rva:#x}");
    }
}
