//! Unit & ABI tests for `ui_tap::listen`: Rc/Box allocation & drop balance, event decoding,
//! filtering, deduplication, `stop_propagation`, `Hitbox::is_hovered`, and disabled-plugin guard.

use std::ffi::c_void;
use std::ptr;

use super::*;
use crate::plugins::api::{DispatchPhase, MouseButton, UiAction, UiMouseAction};
use crate::ui_tap::alloc::test_hooks::Guard as AllocGuard;

unsafe extern "C" fn dummy_inter(_: *mut u8) -> *mut u8 {
    ptr::null_mut()
}

unsafe extern "C" fn dummy_hovered(_: *const c_void, _: *mut c_void) -> u8 {
    1
}

fn test_syms() -> TapSyms {
    TapSyms {
        div_layout: 0,
        text_model: None,
        text_runs_off: 0xd8,
        div_interactivity: dummy_inter,
        element_id_off: 0x390,
        style_off: 0x410,
        automation_id_off: None,
        display_off: None,
        background_off: Some(0x150),
        style: None,
        mouse_down_vec_off: Some(0x198),
        mouse_up_vec_off: Some(0x1b0),
        click_vec_off: Some(0x2e8),
        aux_click_vec_off: Some(0x300),
        app_propagate_off: Some(0x5f0),
        hitbox_is_hovered: Some(dummy_hovered),
        window_id_stack_off: None,
        occlude_off: Some(0x43f),
    }
}

fn make_interactivity(has_element_id: bool) -> Vec<u8> {
    let mut inter = vec![0u8; 0x440];
    // Initialize empty Vecs as { cap = 0, ptr = 8 (dangling aligned), len = 0 }.
    for off in [0x198usize, 0x1b0, 0x2e8, 0x300] {
        inter[off + 8..off + 16].copy_from_slice(&8usize.to_ne_bytes());
    }
    inter[0x390] = 0xff; // Option<ElementId>::None
    if has_element_id {
        let name = "role-dot-1";
        inter[0x390] = 2; // ElementId::Name
        inter[0x398..0x3a0].copy_from_slice(&0x18u64.to_ne_bytes());
        inter[0x3a0..0x3a8].copy_from_slice(&(name.as_ptr() as u64).to_ne_bytes());
        inter[0x3a8..0x3b0].copy_from_slice(&(name.len() as u64).to_ne_bytes());
    }
    inter
}

fn make_mouse_event(
    clicks: u64,
    button: MouseButton,
    ctrl: bool,
    alt: bool,
    shift: bool,
    platform: bool,
) -> [u8; 0x18] {
    let mut ev = [0u8; 0x18];
    ev[0x08..0x10].copy_from_slice(&clicks.to_ne_bytes());
    ev[0x10] = button as u8;
    ev[0x11] = u8::from(ctrl);
    ev[0x12] = u8::from(alt);
    ev[0x13] = u8::from(shift);
    ev[0x14] = u8::from(platform);
    ev
}

fn make_click_event(
    clicks: u64,
    button: MouseButton,
    ctrl: bool,
    alt: bool,
    shift: bool,
    platform: bool,
) -> [u8; 0x30] {
    let mut ev = [0u8; 0x30];
    let down = make_mouse_event(clicks, button, ctrl, alt, shift, platform);
    ev[0x18..0x30].copy_from_slice(&down);
    ev
}

/// Simulates Discord dropping a `Vec<Rc<dyn Fn>>` using each entry's vtable `(drop, size, align)`.
unsafe fn drop_rc_vec(vec_ptr: *mut u8) {
    let Some((cap, ptr, len)) = (unsafe { read_vec(vec_ptr) }) else {
        return;
    };
    for i in 0..len {
        let [rc_addr, vt_addr] = unsafe { ptr.add(i).read_unaligned() };
        let vt = unsafe { &*(vt_addr as *const ListenerVtbl) };
        let offset = 16usize.next_multiple_of(vt.align);
        let rc = rc_addr as *mut u8;
        unsafe {
            (vt.drop_in_place)(rc.add(offset).cast());
            let total_align = vt.align.max(8);
            let total_size = (offset + vt.size).next_multiple_of(total_align);
            alloc::dealloc_bytes(rc, total_size, total_align);
        }
    }
    if cap > 0 && !ptr.is_null() {
        unsafe { alloc::dealloc_bytes(ptr.cast(), cap * FAT_PTR_SIZE, FAT_PTR_ALIGN) };
    }
    unsafe {
        vec_ptr.cast::<usize>().write_unaligned(0);
        vec_ptr.add(8).cast::<usize>().write_unaligned(8);
        vec_ptr.add(16).cast::<usize>().write_unaligned(0);
    }
}

