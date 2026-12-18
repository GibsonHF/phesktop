//! Runtime detours & click callbacks for User Settings overlay, section, sidebar, and titles.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::Ordering;

use crate::gpui::{self, RawAnyElement};

use super::entries::push_phencord_entries;
use super::lifecycle::{capture_entity, capture_window, notify_app};
use super::splice::push_overlay_elem;
use super::visibility::phoenix_page;
#[cfg(target_os = "linux")]
use super::SectionArgs;
use super::{
    Heading, HeadingFn, Mode, OverlayRenderFn, PageChangedFn, PageNameFn, PushFn, RawDeferred,
    RawVecAnyElement, RenderFn, SelectFn, SelectedFn, SidebarFn, TitleHelperFn, Untranslated,
    HEADING_PASS, IN_SIDEBAR, MODAL_DEFERRED_PRIORITY, MODE,
    NEXT_CATEGORY, NEXT_CATEGORY_LABEL, NO_PAGE, OPEN, ORIG_HEADING, ORIG_OVERLAY,
    ORIG_PAGE_CHANGED, ORIG_PAGE_NAME, ORIG_PUSH, ORIG_SECTION, ORIG_SELECT, ORIG_SELECTED,
    ORIG_SIDEBAR, ORIG_TITLE_HELPER, OVERLAY_DEFERRED_INTO_ANY, OVERLAY_GROW_ONE,
    OVERLAY_MARK_MODAL, OVERLAY_VEC_PUSH, OVERLAY_WITH_LAYER_PRIORITY, PAGE_OFFSET, PENDING, ROWS,
    SELECTING, SETTER, SETTINGS_WINDOW_PTR, TITLE_PAGE,
    TITLE_TRANSLATE, UNSELECT, UNTITLED,
};

fn hosts_ui_modal(window: usize) -> bool {
    let main = crate::ui_tap::main_window();
    main == 0 || main == window
}

unsafe fn append_modal_layer(sret: *mut RawVecAnyElement) {
    if let Some(deferred_into_any) = OVERLAY_DEFERRED_INTO_ANY.get().copied() {
        if OVERLAY_VEC_PUSH.get().is_some() || OVERLAY_GROW_ONE.get().is_some() {
            let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                gpui::build_modal_overlay_element,
            ));
            if let Ok(Some(mut elem)) = built {
                // Wrap identically to Discord's own `overlay_detour` (`MaybeMarkModalLayer(1)` +
                // `WithLayerPriority(MODAL_DEFERRED_PRIORITY + 1)`) so native `Mana::Select` popovers
                // (`PopoverAnchor::prepaint`) and tooltips compute a deferred priority strictly ABOVE
                // our modal layer instead of falling back behind it.
                if let Some(mark_modal) = OVERLAY_MARK_MODAL.get().copied() {
                    let mut wrapped = std::mem::MaybeUninit::<RawAnyElement>::zeroed();
                    // SAFETY: `mark_modal` initializes `wrapped` via sret and consumes `elem`.
                    unsafe {
                        mark_modal(wrapped.as_mut_ptr(), 1, &raw mut elem);
                        elem = wrapped.assume_init();
                    }
                }
                if let Some(with_prio) = OVERLAY_WITH_LAYER_PRIORITY.get().copied() {
                    let mut wrapped = std::mem::MaybeUninit::<RawAnyElement>::zeroed();
                    // SAFETY: `with_prio` initializes `wrapped` via sret and consumes `elem`.
                    unsafe {
                        with_prio(
                            wrapped.as_mut_ptr(),
                            MODAL_DEFERRED_PRIORITY + 1,
                            &raw mut elem,
                        );
                        elem = wrapped.assume_init();
                    }
                }
                let mut def = RawDeferred {
                    child: elem,
                    priority: MODAL_DEFERRED_PRIORITY,
                };
                let mut deferred_any = std::mem::MaybeUninit::<RawAnyElement>::zeroed();
                // SAFETY: `deferred_into_any` initializes `deferred_any`, and `push_overlay_elem`
                // appends it to `sret` using `Vec::push` or `RawVec::grow_one`.
                unsafe {
                    deferred_into_any(deferred_any.as_mut_ptr(), &raw mut def);
                    push_overlay_elem(sret, deferred_any.assume_init());
                }
            }
        }
    }
}

