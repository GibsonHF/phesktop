//! Platform-specific loaded-library path resolution and graceful Discord termination helpers.

use std::env;
use std::fs;
#[cfg(any(unix, test))]
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};

fn loader_filename() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "libphencord.dylib"
    }
    #[cfg(target_os = "windows")]
    {
        "phencord.dll"
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        "libphencord.so"
    }
}

/// Resolves the live loaded path of our own `libphencord.{dylib,so}` / `phencord.dll` binary,
/// falling back to the executable directory, and refusing symlinks.
pub(super) fn current_loader_path() -> Result<PathBuf> {
    let resolved = resolve_loaded_module_path().or_else(|| {
        env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join(loader_filename())))
    });
    let path = resolved.context("could not resolve live Phencord loader library path")?;
    let meta = fs::symlink_metadata(&path)
        .with_context(|| format!("live loader library missing at {}", path.display()))?;
    if meta.file_type().is_symlink() {
        bail!(
            "refusing to overwrite symlinked loader library at {}",
            path.display()
        );
    }
    if !meta.is_file() {
        bail!(
            "live loader library path is not a regular file: {}",
            path.display()
        );
    }
    Ok(path)
}

#[cfg(unix)]
fn resolve_loaded_module_path() -> Option<PathBuf> {
    use std::ffi::{c_void, CStr};

    // Anchor symbol guaranteed to reside inside `libphencord.{dylib,so}`.
    let sym = resolve_loaded_module_path as *const () as *const c_void;
    // SAFETY: `Dl_info` is a POD C struct populated by `dladdr` for a valid code address in this library.
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    // SAFETY: `sym` points to this function; `dladdr` writes null-terminated path to `info.dli_fname`.
    let ok = unsafe { libc::dladdr(sym, &mut info) };
    if ok == 0 || info.dli_fname.is_null() {
        return None;
    }
    // SAFETY: `info.dli_fname` is a valid NUL-terminated C string returned by `dladdr`.
    let cstr = unsafe { CStr::from_ptr(info.dli_fname) };
    let raw = PathBuf::from(cstr.to_string_lossy().into_owned());
    let path = if raw.is_absolute() {
        raw
    } else {
        anchor_relative_path(raw, &env::current_dir().ok()?)
    };
    if !path.is_absolute() {
        return None;
    }
    let name = path.file_name()?.to_string_lossy();
    if name == loader_filename() && path.exists() {
        Some(path)
    } else {
        None
    }
}

/// Anchors a relative path against `cwd` and lexically normalizes `.`/`..` components without
/// resolving a final symlink so the caller's `symlink_metadata` check still catches symlinks.
#[cfg(unix)]
pub(super) fn anchor_relative_path(path: PathBuf, cwd: &Path) -> PathBuf {
    use std::path::Component;

    let joined = if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    };
    let mut normalized = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

#[cfg(target_os = "windows")]
fn resolve_loaded_module_path() -> Option<PathBuf> {
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStringExt;
    use std::ptr;

    const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x0000_0004;
    const GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT: u32 = 0x0000_0002;

    // SAFETY: Standard Windows SDK `kernel32.dll` symbol declarations matching Win32 ABI.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleExW(flags: u32, name: *const c_void, hmod: *mut *mut c_void) -> i32;
        fn GetModuleFileNameW(hmod: *mut c_void, buf: *mut u16, size: u32) -> u32;
    }

    let sym = resolve_loaded_module_path as *const () as *const c_void;
    let mut hmod: *mut c_void = ptr::null_mut();
    // SAFETY: `sym` resides in `phencord.dll`; `UNCHANGED_REFCOUNT` does not need `FreeLibrary`.
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            sym,
            &mut hmod,
        )
    };
    if ok == 0 || hmod.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 32_768];
    // SAFETY: `buf` is writable UTF-16 storage of length `buf.len()`.
    let len = unsafe { GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    let raw = PathBuf::from(OsString::from_wide(&buf[..len]));
    let clean = phencord_common::windows_shell::strip_verbatim_prefix(&raw);
    let name = clean.file_name()?.to_string_lossy();
    if name.eq_ignore_ascii_case(loader_filename()) && clean.exists() {
        Some(clean)
    } else {
        None
    }
}

