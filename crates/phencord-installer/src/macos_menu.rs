//! Native macOS application menu bar for `Phencord Installer`.
//!
//! `tao` 0.38 does not install a default `NSMenu`, so standard macOS shortcuts (`Cmd+Q`, `Cmd+W`,
//! `Cmd+H`, and `Cmd+C/V/X/A/Z` in text inputs) are otherwise ignored by AppKit. Building the
//! standard menu bar via `muda` restores native macOS shortcuts across all keyboard layouts
//! without any `unsafe` code in this crate.

use std::cell::RefCell;
use std::sync::Arc;

use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tao::event_loop::EventLoopProxy;

use crate::UiEvent;

const MENU_QUIT_ID: &str = "phencord.quit";
const MENU_CLOSE_ID: &str = "phencord.close";

thread_local! {
    static APP_MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

/// Installs a standard macOS menu bar (`App`, `File`, `Edit`) on `NSApp` so `Cmd+Q`, `Cmd+W`,
/// `Cmd+H`, and clipboard/undo shortcuts work natively while routing Quit/Close through the
/// `UiEvent::Quit` in-flight mutation guard.
pub fn install_default_menu(proxy: EventLoopProxy<UiEvent>) {
    let menu = Menu::new();
    let quit_item = MenuItem::with_id(
        MENU_QUIT_ID,
        "Quit Phencord Installer",
        true,
        Some(Accelerator::new(Modifiers::META, Code::KeyQ)),
    );
    let close_item = MenuItem::with_id(
        MENU_CLOSE_ID,
        "Close Window",
        true,
        Some(Accelerator::new(Modifiers::META, Code::KeyW)),
    );

    let app_menu = Submenu::with_items(
        "Phencord Installer",
        true,
        &[
            &PredefinedMenuItem::hide(Some("Hide Phencord Installer")),
            &PredefinedMenuItem::hide_others(Some("Hide Others")),
            &PredefinedMenuItem::show_all(Some("Show All")),
            &PredefinedMenuItem::separator(),
            &quit_item,
        ],
    );
    let file_menu = Submenu::with_items("File", true, &[&close_item]);
    let edit_menu = Submenu::with_items(
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(Some("Undo")),
            &PredefinedMenuItem::redo(Some("Redo")),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::cut(Some("Cut")),
            &PredefinedMenuItem::copy(Some("Copy")),
            &PredefinedMenuItem::paste(Some("Paste")),
            &PredefinedMenuItem::select_all(Some("Select All")),
        ],
    );

    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == MENU_QUIT_ID || event.id == MENU_CLOSE_ID {
            let _ = proxy.send_event(UiEvent::Quit);
        }
    })));

    if let (Ok(app), Ok(file), Ok(edit)) = (app_menu, file_menu, edit_menu) {
        let _ = menu.append_items(&[&app, &file, &edit]);
        menu.init_for_nsapp();
        APP_MENU.with(|slot| {
            *slot.borrow_mut() = Some(menu);
        });
    }
}
