//! Low-level GPUI / Mana FFI string, scratch buffer, and Rc/vtable primitives.

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex, PoisonError};

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct SharedStringStatic {
    pub(super) tag: u8,
    pub(super) _pad: [u8; 7],
    pub(super) ptr: *const u8,
    pub(super) len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SharedStringInline {
    len: u8,
    bytes: [u8; 23],
}

/// `gpui::SharedString` (24 bytes, align 8):
/// - `tag <= 0x17`: inline UTF-8 string (`bytes[1..=tag]`), zero heap allocation
/// - `tag == 0x18`: `Static(&'static str)`
/// - `tag == 0x19`: `Arc<str>` (owned by Discord's allocator)
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub union SharedString {
    pub(super) static_repr: SharedStringStatic,
    inline_repr: SharedStringInline,
}

impl SharedString {
    pub const MAX_INLINE: usize = 23;
    pub const STATIC: u8 = 0x18;
    pub const ARC: u8 = 0x19;

    pub const fn from_static(s: &'static str) -> Self {
        Self {
            static_repr: SharedStringStatic {
                tag: Self::STATIC,
                _pad: [0; 7],
                ptr: s.as_ptr(),
                len: s.len(),
            },
        }
    }

    /// `Arc<str>` variant around an `ArcInner` (`strong`, `weak`, bytes) of `len` text bytes.
    /// Whoever drops the string frees `inner`, so it must come from Discord's allocator.
    pub(crate) const fn from_arc_parts(inner: *const u8, len: usize) -> Self {
        Self {
            static_repr: SharedStringStatic {
                tag: Self::ARC,
                _pad: [0; 7],
                ptr: inner,
                len,
            },
        }
    }

    /// Builds an inline `SharedString` directly with zero allocation and zero global lock
    /// whenever `s.len() <= 23`.
    pub fn from_inline(s: &str) -> Option<Self> {
        let raw = s.as_bytes();
        if raw.len() > Self::MAX_INLINE {
            return None;
        }
        let mut buf = [0u8; 23];
        buf[..raw.len()].copy_from_slice(raw);
        Some(Self {
            inline_repr: SharedStringInline {
                len: raw.len() as u8,
                bytes: buf,
            },
        })
    }

    /// Returns a `SharedString` that Discord never frees across allocator boundaries:
    /// inline for `<= 23` bytes (zero leak / zero lock), or bounded-interned static otherwise.
    pub fn from_interned(s: &str) -> Self {
        if let Some(inline) = Self::from_inline(s) {
            return inline;
        }
        if let Some(interned) = try_intern(s) {
            return Self::from_static(interned);
        }
        // Fallback if the process intern table hits its cap: safely truncate to inline `<= 23` bytes.
        let mut end = Self::MAX_INLINE - 3;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        let mut trunc = String::with_capacity(end + 3);
        trunc.push_str(&s[..end]);
        trunc.push_str("...");
        Self::from_inline(&trunc).unwrap_or_else(|| Self::from_static(""))
    }

    #[cfg(test)]
    pub fn tag(&self) -> u8 {
        unsafe { self.inline_repr.len }
    }
}

const MAX_INTERNED: usize = 16_384;

pub(super) static INTERNED: LazyLock<Mutex<HashSet<&'static str>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn try_intern(s: &str) -> Option<&'static str> {
    if s.is_empty() {
        return Some("");
    }
    let mut set = INTERNED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(&existing) = set.get(s) {
        return Some(existing);
    }
    if set.len() >= MAX_INTERNED {
        return None;
    }
    let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
    set.insert(leaked);
    Some(leaked)
}

pub fn intern(s: &str) -> &'static str {
    try_intern(s).unwrap_or("")
}

#[repr(C, align(16))]
pub struct Scratch<const N: usize>([u8; N]);

impl<const N: usize> Scratch<N> {
    pub const fn zeroed() -> Self {
        Self([0; N])
    }

    pub const fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    pub const fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    pub fn put<T>(&mut self, at: usize, value: T) {
        if at + std::mem::size_of::<T>() <= N {
            unsafe {
                self.0
                    .as_mut_ptr()
                    .add(at)
                    .cast::<T>()
                    .write_unaligned(value);
            }
        }
    }
}