/// Simulates Discord dropping a `Vec<Box<dyn Fn>>` using each entry's vtable `(drop, size, align)`.
unsafe fn drop_box_vec(vec_ptr: *mut u8) {
    let Some((cap, ptr, len)) = (unsafe { read_vec(vec_ptr) }) else {
        return;
    };
    for i in 0..len {
        let [box_addr, vt_addr] = unsafe { ptr.add(i).read_unaligned() };
        let vt = unsafe { &*(vt_addr as *const ListenerVtbl) };
        let p = box_addr as *mut u8;
        unsafe {
            (vt.drop_in_place)(p.cast());
            if vt.size != 0 {
                alloc::dealloc_bytes(p, vt.size, vt.align);
            }
        }
    }
    if cap > 0 && !ptr.is_null() {
        unsafe { alloc::dealloc_bytes(ptr.cast(), cap * FAT_PTR_SIZE, FAT_PTR_ALIGN) };
    }
    unsafe {
        vec_ptr.cast::<usize>().write_unaligned(0);
        vec_ptr.add(8).cast::<usize>().write_unaligned(8);
        vec_ptr.add(16).cast::<usize>().write_unaligned(0);
    }
}

#[test]
fn decodes_mouse_and_keyboard_click_events_with_modifiers() {
    let mouse = make_click_event(2, MouseButton::Left, true, true, true, true);
    let mut kbd = [0u8; 0x30];
    kbd[0x2e] = CLICK_EV_KEYBOARD_TAG;
    // SAFETY: both buffers are valid `0x30`-byte `ClickEvent` images.
    unsafe {
        assert_eq!(
            decode_click_event(mouse.as_ptr().cast()),
            (2, MOD_CTRL | MOD_SHIFT | MOD_ALT | MOD_PLATFORM, Some(2))
        );
        assert_eq!(decode_click_event(kbd.as_ptr().cast()), (1, 0, None));
        assert_eq!(decode_click_event(ptr::null()), (1, 0, None));
    }
}

