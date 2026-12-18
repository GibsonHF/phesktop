use std::ffi::c_void;

use super::*;
use crate::plugins::api::{DispatchPhase, MouseButton, UiAction};

fn right_down_at(x: f32, y: f32) -> [u8; 0x18] {
    let mut ev = [0u8; 0x18];
    ev[0x00..0x04].copy_from_slice(&x.to_ne_bytes());
    ev[0x04..0x08].copy_from_slice(&y.to_ne_bytes());
    ev[0x08..0x10].copy_from_slice(&1u64.to_ne_bytes());
    ev[0x10] = MouseButton::Right as u8;
    ev
}

fn hitbox(bounds: [f32; 4], mask: [f32; 4]) -> [u8; 0x30] {
    let mut hb = [0u8; 0x30];
    for (i, v) in bounds.iter().chain(mask.iter()).enumerate() {
        hb[0x08 + i * 4..0x0c + i * 4].copy_from_slice(&v.to_ne_bytes());
    }
    hb
}

fn payload(by_bounds: bool) -> MouseData {
    MouseData {
        plugin: 9,
        key: 3,
        arg: 1001,
        button: MouseButton::Right as u8,
        phase: DispatchPhase::Capture as u8,
        modifiers: NO_FILTER,
        stop_propagation: 1,
        by_bounds: u8::from(by_bounds),
        _pad: [0; 3],
    }
}

fn press(data: &MouseData, event: &[u8; 0x18], hb: &[u8; 0x30], app: &mut [u8]) {
    let mut window = 0u8;
    // SAFETY: every pointer refers to a live buffer sized for what the trampoline reads.
    unsafe {
        mouse_trampoline(
            data,
            event.as_ptr().cast::<c_void>(),
            DispatchPhase::Capture as u8,
            hb.as_ptr().cast(),
            (&raw mut window).cast(),
            app.as_mut_ptr().cast(),
        );
    }
}

#[test]
fn rect_contains_rejects_edges_and_garbage() {
    let rect = [10.0, 20.0, 100.0, 50.0];
    assert!(rect_contains(rect, 10.0, 20.0));
    assert!(rect_contains(rect, 109.9, 69.9));
    assert!(!rect_contains(rect, 110.0, 30.0));
    assert!(!rect_contains(rect, 50.0, 70.0));
    assert!(!rect_contains([10.0, 20.0, 0.0, 50.0], 10.0, 30.0));
    assert!(!rect_contains([f32::NAN, 20.0, 100.0, 50.0], 50.0, 30.0));
}

#[test]
fn by_bounds_fires_without_hover_only_inside_bounds_and_mask() {
    let rt = test_rt::Guard::install(false, Some(0x5f0), true);
    let mut app = vec![1u8; 0x620];
    let inside = right_down_at(50.0, 40.0);
    let wide = [0.0, 0.0, 200.0, 100.0];
    let row = [10.0, 20.0, 100.0, 50.0];

    press(&payload(false), &inside, &hitbox(row, wide), &mut app);
    assert!(rt.take_dispatched().is_empty());
    assert_eq!(app[0x5f0], 1);

    press(&payload(true), &right_down_at(300.0, 40.0), &hitbox(row, wide), &mut app);
    assert!(rt.take_dispatched().is_empty());

    press(&payload(true), &inside, &hitbox(row, [0.0, 0.0, 30.0, 30.0]), &mut app);
    assert!(rt.take_dispatched().is_empty());
    assert_eq!(app[0x5f0], 1);

    press(&payload(true), &inside, &hitbox(row, wide), &mut app);
    assert_eq!(
        rt.take_dispatched(),
        vec![(
            9,
            UiAction {
                key: 3,
                arg: 1001,
                clicks: 1,
                modifiers: 0,
            }
        )]
    );
    assert_eq!(app[0x5f0], 0);
}
