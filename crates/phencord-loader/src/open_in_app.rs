//! OS-native external URL launcher hook for `OpenInApp` (`openInApp`).
//!
//! Strictly lazy: attaches zero hooks until `OpenInApp` is enabled.
//! - macOS: swizzles `-[NSWorkspace openURL:]` and transparently falls back to the original
//!   HTTPS URL if the target desktop app scheme is not installed.
//! - Windows: redirects the import slot of `shell32!ShellExecuteW` in Discord's executable, the
//!   function Discord opens every link with. The export itself can start with a forwarding jump
//!   that leaves no room for an inline hook (Windows 11 build 28000). A scheme no program is
//!   registered for keeps the web link.

/// Records where the Windows hook would go. Attaches nothing.
pub fn init(base_live: usize, sigs: &phencord_sigscan::PluginHookSigs) {
    #[cfg(all(target_os = "windows", not(test)))]
    windows::init(base_live, &sigs.shell_execute_slot_rvas);
    #[cfg(not(all(target_os = "windows", not(test))))]
    let _ = (base_live, sigs);
}

/// Synchronizes native URL rewriting hooks with the current `OpenInApp` enabled state.
#[cfg_attr(test, allow(dead_code))]
pub fn sync_active(enabled: bool) {
    #[cfg(all(target_os = "macos", not(test)))]
    macos::sync_active(enabled);
    #[cfg(all(target_os = "windows", not(test)))]
    windows::sync_active(enabled);
    #[cfg(not(all(any(target_os = "macos", target_os = "windows"), not(test))))]
    let _ = enabled;
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_void, CStr, CString};
    #[cfg(not(test))]
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    #[cfg(not(test))]
    use std::sync::{Mutex, PoisonError};

    pub(super) type OpenUrlFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> u8;

    #[cfg(not(test))]
    static HOOKED: AtomicBool = AtomicBool::new(false);
    #[cfg(not(test))]
    static ATTACH_LOCK: Mutex<()> = Mutex::new(());
    #[cfg(not(test))]
    static ORIG_OPEN_URL: AtomicUsize = AtomicUsize::new(0);

    #[link(name = "AppKit", kind = "framework")]
    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        #[cfg(not(test))]
        fn class_getInstanceMethod(cls: *mut c_void, sel: *mut c_void) -> *mut c_void;
        #[cfg(not(test))]
        fn method_getImplementation(method: *mut c_void) -> *const c_void;
        #[cfg(not(test))]
        fn method_setImplementation(method: *mut c_void, imp: *const c_void) -> *const c_void;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    pub(super) struct AutoreleasePool(*mut c_void);

    impl AutoreleasePool {
        /// Pushes a thread-local Objective-C autorelease pool that drains on drop.
        ///
        /// # Safety
        /// Nested pools on the same thread must be dropped in strict LIFO order and on the
        /// thread that created them; dropping out of order triggers `SIGABRT` in `libobjc`.
        #[inline]
        pub(super) unsafe fn new() -> Self {
            // SAFETY: Paired with `objc_autoreleasePoolPop` in `Drop` on the same thread.
            Self(unsafe { objc_autoreleasePoolPush() })
        }
    }

    impl Drop for AutoreleasePool {
        fn drop(&mut self) {
            // SAFETY: `self.0` is the token returned by `objc_autoreleasePoolPush` on this thread.
            unsafe { objc_autoreleasePoolPop(self.0) };
        }
    }

    #[inline]
    pub(super) unsafe fn sel(name: &CStr) -> *mut c_void {
        // SAFETY: `name` is a NUL-terminated static selector name.
        unsafe { sel_registerName(name.as_ptr()) }
    }

    pub(super) fn is_http_scheme(uri: &str) -> bool {
        uri.split_once(':').is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
        })
    }

    pub(super) unsafe fn nsurl_to_rust(ns_url: *mut c_void) -> Option<String> {
        if ns_url.is_null() {
            return None;
        }
        // SAFETY: Sending `-[NSURL absoluteString]` and `-[NSString UTF8String]` on a valid `NSURL*`.
        let cstr = unsafe {
            let msg0: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let abs = msg0(ns_url, sel(c"absoluteString"));
            if abs.is_null() {
                return None;
            }
            let utf8: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const c_char =
                std::mem::transmute(objc_msgSend as *const ());
            utf8(abs, sel(c"UTF8String"))
        };
        if cstr.is_null() {
            return None;
        }
        let raw = cstr.cast::<u8>();
        let mut len = 0usize;
        // SAFETY: `cstr` is a NUL-terminated UTF-8 buffer bounded to 4096 bytes.
        unsafe {
            while len < 4096 && *raw.add(len) != 0 {
                len += 1;
            }
            std::str::from_utf8(std::slice::from_raw_parts(raw, len))
                .ok()
                .map(str::to_owned)
        }
    }

    pub(super) unsafe fn rust_to_nsurl(url: &str) -> *mut c_void {
        let Ok(cstr) = CString::new(url) else {
            return std::ptr::null_mut();
        };
        // SAFETY: Calling `+[NSString stringWithUTF8String:]` and `+[NSURL URLWithString:]` with valid NUL-terminated C string.
        unsafe {
            let ns_str_cls = objc_getClass(c"NSString".as_ptr());
            let ns_url_cls = objc_getClass(c"NSURL".as_ptr());
            if ns_str_cls.is_null() || ns_url_cls.is_null() {
                return std::ptr::null_mut();
            }
            let mk_str: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let ns_str = mk_str(ns_str_cls, sel(c"stringWithUTF8String:"), cstr.as_ptr());
            if ns_str.is_null() {
                return std::ptr::null_mut();
            }
            let mk_url: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            mk_url(ns_url_cls, sel(c"URLWithString:"), ns_str)
        }
    }

    /// Queries `-[NSWorkspace URLForApplicationToOpenURL:]` so unregistered custom schemes do
    /// not trigger LaunchServices' modal alert before falling back to the original web link.
    pub(super) unsafe fn workspace_has_handler(workspace: *mut c_void, ns_url: *mut c_void) -> bool {
        if workspace.is_null() || ns_url.is_null() {
            return false;
        }
        // SAFETY: `workspace` is an `NSWorkspace*` and `ns_url` is a live `NSURL*`.
        let app_url = unsafe {
            let msg: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            msg(workspace, sel(c"URLForApplicationToOpenURL:"), ns_url)
        };
        !app_url.is_null()
    }

    pub(super) fn open_rewritten_or_fallback<'a, T: Copy>(
        rewritten: Option<&'a str>,
        orig_url: T,
        mut make_url: impl FnMut(&'a str) -> Option<T>,
        mut has_app: impl FnMut(T) -> bool,
        mut open: impl FnMut(T) -> u8,
    ) -> u8 {
        if let Some(target_uri) = rewritten {
            if let Some(native_url) = make_url(target_uri) {
                if is_http_scheme(target_uri) || has_app(native_url) {
                    let ok = open(native_url);
                    if ok != 0 {
                        return ok;
                    }
                } else {
                    log::info!(
                        "open_in_app: no macOS app registered for {target_uri:.16}..., opening original URL"
                    );
                }
            }
        }
        open(orig_url)
    }

    pub(super) unsafe fn handle_open_url(
        this: *mut c_void,
        cmd: *mut c_void,
        ns_url: *mut c_void,
        orig: OpenUrlFn,
    ) -> u8 {
        // SAFETY: `_pool` stays in this stack frame and drops in LIFO order on this thread.
        let _pool = unsafe { AutoreleasePool::new() };
        let rewritten = std::panic::catch_unwind(|| {
            // SAFETY: `ns_url` is the `NSURL*` argument passed to `-[NSWorkspace openURL:]`.
            let raw = unsafe { nsurl_to_rust(ns_url) }?;
            crate::plugins::network_urls::rewrite_external_url_if_active(&raw)
        })
        .ok()
        .flatten();

        open_rewritten_or_fallback(
            rewritten.as_deref(),
            ns_url,
            |uri| {
                // SAFETY: `uri` is a UTF-8 URL string; returns an autoreleased `NSURL*` in `_pool`.
                let ptr = unsafe { rust_to_nsurl(uri) };
                (!ptr.is_null()).then_some(ptr)
            },
            |native_url| {
                // SAFETY: `this` is the `NSWorkspace*` receiver and `native_url` is a live `NSURL*`.
                unsafe { workspace_has_handler(this, native_url) }
            },
            |url| {
                // SAFETY: Calling original `-[NSWorkspace openURL:]` IMP with valid receiver/`NSURL*`.
                unsafe { orig(this, cmd, url) }
            },
        )
    }

    #[cfg(not(test))]
    unsafe extern "C" fn swizzled_open_url(
        this: *mut c_void,
        cmd: *mut c_void,
        ns_url: *mut c_void,
    ) -> u8 {
        let orig_raw = ORIG_OPEN_URL.load(Ordering::Acquire);
        if orig_raw == 0 {
            return 0;
        }
        // SAFETY: `ORIG_OPEN_URL` was stored with Release ordering before `method_setImplementation`.
        let orig: OpenUrlFn = unsafe { std::mem::transmute(orig_raw) };
        // SAFETY: Forwarding live `-[NSWorkspace openURL:]` arguments and original IMP.
        unsafe { handle_open_url(this, cmd, ns_url, orig) }
    }

    #[cfg(not(test))]
    pub fn sync_active(enabled: bool) {
        if !enabled || HOOKED.load(Ordering::Acquire) {
            return;
        }
        let _guard = ATTACH_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        if HOOKED.load(Ordering::Acquire) {
            return;
        }
        // SAFETY: Swizzling `-[NSWorkspace openURL:]` after publishing original IMP into `ORIG_OPEN_URL`.
        unsafe {
            let cls = objc_getClass(c"NSWorkspace".as_ptr());
            if cls.is_null() {
                return;
            }
            let method = class_getInstanceMethod(cls, sel(c"openURL:"));
            if method.is_null() {
                return;
            }
            let orig = method_getImplementation(method);
            if orig.is_null() {
                return;
            }
            ORIG_OPEN_URL.store(orig as usize, Ordering::Release);
            let _ = method_setImplementation(method, swizzled_open_url as *const c_void);
            HOOKED.store(true, Ordering::Release);
            log::info!("open_in_app: lazily swizzled -[NSWorkspace openURL:]");
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
#[path = "open_in_app_tests.rs"]
mod macos_tests;

#[cfg(all(target_os = "windows", not(test)))]
mod windows {
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Mutex, PoisonError};

    use phencord_common::health::{self, HookState};

    type ShellExecuteWFn = unsafe extern "system" fn(
        *mut c_void,
        *const u16,
        *const u16,
        *const u16,
        *const u16,
        i32,
    ) -> isize;

    static HOOKED: AtomicBool = AtomicBool::new(false);
    static ATTACH_LOCK: Mutex<()> = Mutex::new(());
    static ORIG_SHELL_EXECUTE_W: AtomicUsize = AtomicUsize::new(0);
    /// Live addresses of Discord's import slots for `shell32!ShellExecuteW`, set once at boot.
    static SHELL_EXECUTE_SLOTS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

    thread_local! {
        static IN_SHELL_EXEC: Cell<bool> = const { Cell::new(false) };
    }

    struct ExecReentrancyGuard;

    impl ExecReentrancyGuard {
        fn enter() -> Option<Self> {
            IN_SHELL_EXEC.with(|flag| {
                if flag.get() {
                    None
                } else {
                    flag.set(true);
                    Some(Self)
                }
            })
        }
    }

    impl Drop for ExecReentrancyGuard {
        fn drop(&mut self) {
            IN_SHELL_EXEC.with(|flag| flag.set(false));
        }
    }

    unsafe fn wide_to_rust_capped(ptr: *const u16, max_units: usize) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        // SAFETY: `ptr` is a NUL-terminated Win32 UTF-16 string bounded by `max_units`.
        let slice = unsafe {
            while len < max_units && *ptr.add(len) != 0 {
                len += 1;
            }
            if len == 0 {
                return None;
            }
            std::slice::from_raw_parts(ptr, len)
        };
        String::from_utf16(slice).ok()
    }

    /// Without a program for the scheme Windows offers to look for an app and the link is lost, so
    /// such a link keeps its web address. Web addresses always have a handler.
    fn has_handler(uri: &str) -> bool {
        let Some((scheme, _)) = uri.split_once(':') else {
            return false;
        };
        matches!(scheme, "http" | "https")
            || winreg::RegKey::predef(winreg::enums::HKEY_CLASSES_ROOT)
                .open_subkey(scheme)
                .and_then(|key| key.get_raw_value("URL Protocol"))
                .is_ok()
    }

    /// Discord opens every link with `ShellExecuteW(NULL, "open", url, "", "", SW_SHOWDEFAULT)`.
    unsafe extern "system" fn detour_shell_execute_w(
        hwnd: *mut c_void,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize {
        let target = ORIG_SHELL_EXECUTE_W.load(Ordering::Acquire);
        if target == 0 {
            return 0;
        }
        // SAFETY: `ORIG_SHELL_EXECUTE_W` holds the `ShellExecuteW` pointer the import slot had.
        let orig: ShellExecuteWFn = unsafe { std::mem::transmute(target) };

        let Some(_reentrancy) = ExecReentrancyGuard::enter() else {
            // SAFETY: Re-entrant call forwards directly to original `ShellExecuteW`.
            return unsafe {
                orig(hwnd, lp_operation, lp_file, lp_parameters, lp_directory, n_show_cmd)
            };
        };

        let rewritten = std::panic::catch_unwind(|| {
            // SAFETY: `lp_file` is the NUL-terminated UTF-16 target passed to `ShellExecuteW`.
            let raw = unsafe { wide_to_rust_capped(lp_file, 4096) }?;
            if !(raw.starts_with("https://") || raw.starts_with("http://")) {
                return None;
            }
            let uri = crate::plugins::network_urls::rewrite_external_url_if_active(&raw)?;
            if has_handler(&uri) {
                Some(uri)
            } else {
                log::info!("open_in_app: no program for {uri:.12}..., opening the web link");
                None
            }
        })
        .ok()
        .flatten();

        if let Some(uri) = rewritten {
            let wide: Vec<u16> = uri.encode_utf16().chain(Some(0)).collect();
            // SAFETY: `wide` is NUL-terminated UTF-16 and lives across the call.
            let res = unsafe {
                orig(
                    hwnd,
                    lp_operation,
                    wide.as_ptr(),
                    lp_parameters,
                    lp_directory,
                    n_show_cmd,
                )
            };
            if res > 32 {
                return res;
            }
        }
        // SAFETY: Forwarding the original arguments to `ShellExecuteW`.
        unsafe {
            orig(
                hwnd,
                lp_operation,
                lp_file,
                lp_parameters,
                lp_directory,
                n_show_cmd,
            )
        }
    }

    /// Records where Discord's import slots for `ShellExecuteW` live. Nothing is changed yet.
    pub fn init(base_live: usize, slot_rvas: &[u64]) {
        let mut slots = SHELL_EXECUTE_SLOTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *slots = slot_rvas
            .iter()
            .map(|&rva| base_live.wrapping_add(rva as usize))
            .collect();
    }

    pub fn sync_active(enabled: bool) {
        if !enabled || HOOKED.load(Ordering::Acquire) {
            return;
        }
        let _guard = ATTACH_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        if HOOKED.load(Ordering::Acquire) {
            return;
        }
        let slots = SHELL_EXECUTE_SLOTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut hooked = 0usize;
        for slot in slots {
            // SAFETY: `slot` is an import table slot of Discord's executable that the loader filled
            // with `ShellExecuteW`, and the detour has the same signature.
            match unsafe {
                phencord_hook::slot::hook_pointer_slot(
                    slot,
                    detour_shell_execute_w as *const () as usize,
                    &ORIG_SHELL_EXECUTE_W,
                )
            } {
                Ok(()) => hooked += 1,
                Err(e) => log::warn!("open_in_app: import slot {slot:#x} not redirected: {e}"),
            }
        }
        if hooked > 0 {
            HOOKED.store(true, Ordering::Release);
            log::info!("open_in_app: redirected {hooked} ShellExecuteW import slot(s)");
            health::set_subsystem("open_in_app", HookState::Active, "links pass Phencord");
        } else {
            log::warn!("open_in_app: ShellExecuteW import slot not found, links open unchanged");
            health::set_subsystem(
                "open_in_app",
                HookState::Failed,
                "ShellExecuteW slot not found",
            );
        }
    }
}
