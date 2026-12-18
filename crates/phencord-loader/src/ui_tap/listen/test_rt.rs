//! Thread-local test runtime hooks for `ui_tap::listen`, allowing parallel unit tests to verify
//! `Hitbox::is_hovered`, `App::propagate_event`, active-plugin gating, and dispatched `UiAction`s.

use std::cell::RefCell;
use std::ffi::c_void;

use crate::plugins::api::UiAction;

#[derive(Default)]
struct State {
    enabled: bool,
    hovered: bool,
    propagate_off: Option<usize>,
    plugin_active: bool,
    dispatched: Vec<(usize, UiAction)>,
}

thread_local! {
    static RT: RefCell<State> = RefCell::new(State::default());
}

pub(super) struct Guard;

impl Guard {
    pub(super) fn install(
        hovered: bool,
        propagate_off: Option<usize>,
        plugin_active: bool,
    ) -> Self {
        RT.with(|r| {
            let mut s = r.borrow_mut();
            s.enabled = true;
            s.hovered = hovered;
            s.propagate_off = propagate_off;
            s.plugin_active = plugin_active;
            s.dispatched.clear();
        });
        Self
    }

    pub(super) fn set_hovered(&self, hovered: bool) {
        RT.with(|r| r.borrow_mut().hovered = hovered);
    }

    pub(super) fn set_active(&self, active: bool) {
        RT.with(|r| r.borrow_mut().plugin_active = active);
    }

    pub(super) fn take_dispatched(&self) -> Vec<(usize, UiAction)> {
        RT.with(|r| std::mem::take(&mut r.borrow_mut().dispatched))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        RT.with(|r| *r.borrow_mut() = State::default());
    }
}

pub(super) fn try_hovered(_hitbox: *const c_void, _window: *mut c_void) -> Option<bool> {
    RT.with(|r| {
        let s = r.borrow();
        s.enabled.then_some(s.hovered)
    })
}

pub(super) fn try_propagate_off() -> Option<Option<usize>> {
    RT.with(|r| {
        let s = r.borrow();
        s.enabled.then_some(s.propagate_off)
    })
}

pub(super) fn try_is_active(_plugin: usize) -> Option<bool> {
    RT.with(|r| {
        let s = r.borrow();
        s.enabled.then_some(s.plugin_active)
    })
}

pub(super) fn try_dispatch(plugin: usize, action: UiAction) -> bool {
    RT.with(|r| {
        let mut s = r.borrow_mut();
        if !s.enabled {
            return false;
        }
        if s.plugin_active {
            s.dispatched.push((plugin, action));
        }
        true
    })
}