pub type RawDiv = Scratch<0x100>;
pub type RawSwitch = Scratch<0x500>;
pub type RawButton = Scratch<0x500>;
pub type RawSelect = Scratch<0x500>;
pub type RawImg = Scratch<0x400>;

/// Native `mana::SelectOption` (`0x138` = 312 bytes, verified against Discord Phoenix).
#[repr(C, align(8))]
pub(super) struct RawSelectOption(pub(super) [u8; 0x138]);

impl RawSelectOption {
    pub(super) fn new(value: &str, label: &str) -> Self {
        let mut opt = Self([0u8; 0x138]);
        unsafe {
            let p = opt.0.as_mut_ptr();
            p.cast::<u64>().write_unaligned(u64::MAX);
            p.add(0x28)
                .cast::<SharedString>()
                .write_unaligned(SharedString::from_interned(value));
            p.add(0x40)
                .cast::<SharedString>()
                .write_unaligned(SharedString::from_interned(label));
            for off in [0x58usize, 0x70, 0x88, 0xa0, 0xb8, 0xd0, 0xe8] {
                *p.add(off) = 0xff;
            }
            p.add(0x130).cast::<u32>().write_unaligned(0x0000_ffff);
        }
        opt
    }
}

/// Decodes a `gpui::SharedString` passed by Discord into a Rust `&str`
/// (supports inline `tag <= 0x17`, static `0x18`, and `Arc<str>` `0x19`).
pub(crate) unsafe fn shared_string_to_str<'a>(ss: *const SharedString) -> Option<&'a str> {
    if ss.is_null() {
        return None;
    }
    let base = ss.cast::<u8>();
    let tag = unsafe { *base };
    if tag == 0xff {
        return None;
    }
    let (ptr, len) = if tag <= SharedString::MAX_INLINE as u8 {
        (unsafe { base.add(1) }, tag as usize)
    } else if tag == SharedString::STATIC {
        let p = unsafe { base.add(8).cast::<*const u8>().read_unaligned() };
        let l = unsafe { base.add(16).cast::<usize>().read_unaligned() };
        (p, l)
    } else if tag == SharedString::ARC {
        let arc = unsafe { base.add(8).cast::<*const u8>().read_unaligned() };
        let l = unsafe { base.add(16).cast::<usize>().read_unaligned() };
        if arc.is_null() {
            return None;
        }
        (unsafe { arc.add(0x10) }, l)
    } else {
        return None;
    };
    if len == 0 {
        return Some("");
    }
    if ptr.is_null() || len > 1024 * 1024 {
        return None;
    }
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(ptr, len) }).ok()
}

#[repr(C, align(8))]
pub struct RawAnyElement([u8; 0x20]);

impl RawAnyElement {
    pub(crate) const fn from_bytes(bytes: [u8; 0x20]) -> Self {
        Self(bytes)
    }
}

#[repr(C)]
pub struct RcInner {
    pub(super) strong: usize,
    pub(super) weak: usize,
    pub(super) action_id: u64,
}

#[repr(C)]
pub struct RcFnVtbl {
    pub drop_in_place: *const c_void,
    pub size: usize,
    pub align: usize,
    pub call_once: *const c_void,
    pub call_mut: *const c_void,
    pub call: *const c_void,
    pub extra: *const c_void,
}

pub unsafe extern "C" fn noop_drop(_data: *mut u8) {}

impl RcFnVtbl {
    pub const fn sized(call: *const c_void, size: usize, align: usize) -> Self {
        Self {
            drop_in_place: noop_drop as *const c_void,
            size,
            align,
            call_once: call,
            call_mut: call,
            call,
            extra: std::ptr::null(),
        }
    }

    pub const fn for_u64(call: *const c_void) -> Self {
        Self::sized(
            call,
            std::mem::size_of::<u64>(),
            std::mem::align_of::<u64>(),
        )
    }
}

unsafe impl Sync for RcFnVtbl {}
unsafe impl Send for RcFnVtbl {}