#[test]
fn click_and_right_click_require_element_id_dedup_filter_and_free_cleanly() {
    let alloc_guard = AllocGuard::install();
    let rt = test_rt::Guard::install(true, Some(0x5f0), true);
    let syms = test_syms();

    // Without element id, click & right-click must fail without allocating.
    let mut no_id = make_interactivity(false);
    // SAFETY: `no_id` is a valid fake `Interactivity`.
    unsafe {
        assert!(!push_click(no_id.as_mut_ptr(), &syms, 7, UiAction::new(1, 0x2ecc71), false));
        assert!(!push_click(no_id.as_mut_ptr(), &syms, 7, UiAction::new(2, 0x3498db), true));
    }
    assert_eq!(alloc_guard.stats(), (0, 0, 0, 0));

    // With element id, push left & right click, verify dedup, invoke through vtable+0x28, drop.
    let mut inter = make_interactivity(true);
    let left_act = UiAction::new(10, 0x2ecc71);
    let right_act = UiAction::new(20, 0x3498db);
    // SAFETY: `inter` is a valid fake `Interactivity`; allocations are tracked and dropped below.
    unsafe {
        assert!(push_click(inter.as_mut_ptr(), &syms, 7, left_act, false));
        assert!(push_click(inter.as_mut_ptr(), &syms, 7, left_act, false)); // dedup!
        assert!(push_click(inter.as_mut_ptr(), &syms, 7, right_act, true));
        assert!(push_click(inter.as_mut_ptr(), &syms, 7, right_act, true)); // dedup!

        let (_, left_ptr, left_len) = read_vec(inter.as_ptr().add(0x2e8)).unwrap();
        assert_eq!(left_len, 1, "duplicate left-click push must be skipped");
        let [rc, vt_addr] = left_ptr.read_unaligned();
        let vt = &*(vt_addr as *const ListenerVtbl);
        let call: unsafe extern "C" fn(*const c_void, *const c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vt.call);
        let ev = make_click_event(2, MouseButton::Left, true, false, true, false);
        call(
            (rc as *const u8).add(CLICK_RC_OFFSET).cast(),
            ev.as_ptr().cast(),
            ptr::null_mut(),
            ptr::null_mut(),
        );

        let (_, right_ptr, right_len) = read_vec(inter.as_ptr().add(0x300)).unwrap();
        assert_eq!(right_len, 1, "duplicate right-click push must be skipped");
        let [r_rc, r_vt_addr] = right_ptr.read_unaligned();
        let r_vt = &*(r_vt_addr as *const ListenerVtbl);
        let r_call: unsafe extern "C" fn(*const c_void, *const c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(r_vt.call);
        // Middle click on aux_click must be ignored by `on_right_click`.
        let mid_ev = make_click_event(1, MouseButton::Middle, false, false, false, false);
        r_call(
            (r_rc as *const u8).add(CLICK_RC_OFFSET).cast(),
            mid_ev.as_ptr().cast(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        // Right click must fire.
        let r_ev = make_click_event(1, MouseButton::Right, false, true, false, false);
        r_call(
            (r_rc as *const u8).add(CLICK_RC_OFFSET).cast(),
            r_ev.as_ptr().cast(),
            ptr::null_mut(),
            ptr::null_mut(),
        );

        drop_rc_vec(inter.as_mut_ptr().add(0x2e8));
        drop_rc_vec(inter.as_mut_ptr().add(0x300));
    }

    assert_eq!(
        rt.take_dispatched(),
        vec![
            (
                7,
                UiAction {
                    key: 10,
                    arg: 0x2ecc71,
                    clicks: 2,
                    modifiers: MOD_CTRL | MOD_SHIFT,
                }
            ),
            (
                7,
                UiAction {
                    key: 20,
                    arg: 0x3498db,
                    clicks: 1,
                    modifiers: MOD_ALT,
                }
            ),
        ]
    );
    let (allocs, deallocs, live, mismatches) = alloc_guard.stats();
    assert!(allocs >= 4 && allocs == deallocs && live == 0 && mismatches == 0);
}

#[test]
fn mouse_down_and_up_work_without_id_check_hover_stop_propagation_and_disable_guard() {
    let alloc_guard = AllocGuard::install();
    let rt = test_rt::Guard::install(true, Some(0x5f0), true);
    let syms = test_syms();
    let mut inter = make_interactivity(false); // No element id!

    let md = UiMouseAction::new(
        MouseButton::Left,
        DispatchPhase::Capture,
        UiAction::new(55, 99),
    )
    .with_modifiers(MOD_CTRL)
    .stop_propagation();
    let mu = UiMouseAction::new(
        MouseButton::Right,
        DispatchPhase::Bubble,
        UiAction::new(66, 100),
    );

    let mut app = vec![1u8; 0x620];
    let mut dummy_win = 0u8;
    let dummy_hb = 0u8;

    // SAFETY: `inter` is a valid fake `Interactivity`; `app` covers `+0x5f0`.
    unsafe {
        assert!(push_mouse(inter.as_mut_ptr(), &syms, 3, md, false));
        assert!(push_mouse(inter.as_mut_ptr(), &syms, 3, md, false)); // dedup!
        assert!(push_mouse(inter.as_mut_ptr(), &syms, 3, mu, true));

        let (_, md_ptr, md_len) = read_vec(inter.as_ptr().add(0x198)).unwrap();
        assert_eq!(md_len, 1);
        let [md_box, md_vt_addr] = md_ptr.read_unaligned();
        let md_vt = &*(md_vt_addr as *const ListenerVtbl);
        let md_call: unsafe extern "C" fn(
            *const c_void,
            *const c_void,
            u8,
            *const c_void,
            *mut c_void,
            *mut c_void,
        ) = std::mem::transmute(md_vt.call);

        // Wrong phase (Bubble instead of Capture) -> ignored, propagation stays 1.
        let ctrl_left = make_mouse_event(1, MouseButton::Left, true, false, false, false);
        md_call(
            md_box as *const c_void,
            ctrl_left.as_ptr().cast(),
            DispatchPhase::Bubble as u8,
            (&raw const dummy_hb).cast(),
            (&raw mut dummy_win).cast(),
            app.as_mut_ptr().cast(),
        );
        assert_eq!(app[0x5f0], 1);
        assert!(rt.take_dispatched().is_empty());

        // Not hovered -> ignored, propagation stays 1.
        rt.set_hovered(false);
        md_call(
            md_box as *const c_void,
            ctrl_left.as_ptr().cast(),
            DispatchPhase::Capture as u8,
            (&raw const dummy_hb).cast(),
            (&raw mut dummy_win).cast(),
            app.as_mut_ptr().cast(),
        );
        assert_eq!(app[0x5f0], 1);
        assert!(rt.take_dispatched().is_empty());
        rt.set_hovered(true);

        // Wrong modifiers (no Ctrl) -> ignored, propagation stays 1.
        let plain_left = make_mouse_event(1, MouseButton::Left, false, false, false, false);
        md_call(
            md_box as *const c_void,
            plain_left.as_ptr().cast(),
            DispatchPhase::Capture as u8,
            (&raw const dummy_hb).cast(),
            (&raw mut dummy_win).cast(),
            app.as_mut_ptr().cast(),
        );
        assert_eq!(app[0x5f0], 1);
        assert!(rt.take_dispatched().is_empty());

        // Plugin disabled -> MUST NOT stop propagation and MUST NOT fire action!
        rt.set_active(false);
        md_call(
            md_box as *const c_void,
            ctrl_left.as_ptr().cast(),
            DispatchPhase::Capture as u8,
            (&raw const dummy_hb).cast(),
            (&raw mut dummy_win).cast(),
            app.as_mut_ptr().cast(),
        );
        assert_eq!(app[0x5f0], 1, "disabled plugin must not stop propagation");
        assert!(rt.take_dispatched().is_empty());

        // Plugin active + matching phase/button/modifiers + hovered -> stops propagation & fires!
        rt.set_active(true);
        md_call(
            md_box as *const c_void,
            ctrl_left.as_ptr().cast(),
            DispatchPhase::Capture as u8,
            (&raw const dummy_hb).cast(),
            (&raw mut dummy_win).cast(),
            app.as_mut_ptr().cast(),
        );
        assert_eq!(app[0x5f0], 0, "stop_propagation must clear App+0x5F0");
        assert_eq!(
            rt.take_dispatched(),
            vec![(
                3,
                UiAction {
                    key: 55,
                    arg: 99,
                    clicks: 1,
                    modifiers: MOD_CTRL,
                }
            )]
        );

        // Mouse up fires with wildcard modifiers and leaves propagation flag intact.
        app[0x5f0] = 1;
        let (_, mu_ptr, mu_len) = read_vec(inter.as_ptr().add(0x1b0)).unwrap();
        assert_eq!(mu_len, 1);
        let [mu_box, mu_vt_addr] = mu_ptr.read_unaligned();
        let mu_vt = &*(mu_vt_addr as *const ListenerVtbl);
        let mu_call: unsafe extern "C" fn(
            *const c_void,
            *const c_void,
            u8,
            *const c_void,
            *mut c_void,
            *mut c_void,
        ) = std::mem::transmute(mu_vt.call);
        let right_up = make_mouse_event(1, MouseButton::Right, false, false, true, false);
        mu_call(
            mu_box as *const c_void,
            right_up.as_ptr().cast(),
            DispatchPhase::Bubble as u8,
            (&raw const dummy_hb).cast(),
            (&raw mut dummy_win).cast(),
            app.as_mut_ptr().cast(),
        );
        assert_eq!(app[0x5f0], 1);
        assert_eq!(
            rt.take_dispatched(),
            vec![(
                3,
                UiAction {
                    key: 66,
                    arg: 100,
                    clicks: 1,
                    modifiers: MOD_SHIFT,
                }
            )]
        );

        drop_box_vec(inter.as_mut_ptr().add(0x198));
        drop_box_vec(inter.as_mut_ptr().add(0x1b0));
    }

    let (allocs, deallocs, live, mismatches) = alloc_guard.stats();
    assert!(allocs >= 4 && allocs == deallocs && live == 0 && mismatches == 0);
}

#[test]
fn grows_listener_vec_past_initial_capacity_without_leaking_old_buffer() {
    let alloc_guard = AllocGuard::install();
    let syms = test_syms();
    let mut inter = make_interactivity(true);

    // Push 6 distinct click listeners -> forces grow 0 -> 4 -> 8!
    // SAFETY: `inter` is a valid fake `Interactivity`.
    unsafe {
        for key in 1..=6u32 {
            assert!(push_click(
                inter.as_mut_ptr(),
                &syms,
                1,
                UiAction::new(key, u64::from(key)),
                false,
            ));
        }
        let (cap, _, len) = read_vec(inter.as_ptr().add(0x2e8)).unwrap();
        assert_eq!(len, 6);
        assert_eq!(cap, 8);
        drop_rc_vec(inter.as_mut_ptr().add(0x2e8));
    }
    let (allocs, deallocs, live, mismatches) = alloc_guard.stats();
    assert_eq!(allocs, 8, "6 RcBoxes + 2 Vec buffers (cap 4 then cap 8)");
    assert_eq!(deallocs, 8);
    assert_eq!(live, 0);
    assert_eq!(mismatches, 0);
}

#[test]
fn strip_icon_interactivity_drops_mouse_listeners_and_clears_occlude() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn count_drop(_: *mut c_void) {
        DROPS.fetch_add(1, Ordering::SeqCst);
    }
    let zst_vtbl: [usize; 6] = [count_drop as *const () as usize, 0, 1, 0, 0, 0];
    // Rust omits drop_in_place (slot 0 = 0) for `!needs_drop::<T>()` closures.
    static NO_DROP_VTBL: [usize; 6] = [0, 0, 1, 0, 0, 0];

    DROPS.store(0, Ordering::SeqCst);
    let alloc_guard = AllocGuard::install();
    let syms = test_syms();
    let mut inter = make_interactivity(true);
    inter[0x43f] = 1; // HitboxBehavior::BlockMouse

    // SAFETY: `inter` is a valid fake `Interactivity` matching `syms`.
    unsafe {
        let act = UiMouseAction::new(MouseButton::Left, DispatchPhase::Bubble, UiAction::new(1, 1));
        assert!(push_mouse(inter.as_mut_ptr(), &syms, 1, act, false));
        assert!(push_fat_ptr(inter.as_mut_ptr().add(0x1b0), [1, zst_vtbl.as_ptr() as usize]));
        assert!(push_fat_ptr(inter.as_mut_ptr().add(0x198), [1, (&raw const NO_DROP_VTBL) as usize]));
        strip_icon_interactivity(inter.as_mut_ptr(), &syms);
        assert_eq!(read_vec(inter.as_ptr().add(0x198)).unwrap().2, 0);
        assert_eq!(read_vec(inter.as_ptr().add(0x1b0)).unwrap().2, 0);
        assert_eq!(inter[0x43f], 0);
        drop_box_vec(inter.as_mut_ptr().add(0x198));
        drop_box_vec(inter.as_mut_ptr().add(0x1b0));
    }
    assert_eq!(DROPS.load(Ordering::SeqCst), 1);
    assert_eq!(alloc_guard.stats(), (3, 3, 0, 0));
}
