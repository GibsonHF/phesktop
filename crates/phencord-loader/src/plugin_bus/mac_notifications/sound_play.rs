//! AppKit `NSSound` scaled playback helper for macOS notification volume scaling.
//!
//! Resolves staged files from `~/Library/Sounds/<raw_name>` first (where Discord Phoenix copies
//! `discord-phoenix-discord_<name>-<16hex>.m4a`), then falls back to `NSBundle.mainBundle`
//! (trying both the raw name and normalized bundle resource stem such as `discord_message1`).

use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::ptr;
use std::sync::{LazyLock, Mutex, PoisonError};

use super::super::alert_queue::{
    bundle_sound_resource_name, is_safe_bundle_sound_filename, resolve_staged_library_sound_path,
};

const SOUND_RING_SLOTS: usize = 4;

struct ActiveSoundRing {
    slots: [usize; SOUND_RING_SLOTS],
    next: usize,
}

static SOUND_RING: LazyLock<Mutex<ActiveSoundRing>> = LazyLock::new(|| {
    Mutex::new(ActiveSoundRing {
        slots: [0; SOUND_RING_SLOTS],
        next: 0,
    })
});

#[link(name = "AppKit", kind = "framework")]
#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

pub(super) struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    /// # Safety
    /// Must be dropped in LIFO order on the same thread that created it.
    #[inline]
    pub(super) unsafe fn new() -> Self {
        // SAFETY: Paired with `objc_autoreleasePoolPop` in `Drop` on the same thread.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        // SAFETY: `self.0` was returned by `objc_autoreleasePoolPush` on this thread.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

#[inline]
pub(super) unsafe fn sel(name: &CStr) -> *mut c_void {
    // SAFETY: `name` is a static NUL-terminated ObjC selector name.
    unsafe { sel_registerName(name.as_ptr()) }
}

pub(super) unsafe fn nsstring_to_rust(ns_str: *mut c_void) -> Option<String> {
    if ns_str.is_null() {
        return None;
    }
    // SAFETY: Sending `-[NSString UTF8String]` to a live `NSString*` inside an autorelease pool.
    let cstr = unsafe {
        let msg: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const c_char =
            std::mem::transmute(objc_msgSend as *const ());
        msg(ns_str, sel(c"UTF8String"))
    };
    if cstr.is_null() {
        return None;
    }
    let raw = cstr.cast::<u8>();
    let mut len = 0usize;
    // SAFETY: `cstr` is a NUL-terminated UTF-8 string bounded to 256 bytes.
    unsafe {
        while len < 256 && *raw.add(len) != 0 {
            len += 1;
        }
        std::str::from_utf8(std::slice::from_raw_parts(raw, len))
            .ok()
            .map(str::to_owned)
    }
}

unsafe fn rust_to_nsstring(s: &str) -> *mut c_void {
    let Ok(cstr) = CString::new(s) else {
        return ptr::null_mut();
    };
    // SAFETY: Invokes `+[NSString stringWithUTF8String:]` with a valid UTF-8 C string.
    unsafe {
        let cls = objc_getClass(c"NSString".as_ptr());
        if cls.is_null() {
            return ptr::null_mut();
        }
        let msg: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        msg(cls, sel(c"stringWithUTF8String:"), cstr.as_ptr())
    }
}

/// Searches `bundle` (`NSBundle*`) for `raw_name` or its normalized bundle stem (`discord_<name>`).
unsafe fn find_in_bundle(bundle: *mut c_void, raw_name: &str) -> *mut c_void {
    if bundle.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: Invokes `-[NSBundle pathForResource:ofType:]` inside an active autorelease pool.
    unsafe {
        let msg_path: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
        ) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
        let path_sel = sel(c"pathForResource:ofType:");

        let mut candidates = [Some(raw_name), bundle_sound_resource_name(raw_name)];
        if candidates[0] == candidates[1] {
            candidates[1] = None;
        }
        for name in candidates.into_iter().flatten() {
            let ns_name = rust_to_nsstring(name);
            if ns_name.is_null() {
                continue;
            }
            let p = msg_path(bundle, path_sel, ns_name, ptr::null_mut());
            if !p.is_null() {
                return p;
            }
            for ext in ["m4a", "caf"] {
                let ns_ext = rust_to_nsstring(ext);
                if !ns_ext.is_null() {
                    let p = msg_path(bundle, path_sel, ns_name, ns_ext);
                    if !p.is_null() {
                        return p;
                    }
                }
            }
        }
    }
    ptr::null_mut()
}

fn user_library_sounds_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library").join("Sounds"))
}