pub(super) unsafe extern "C" fn overlay_detour(
    sret: *mut RawVecAnyElement,
    self_ptr: *mut c_void,
    viewport: *const c_void,
    layer_mask: u32,
    window: *mut c_void,
    cx: *mut c_void,
) -> *mut RawVecAnyElement {
    let tramp = ORIG_OVERLAY.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    // SAFETY: `ORIG_OVERLAY` was published by `attach_sret_into` for `overlay_render`.
    let orig: OverlayRenderFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(sret, self_ptr, viewport, layer_mask, window, cx) };
    if sret.is_null() {
        return sret;
    }
    if gpui::has_ui_modal() && hosts_ui_modal(window as usize) {
        unsafe { append_modal_layer(sret) };
        return sret;
    }
    // Only overlay on the exact Discord window that hosts User Settings (never popout windows).
    let settings_win = SETTINGS_WINDOW_PTR.load(Ordering::Acquire);
    if settings_win != 0 && window as usize != settings_win {
        return sret;
    }
    // If User Settings itself closed (`len == 0`), always clear open state, invalidate
    // the cached window pointer, blur native keyboard capture, and dismiss any modal.
    // SAFETY: `sret` is a non-null `RawVecAny` initialized by `orig` above.
    let len = unsafe { (*sret).len };
    if len == 0 {
        OPEN.store(false, Ordering::Release);
        SETTINGS_WINDOW_PTR.store(0, Ordering::Release);
        crate::native_input::blur();
        if gpui::has_active_modal() {
            gpui::close_modal_immediate();
        }
        return sret;
    }
    if !OPEN.load(Ordering::Acquire) || !gpui::has_active_modal() {
        return sret;
    }
    unsafe { append_modal_layer(sret) };
    sret
}

unsafe fn render_section(
    sret: *mut RawAnyElement,
    host_state: *mut c_void,
    window: *mut c_void,
    cx: *mut c_void,
) -> bool {
    capture_window(window);
    // SAFETY: `cx` is the live GPUI `Context<UserSettings>` pointer passed to `host::section`.
    unsafe { capture_entity(cx) };
    if host_state.is_null() || sret.is_null() {
        return false;
    }
    let offset = PAGE_OFFSET.load(Ordering::Acquire);
    // SAFETY: `host_state` is non-null and `offset` was verified for the host `page` discriminant.
    let page = unsafe { *host_state.cast::<u8>().add(offset) };
    let show = match MODE.get().copied() {
        Some(Mode::Entry) => OPEN.load(Ordering::Acquire),
        Some(Mode::TakeOver) => {
            let is_phoenix = page == phoenix_page();
            OPEN.store(is_phoenix, Ordering::Release);
            if !is_phoenix {
                crate::native_input::blur();
            }
            is_phoenix
        }
        None => false,
    };
    show && std::panic::catch_unwind(|| gpui::render_phencord_page(sret)).unwrap_or(false)
}

#[cfg(not(target_os = "linux"))]
pub(super) unsafe extern "C" fn section_detour(
    sret: *mut RawAnyElement,
    host_state: *mut c_void,
    host_data: *mut c_void,
    host_vtable: *const c_void,
    window: *mut c_void,
    cx: *mut c_void,
) -> *mut RawAnyElement {
    // SAFETY: Arguments are forwarded unchanged from Discord's `host::section` call.
    if unsafe { render_section(sret, host_state, window, cx) } {
        return sret;
    }
    let tramp = ORIG_SECTION.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    // SAFETY: `ORIG_SECTION` was published by `attach_sret_into` for `host::section`.
    let orig: RenderFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(sret, host_state, host_data, host_vtable, window, cx) }
}

#[cfg(target_os = "linux")]
pub(super) unsafe extern "C" fn section_detour(
    sret: *mut RawAnyElement,
    section: u32,
    args: *const SectionArgs,
) -> *mut RawAnyElement {
    if !args.is_null() {
        // SAFETY: Discord passes a pointer to its five-word `host::section` argument block.
        let a = unsafe { &*args };
        // SAFETY: Arguments come straight from the block Discord built for this call.
        if unsafe { render_section(sret, a.host_state, a.window, a.cx) } {
            return sret;
        }
    }
    let tramp = ORIG_SECTION.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    // SAFETY: `ORIG_SECTION` was published by `attach_sret_into` for `host::section`.
    let orig: RenderFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(sret, section, args) }
}