/// Resolves the Discord executable (or enclosing `.app` bundle on macOS) to relaunch after exit.
pub(super) fn current_relaunch_target() -> Result<PathBuf> {
    let exe = env::current_exe().context("could not resolve current Discord executable")?;
    #[cfg(target_os = "macos")]
    {
        if let Some(app) = enclosing_macos_app_bundle(&exe) {
            return Ok(app);
        }
        Ok(exe)
    }
    #[cfg(target_os = "windows")]
    {
        Ok(phencord_common::windows_shell::strip_verbatim_prefix(&exe))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Ok(resolve_linux_relaunch_target(&exe))
    }
}

/// On patched Linux installs, Discord runs via a wrapper script that exports `LD_PRELOAD` and
/// execs `<exe>.phencord-orig`. When `current_exe()` points at `<exe>.phencord-orig` and the
/// sibling regular non-symlink wrapper exists, relaunch the wrapper so `LD_PRELOAD` stays intact.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
pub(super) fn resolve_linux_relaunch_target(exe: &Path) -> PathBuf {
    if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
        if let Some(wrapper_name) = name.strip_suffix(".phencord-orig") {
            if !wrapper_name.is_empty() {
                let wrapper = exe.with_file_name(wrapper_name);
                if fs::symlink_metadata(&wrapper)
                    .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
                {
                    return wrapper;
                }
            }
        }
    }
    exe.to_path_buf()
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn enclosing_macos_app_bundle(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let app_bundle = contents_dir.parent()?;
    if app_bundle.extension().and_then(|e| e.to_str()) == Some("app") {
        Some(app_bundle.to_path_buf())
    } else {
        None
    }
}

/// Triggers a graceful Discord application exit with a 4-second watchdog fallback.
pub(super) fn request_graceful_quit() {
    let _ = std::thread::Builder::new()
        .name("phencord-quit-watchdog".to_owned())
        .spawn(|| {
            std::thread::sleep(Duration::from_secs(4));
            std::process::exit(0);
        });

    #[cfg(target_os = "macos")]
    {
        use std::ffi::{c_char, c_void};
        use std::ptr;

        #[link(name = "AppKit", kind = "framework")]
        #[link(name = "objc")]
        extern "C" {
            fn objc_getClass(name: *const c_char) -> *mut c_void;
            fn sel_registerName(name: *const c_char) -> *mut c_void;
            fn objc_msgSend();
            static _dispatch_main_q: c_void;
            fn dispatch_async_f(
                queue: *const c_void,
                context: *mut c_void,
                work: unsafe extern "C" fn(*mut c_void),
            );
        }

        unsafe extern "C" fn terminate_on_main(_ctx: *mut c_void) {
            // SAFETY: Dispatched onto `_dispatch_main_q`; terminates `NSApplication` cleanly.
            unsafe {
                let app_cls = objc_getClass(c"NSApplication".as_ptr());
                if app_cls.is_null() {
                    std::process::exit(0);
                }
                let shared_fn: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                    std::mem::transmute(objc_msgSend as *const ());
                let app = shared_fn(app_cls, sel_registerName(c"sharedApplication".as_ptr()));
                if app.is_null() {
                    std::process::exit(0);
                }
                let term_fn: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
                    std::mem::transmute(objc_msgSend as *const ());
                term_fn(
                    app,
                    sel_registerName(c"terminate:".as_ptr()),
                    ptr::null_mut(),
                );
            }
        }

        // SAFETY: Enqueues `terminate_on_main` onto the main dispatch queue.
        unsafe {
            dispatch_async_f(
                &_dispatch_main_q as *const c_void,
                ptr::null_mut(),
                terminate_on_main,
            );
        }
    }

    #[cfg(target_os = "windows")]
    {
        use std::ffi::c_void;

        const WM_CLOSE: u32 = 0x0010;
        // SAFETY: Standard Windows SDK `user32.dll` symbol declarations matching Win32 ABI.
        #[link(name = "user32")]
        unsafe extern "system" {
            fn IsWindow(hwnd: *mut c_void) -> i32;
            fn PostMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> i32;
        }

        #[cfg(not(test))]
        let hwnd = crate::native_input::attached_hwnd();
        #[cfg(test)]
        let hwnd: *mut c_void = std::ptr::null_mut();

        if !hwnd.is_null() {
            // SAFETY: `IsWindow` guards `PostMessageW(WM_CLOSE)` on Discord's top-level window.
            unsafe {
                if IsWindow(hwnd) != 0 {
                    let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    return;
                }
            }
        }
        std::process::exit(0);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // SAFETY: Sends `SIGTERM` to own process ID for graceful shutdown.
        unsafe {
            let _ = libc::kill(std::process::id() as libc::pid_t, libc::SIGTERM);
        }
    }
}
