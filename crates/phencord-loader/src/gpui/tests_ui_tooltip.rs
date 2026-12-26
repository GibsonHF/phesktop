use crate::ui_tap::{free_bytes, owned_copy, AllocGuard};

use super::own_hover_style;

const SIZE: usize = 0x280;

struct ArenaElement {
    base_style: *mut u8,
    hover_style: *mut u8,
}

impl Drop for ArenaElement {
    fn drop(&mut self) {
        for style in [self.base_style, self.hover_style] {
            if !style.is_null() {
                unsafe { free_bytes(style, SIZE, 8) };
            }
        }
    }
}

fn element() -> ArenaElement {
    let default_style = [7u8; SIZE];
    ArenaElement {
        base_style: unsafe { owned_copy(default_style.as_ptr(), SIZE) }.unwrap(),
        hover_style: std::ptr::null_mut(),
    }
}

#[test]
fn hover_style_and_base_style_are_each_freed_once() {
    let guard = AllocGuard::install();
    let mut target = element();
    let hover =
        unsafe { own_hover_style(&raw mut target.hover_style, target.base_style, SIZE) }.unwrap();
    assert_ne!(hover, target.base_style);
    assert_eq!(hover, target.hover_style);
    assert_eq!(unsafe { std::slice::from_raw_parts(hover, SIZE) }, [7u8; SIZE]);

    drop(target);
    assert_eq!(guard.stats(), (2, 2, 0, 0));
}

#[test]
fn an_existing_hover_style_is_left_alone() {
    let guard = AllocGuard::install();
    let mut target = element();
    let slot = &raw mut target.hover_style;
    let first = unsafe { own_hover_style(slot, target.base_style, SIZE) }.unwrap();
    assert!(unsafe { own_hover_style(slot, target.base_style, SIZE) }.is_none());
    assert_eq!(target.hover_style, first);

    drop(target);
    assert_eq!(guard.stats(), (2, 2, 0, 0));
}