pub(super) unsafe extern "C" fn sidebar_detour(
    sret: *mut RawAnyElement,
    host_state: *mut c_void,
    host_data: *mut c_void,
    window: *mut c_void,
    cx: *mut c_void,
) -> *mut RawAnyElement {
    capture_window(window);
    // SAFETY: `cx` is the live `&mut Context<HostState>` passed by Discord Phoenix.
    unsafe { capture_entity(cx) };
    let tramp = ORIG_SIDEBAR.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    // SAFETY: `ORIG_SIDEBAR` was published by `attach_sret_into` for `sidebar_render`.
    let orig: SidebarFn = unsafe { std::mem::transmute(tramp) };
    HEADING_PASS.with(|p| *p.borrow_mut() = Default::default());
    NEXT_CATEGORY.set(ptr::null_mut());
    NEXT_CATEGORY_LABEL.with(|c| c.borrow_mut().clear());
    IN_SIDEBAR.set(true);

    if PENDING.swap(false, Ordering::AcqRel) && !host_state.is_null() && !cx.is_null() {
        if let Some(setter) = SETTER.get().copied() {
            let offset = PAGE_OFFSET.load(Ordering::Acquire);
            // SAFETY: `host_state` is non-null and `offset` is the verified `HostState::page` offset.
            let cur_page = unsafe { *host_state.cast::<u8>().add(offset) };
            let target_page = phoenix_page();
            if cur_page != target_page {
                SELECTING.set(true);
                // SAFETY: `setter` is Discord's verified `HostState::set_page` method.
                unsafe { setter(host_state, target_page, cx) };
                SELECTING.set(false);
            }
        }
    }

    let open = OPEN.load(Ordering::Acquire);
    UNSELECT.store(open, Ordering::Release);
    // SAFETY: Forwarding original host arguments to the trampoline.
    let out = unsafe { orig(sret, host_state, host_data, window, cx) };
    UNSELECT.store(false, Ordering::Release);
    IN_SIDEBAR.set(false);
    out
}

pub(super) unsafe extern "C" fn selected_detour(page: u8) -> u8 {
    if UNSELECT.load(Ordering::Acquire) {
        return NO_PAGE;
    }
    let tramp = ORIG_SELECTED.load(Ordering::Acquire);
    if tramp == 0 {
        return page;
    }
    // SAFETY: `ORIG_SELECTED` was published by `attach_into` for `selected`.
    let orig: SelectedFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding `page` to the trampoline.
    unsafe { orig(page) }
}

pub(super) unsafe extern "C" fn page_changed_detour(state: *mut c_void, cx: *mut c_void) -> usize {
    if !SELECTING.get() {
        OPEN.store(false, Ordering::Release);
        crate::native_input::blur();
        gpui::close_modal_immediate();
        gpui::clear_notice();
    }
    let tramp = ORIG_PAGE_CHANGED.load(Ordering::Acquire);
    if tramp == 0 {
        return 0;
    }
    // SAFETY: `ORIG_PAGE_CHANGED` was published by `attach_into` for `page_changed`.
    let orig: PageChangedFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(state, cx) }
}

pub(super) unsafe extern "C" fn select_detour(
    state: *mut c_void,
    page: usize,
    cx: *mut c_void,
    spare: usize,
) -> usize {
    PENDING.store(false, Ordering::Release);
    if OPEN.swap(false, Ordering::AcqRel) {
        crate::native_input::blur();
        gpui::close_modal_immediate();
        gpui::clear_notice();
        if !cx.is_null() {
            // SAFETY: `[cx + 0]` stores `*mut gpui::App` in GPUI's `Context<T>`.
            let app = unsafe { *(cx.cast::<*mut c_void>()) };
            notify_app(app);
        }
    }
    let tramp = ORIG_SELECT.load(Ordering::Acquire);
    if tramp == 0 {
        return 0;
    }
    // SAFETY: `ORIG_SELECT` was published by `attach_into` for `select`.
    let orig: SelectFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(state, page, cx, spare) }
}

pub(super) unsafe extern "C" fn heading_detour(out: *mut u8, heading: *const Heading) -> *mut u8 {
    let tramp = ORIG_HEADING.load(Ordering::Acquire);
    if tramp == 0 {
        return out;
    }
    // SAFETY: `ORIG_HEADING` was published by `attach_sret_into` for `heading`.
    let orig: HeadingFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    let res = unsafe { orig(out, heading) };
    if ROWS.get().is_some_and(|r| r.group.is_some()) && !out.is_null() {
        // SAFETY: `orig` just initialized `out` as `Entry::Heading` (`SharedString` at `+8`).
        if let Some(lbl) = unsafe { gpui::shared_string_to_str(out.add(8).cast()) } {
            if HEADING_PASS.with(|p| p.borrow_mut().is_insertion_point(lbl)) {
                NEXT_CATEGORY.set(out);
                NEXT_CATEGORY_LABEL.with(|c| {
                    let mut slot = c.borrow_mut();
                    slot.clear();
                    slot.push_str(lbl);
                });
            }
        }
    }
    res
}

