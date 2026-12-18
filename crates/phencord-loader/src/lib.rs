//! `libphencord.dylib` / `libphencord.so` / `phencord.dll`
//!
//! Cross-platform Desktop injected library for Discord Phoenix (`macos`, `linux`, `windows`
//! on `aarch64` and `x86_64`).

pub(crate) mod actions;
#[forbid(unsafe_code)]
mod boot_gate;
mod bootstrap;
mod cef_embed;
mod gpui;
pub(crate) mod menus;
pub(crate) mod narrator;
mod native_input;
pub(crate) mod open_in_app;
pub(crate) mod plugin_bus;
pub(crate) mod plugins;
#[forbid(unsafe_code)]
pub(crate) mod rpc_ipc;
pub(crate) mod self_update;
mod settings;
#[cfg_attr(not(target_os = "windows"), forbid(unsafe_code))]
pub(crate) mod spotify;
pub(crate) mod system_badge;
mod theme_hook;
pub(crate) mod ui_tap;
#[forbid(unsafe_code)]
mod watcher;
#[cfg(test)]
#[forbid(unsafe_code)]
mod watcher_fs_tests;
#[cfg(test)]
#[forbid(unsafe_code)]
mod watcher_own_tests;
#[cfg(test)]
#[forbid(unsafe_code)]
mod watcher_tests;
#[cfg(windows)]
pub(crate) mod win_pipe;
#[cfg(all(test, windows))]
pub(crate) mod win_pipe_test;

pub(crate) use bootstrap::apply_all_user_config;
pub(crate) use plugins::fakenitro;
pub(crate) use watcher::{mark_self_config_write, restore_self_config_write};

use std::panic::{self, AssertUnwindSafe};

#[cfg(unix)]
#[used]
#[cfg_attr(target_vendor = "apple", link_section = "__DATA,__mod_init_func")]
#[cfg_attr(not(target_vendor = "apple"), link_section = ".init_array")]
static CONSTRUCTOR: extern "C" fn() = unix_init;

#[cfg(unix)]
extern "C" fn unix_init() {
    if cfg!(test) {
        return;
    }
    if !boot_gate::is_host_process() {
        return;
    }
    boot_gate::leave_children_alone();
    let _ = panic::catch_unwind(AssertUnwindSafe(bootstrap::bootstrap_entry));
}

/// Exported anchor symbol referenced by the patched Windows PE Import Table so `ntdll`
/// statically loads `phencord.dll` before `DiscordDevelopment.exe`'s entry point runs.
#[cfg(windows)]
#[no_mangle]
pub extern "C" fn phencord_entry() {}

/// Windows DLL entry point invoked by the OS loader.
///
/// # Safety
/// Must only be called by the Windows loader according to the `DllMain` contract.
#[cfg(windows)]
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    module: *mut std::ffi::c_void,
    reason: u32,
    _reserved: *mut std::ffi::c_void,
) -> i32 {
    if cfg!(test) {
        return 1;
    }
    const DLL_PROCESS_ATTACH: u32 = 1;

    #[link(name = "kernel32")]
    extern "system" {
        fn DisableThreadLibraryCalls(h: *mut std::ffi::c_void) -> i32;
        fn GetCurrentThread() -> *mut std::ffi::c_void;
        fn QueueUserAPC(
            pfn: unsafe extern "system" fn(usize),
            thread: *mut std::ffi::c_void,
            data: usize,
        ) -> u32;
    }

    unsafe extern "system" fn apc_entry(_: usize) {
        let _ = panic::catch_unwind(AssertUnwindSafe(bootstrap::bootstrap_entry));
    }

    if reason == DLL_PROCESS_ATTACH {
        unsafe {
            DisableThreadLibraryCalls(module);
            QueueUserAPC(apc_entry, GetCurrentThread(), 0);
        }
    }
    1
}