/// Resolves `raw_name` as an `NSString*` path, checking `sounds_dir/<raw_name>` first and
/// falling back to `bundle` (raw name or normalized `discord_<name>` stem).
unsafe fn resolve_ns_sound_path_in(
    sounds_dir: Option<&std::path::Path>,
    bundle: *mut c_void,
    raw_name: &str,
) -> *mut c_void {
    if let Some(dir) = sounds_dir {
        if let Some(path) = resolve_staged_library_sound_path(dir, raw_name) {
            if let Some(s) = path.to_str() {
                // SAFETY: Caller holds an active autorelease pool.
                let ns = unsafe { rust_to_nsstring(s) };
                if !ns.is_null() {
                    return ns;
                }
            }
        }
    }
    // SAFETY: Caller holds an active autorelease pool and valid `NSBundle*` (or null).
    unsafe { find_in_bundle(bundle, raw_name) }
}

/// Resolves `raw_name` as an `NSString*` path, checking `~/Library/Sounds/<raw_name>` first and
/// falling back to `NSBundle.mainBundle` (raw name or normalized `discord_<name>` stem).
unsafe fn resolve_ns_sound_path(raw_name: &str) -> *mut c_void {
    let dir = user_library_sounds_dir();
    // SAFETY: Queries `+[NSBundle mainBundle]` inside caller's autorelease pool.
    unsafe {
        let bundle_cls = objc_getClass(c"NSBundle".as_ptr());
        let bundle = if bundle_cls.is_null() {
            ptr::null_mut()
        } else {
            let msg0: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            msg0(bundle_cls, sel(c"mainBundle"))
        };
        resolve_ns_sound_path_in(dir.as_deref(), bundle, raw_name)
    }
}

/// Synchronously loads and starts playing `raw_name` at `volume` (`0.0..=1.0`) via `NSSound`.
///
/// Returns `true` only if the file resolved and `-[NSSound play]` returned `YES`; returns `false`
/// on any lookup or playback failure so the caller can fail open to the original OS sound.
pub(in super::super) fn try_play_scaled_sound(raw_name: &str, volume: f32) -> bool {
    if !is_safe_bundle_sound_filename(raw_name) || !volume.is_finite() || volume <= 0.0 {
        return false;
    }
    panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Scoped autorelease pool; thread-safe `NSSound` initialization and bounded ring.
        unsafe {
            let _pool = AutoreleasePool::new();
            let path = resolve_ns_sound_path(raw_name);
            if path.is_null() {
                return false;
            }
            let sound_cls = objc_getClass(c"NSSound".as_ptr());
            if sound_cls.is_null() {
                return false;
            }
            let msg0: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let msg_init: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, i8) -> *mut c_void =
                std::mem::transmute(objc_msgSend as *const ());
            let msg_f32: unsafe extern "C" fn(*mut c_void, *mut c_void, f32) =
                std::mem::transmute(objc_msgSend as *const ());
            let msg_bool0: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u8 =
                std::mem::transmute(objc_msgSend as *const ());
            let msg_void0: unsafe extern "C" fn(*mut c_void, *mut c_void) =
                std::mem::transmute(objc_msgSend as *const ());

            let alloc = msg0(sound_cls, sel(c"alloc"));
            if alloc.is_null() {
                return false;
            }
            let nssound = msg_init(alloc, sel(c"initWithContentsOfFile:byReference:"), path, 1i8);
            if nssound.is_null() {
                return false;
            }
            msg_f32(nssound, sel(c"setVolume:"), volume.clamp(0.0, 1.0));
            if msg_bool0(nssound, sel(c"play")) == 0 {
                msg_void0(nssound, sel(c"release"));
                return false;
            }
            let old = {
                let mut ring = SOUND_RING.lock().unwrap_or_else(PoisonError::into_inner);
                let idx = ring.next % SOUND_RING_SLOTS;
                ring.next = ring.next.wrapping_add(1);
                let prev = ring.slots[idx];
                ring.slots[idx] = nssound as usize;
                prev as *mut c_void
            };
            if !old.is_null() {
                let _ = msg_bool0(old, sel(c"stop"));
                msg_void0(old, sel(c"release"));
            }
            true
        }
    }))
    .unwrap_or(false)
}

#[cfg(test)]
pub(in super::super) fn resolve_in_bundle_path_for_tests(
    sounds_dir: Option<&std::path::Path>,
    bundle_dir: &str,
    raw_name: &str,
) -> Option<String> {
    // SAFETY: Opens a temporary `NSBundle` read-only inside an autorelease pool and resolves a file.
    unsafe {
        let _pool = AutoreleasePool::new();
        let bundle_cls = objc_getClass(c"NSBundle".as_ptr());
        let ns_dir = rust_to_nsstring(bundle_dir);
        if bundle_cls.is_null() || ns_dir.is_null() {
            return None;
        }
        let msg1: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        let bundle = msg1(bundle_cls, sel(c"bundleWithPath:"), ns_dir);
        let found = resolve_ns_sound_path_in(sounds_dir, bundle, raw_name);
        nsstring_to_rust(found)
    }
}