pub(super) unsafe extern "C" fn push_detour(list: *mut c_void, entry: *mut u8) {
    let tramp = ORIG_PUSH.load(Ordering::Acquire);
    if tramp == 0 {
        return;
    }
    // SAFETY: `ORIG_PUSH` was published by `attach_into` for `Vec<Entry>::push`.
    let orig: PushFn = unsafe { std::mem::transmute(tramp) };
    if let Some(rows) = ROWS.get() {
        let should_insert = if rows.group.is_some() {
            let next = NEXT_CATEGORY.get() == entry;
            if next {
                NEXT_CATEGORY.set(ptr::null_mut());
            }
            next
        } else {
            // SAFETY: `entry` is a valid sidebar `Entry` and `click_offset` is its vtable slot.
            let vt = unsafe {
                entry
                    .add(rows.click_offset)
                    .cast::<usize>()
                    .read_unaligned()
            };
            vt == rows.click_vtable
        };
        if should_insert {
            let _ = std::panic::catch_unwind(|| push_phencord_entries(orig, list, rows));
        }
    }
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(list, entry) };
}

pub(super) unsafe extern "C" fn title_helper_detour(
    sret: *mut c_void,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
) -> *mut c_void {
    let tramp = ORIG_TITLE_HELPER.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    // SAFETY: `ORIG_TITLE_HELPER` was published by `attach_sret_into` for `title_helper`.
    let orig: TitleHelperFn = unsafe { std::mem::transmute(tramp) };
    if OPEN.load(Ordering::Acquire) {
        let page = a0.to_le_bytes()[0];
        TITLE_PAGE.store(u16::from(page), Ordering::Release);
    }
    // SAFETY: Forwarding original host arguments to the trampoline.
    let out = unsafe { orig(sret, a0, a1, a2, a3) };
    TITLE_PAGE.store(UNTITLED, Ordering::Release);
    out
}

pub(super) unsafe extern "C" fn page_name_detour(sret: *mut c_void, page: u8) -> *mut c_void {
    let tramp = ORIG_PAGE_NAME.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    if u16::from(page) == TITLE_PAGE.load(Ordering::Acquire) {
        if let Some(translate) = TITLE_TRANSLATE.get().copied() {
            const HASH_BASE: u64 = 0x5048_454e_434f_5200;
            let tab = gpui::selected_tab();
            let key = tab.id();
            let name = tab.header_title();
            let default = Untranslated {
                text: name.as_ptr(),
                len: name.len(),
                one: 1,
                zero: 0,
            };
            // SAFETY: `translate` is Discord's verified sret-wrapped i18n translator; static key/name stay live.
            return unsafe {
                translate(
                    sret,
                    key.as_ptr(),
                    key.len(),
                    HASH_BASE + tab as u64,
                    &raw const default,
                )
            };
        }
    }
    // SAFETY: `ORIG_PAGE_NAME` was published by `attach_sret_into` for `page_name`.
    let orig: PageNameFn = unsafe { std::mem::transmute(tramp) };
    // SAFETY: Forwarding original host arguments to the trampoline.
    unsafe { orig(sret, page) }
}

#[cfg(all(test, target_os = "linux"))]
mod section_tests {
    use super::*;
    use std::sync::Mutex;

    static FORWARDED: Mutex<Option<(u32, usize)>> = Mutex::new(None);

    unsafe extern "C" fn recording_orig(
        sret: *mut RawAnyElement,
        section: u32,
        args: *const SectionArgs,
    ) -> *mut RawAnyElement {
        *FORWARDED.lock().unwrap() = Some((section, args as usize));
        sret
    }

    #[test]
    fn section_args_block_is_five_words() {
        assert_eq!(std::mem::size_of::<SectionArgs>(), 5 * std::mem::size_of::<usize>());
    }

    #[test]
    fn section_detour_treats_second_argument_as_section_id_not_host_state() {
        let mut host_state = vec![0u8; 0x700];
        let args = SectionArgs {
            host_state: host_state.as_mut_ptr().cast(),
            host_data: ptr::null_mut(),
            host_vtable: ptr::null(),
            window: ptr::null_mut(),
            cx: ptr::null_mut(),
        };
        ORIG_SECTION.store(recording_orig as *const () as usize, Ordering::Release);
        let mut sret = 0u8;
        let out = unsafe { section_detour((&raw mut sret).cast(), 1, &raw const args) };
        assert_eq!(out.cast::<u8>(), &raw mut sret);
        assert_eq!(
            *FORWARDED.lock().unwrap(),
            Some((1, &raw const args as usize))
        );
        ORIG_SECTION.store(0, Ordering::Release);
    }
}

