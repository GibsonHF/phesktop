//! Live `ManaTheme` detour (`mana_gpui::theme::active_theme` & `App::global::<ManaTheme>`).
//!
//! Publishes immutable heap-allocated theme snapshots through a single release/acquire
//! `AtomicPtr<FastEntry>` fast path so live `&ManaTheme` references held by Discord/GPUI
//! are never overwritten in place across reloads or threads.

mod palette;

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use phencord_hook::InlineHook;
use phencord_sigscan::ManaThemeSigs;
use phencord_themes::ThemeEngine;

#[allow(unused_imports)]
pub use palette::{
    hsla_to_rgb_u32, hsla_to_rgba_u32, live_palette, plain_text_colors, rgba_u32_to_hsla, Hsla,
    LivePalette,
};
use palette::{init_palette_offsets, maybe_capture_live_palette};

pub(super) const MAX_SEM_BYTES: usize = 0x4000;
const MAX_THEME_BYTES: usize = 0x400;
const MAX_CACHE_ENTRIES: usize = 64;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Align16([u8; 16]);

struct FastEntry {
    orig_theme: usize,
    orig_sem: usize,
    gen: u64,
    theme_ptr: *const u8,
}

// `FastEntry` is immutable once published via `Box::leak` and points only to
// immutable process-lifetime buffers (or Discord's original static/managed theme).
unsafe impl Send for FastEntry {}
unsafe impl Sync for FastEntry {}

type ThemeAccessorFn = unsafe extern "C" fn(*const c_void) -> *const u8;
type GlobalThemeAccessorFn = unsafe extern "C" fn(*const c_void, *const c_void) -> *const u8;

static ORIG_ACTIVE_THEME: AtomicUsize = AtomicUsize::new(0);
static ORIG_GLOBAL_THEME: AtomicUsize = AtomicUsize::new(0);

pub(super) static SEM_BYTES: AtomicUsize = AtomicUsize::new(0xbb4);
static SEM_TAG1_OFF: AtomicUsize = AtomicUsize::new(0x40);
static THEME_BYTES: AtomicUsize = AtomicUsize::new(0x180);

/// `0` means passthrough (default unmodified Discord theme). Non-zero increments on every reload.
static GEN_SEQ: AtomicU64 = AtomicU64::new(1);
static WANT_GEN: AtomicU64 = AtomicU64::new(0);
static BACKDROP_OPACITY_BITS: AtomicU32 = AtomicU32::new(0);

// Single atomic pointer fast path: published with `Release`, read with `Acquire` -> no torn reads.
static FAST_ENTRY: AtomicPtr<FastEntry> = AtomicPtr::new(ptr::null_mut());

type SnapshotMap = HashMap<(usize, usize, u64), &'static FastEntry>;

// Immutable snapshot cache keyed by `(orig_theme, orig_sem, want_gen)`.
static SNAPSHOT_CACHE: LazyLock<Mutex<SnapshotMap>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Installs live `ManaTheme` detours synchronously at startup (before Discord UI threads start).
pub unsafe fn install(base_live: usize, sigs: &ManaThemeSigs) -> Result<String, String> {
    let ok = unsafe { ThemeEngine::global().bind_and_selftest(base_live, sigs) };
    if !ok {
        return Err("SemanticColors::get_mut self-test failed".to_owned());
    }

    let sem_bytes = sigs.semantic_table_bytes;
    let theme_bytes = sigs.mana_theme_bytes;
    if sem_bytes == 0 || sem_bytes > MAX_SEM_BYTES {
        return Err(format!("unexpected SemanticColors size {sem_bytes:#x}"));
    }
    if !(0x20..=MAX_THEME_BYTES).contains(&theme_bytes) {
        return Err(format!("unexpected ManaTheme size {theme_bytes:#x}"));
    }
    let sem_tag1_off = sigs.semantic_tag1_offset;
    if sem_tag1_off > 0x400 {
        return Err(format!("unexpected SemanticColors tag1 offset {sem_tag1_off:#x}"));
    }
    SEM_BYTES.store(sem_bytes, Ordering::Release);
    SEM_TAG1_OFF.store(sem_tag1_off, Ordering::Release);
    THEME_BYTES.store(theme_bytes, Ordering::Release);
    init_palette_offsets(sem_bytes);

    let mut hooked = 0usize;
    if let Some(rva) = sigs.active_theme_rva {
        let addr = base_live.wrapping_add(rva as usize);
        match unsafe {
            InlineHook::attach_into(
                addr,
                active_theme_detour as *const () as usize,
                &ORIG_ACTIVE_THEME,
            )
        } {
            Ok(h) => {
                let _ = h.leak();
                hooked += 1;
                log::info!(
                    "mana_theme: hooked active_theme @ {rva:#x} (theme={theme_bytes:#x}, table={sem_bytes:#x})"
                );
            }
            Err(e) => log::warn!("mana_theme: active_theme hook failed: {e}"),
        }
    }

    if let Some(rva) = sigs.global_theme_rva {
        if Some(rva) != sigs.active_theme_rva {
            let addr = base_live.wrapping_add(rva as usize);
            match unsafe {
                InlineHook::attach_into(
                    addr,
                    global_theme_detour as *const () as usize,
                    &ORIG_GLOBAL_THEME,
                )
            } {
                Ok(h) => {
                    let _ = h.leak();
                    hooked += 1;
                    log::info!("mana_theme: hooked App::global::<ManaTheme> @ {rva:#x}");
                }
                Err(e) => log::warn!("mana_theme: global_theme hook skipped: {e}"),
            }
        }
    }

    if hooked == 0 {
        return Err("no ManaTheme accessor RVA hooked".to_owned());
    }

    Ok(format!(
        "{hooked} live accessor(s) hooked (theme={theme_bytes:#x}, table={sem_bytes:#x})"
    ))
}

/// Signals the live `ManaTheme` detour to rebuild or pass through based on current theme & backdrop state.
pub fn notify_config_changed(backdrop_enabled: bool, surface_opacity: f32) {
    let drawn = ThemeEngine::global().is_backdrop_drawn();
    let use_backdrop_alpha = backdrop_enabled && drawn;
    if use_backdrop_alpha {
        BACKDROP_OPACITY_BITS.store(surface_opacity.to_bits(), Ordering::Release);
    } else {
        BACKDROP_OPACITY_BITS.store(0, Ordering::Release);
    }

    if ThemeEngine::global().has_active_tokens() || use_backdrop_alpha {
        let next = GEN_SEQ.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let gen = if next == 0 { 1 } else { next };
        WANT_GEN.store(gen, Ordering::Release);
    } else {
        WANT_GEN.store(0, Ordering::Release);
    }
}

#[inline]
unsafe fn resolve_semantic_ptr(orig_theme: *const u8) -> Option<*const u8> {
    let tag = unsafe { orig_theme.add(0x10).cast::<usize>().read_unaligned() };
    let ptr = unsafe { orig_theme.add(0x18).cast::<usize>().read_unaligned() };
    if ptr < 0x10000 {
        return None;
    }
    let sem_addr = match tag {
        0 => ptr,
        1 => ptr.wrapping_add(SEM_TAG1_OFF.load(Ordering::Acquire)),
        2 => ptr.wrapping_add(0x10),
        _ => return None,
    };
    Some(sem_addr as *const u8)
}

#[inline]
unsafe fn intercept_theme(orig_theme: *const u8) -> *const u8 {
    if orig_theme.is_null() {
        return orig_theme;
    }

    let Some(orig_sem) = (unsafe { resolve_semantic_ptr(orig_theme) }) else {
        return orig_theme;
    };

    let want_gen = WANT_GEN.load(Ordering::Acquire);
    if want_gen == 0 {
        // Passthrough mode (native Onyx/Dark/Ash/Light/Nitro theme): lock-free snapshot on theme change.
        unsafe { maybe_capture_live_palette(orig_sem, 0) };
        return orig_theme;
    }

    // Lock-free hot path: single Acquire pointer load to an immutable `FastEntry`.
    let fast_ptr = FAST_ENTRY.load(Ordering::Acquire);
    if !fast_ptr.is_null() {
        let entry = unsafe { &*fast_ptr };
        if entry.gen == want_gen
            && entry.orig_theme == orig_theme as usize
            && entry.orig_sem == orig_sem as usize
        {
            return entry.theme_ptr;
        }
    }

    // Slow path: reuse cached immutable snapshot or allocate a brand-new immutable snapshot.
    let key = (orig_theme as usize, orig_sem as usize, want_gen);
    let mut cache = SNAPSHOT_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(&entry) = cache.get(&key) {
        FAST_ENTRY.store(ptr::from_ref(entry).cast_mut(), Ordering::Release);
        return entry.theme_ptr;
    }

    if cache.len() >= MAX_CACHE_ENTRIES {
        // Drop stale map keys only; previously leaked snapshots stay immutable & valid forever.
        cache.retain(|k, _| k.2 == want_gen);
    }

    let sem_bytes = SEM_BYTES.load(Ordering::Acquire).min(MAX_SEM_BYTES);
    let theme_bytes = THEME_BYTES.load(Ordering::Acquire).min(MAX_THEME_BYTES);

    let mut sem_buf = vec![Align16([0u8; 16]); sem_bytes.div_ceil(16)].into_boxed_slice();
    let sem_dst = sem_buf.as_mut_ptr().cast::<u8>();

    unsafe {
        ptr::copy_nonoverlapping(orig_sem, sem_dst, sem_bytes);
    }

    let op_bits = BACKDROP_OPACITY_BITS.load(Ordering::Acquire);
    let backdrop_op = if op_bits != 0 {
        Some(f32::from_bits(op_bits))
    } else {
        None
    };

    let applied = unsafe { ThemeEngine::global().apply_to_semantic_table(sem_dst, backdrop_op) };
    if applied == 0 {
        // `sem_buf` drops cleanly here; no allocation is leaked on passthrough.
        unsafe { maybe_capture_live_palette(orig_sem, 0) };
        let entry: &'static FastEntry = Box::leak(Box::new(FastEntry {
            orig_theme: orig_theme as usize,
            orig_sem: orig_sem as usize,
            gen: want_gen,
            theme_ptr: orig_theme,
        }));
        cache.insert(key, entry);
        FAST_ENTRY.store(ptr::from_ref(entry).cast_mut(), Ordering::Release);
        return orig_theme;
    }

    let sem_leaked: &'static mut [Align16] = Box::leak(sem_buf);
    let sem_ptr = sem_leaked.as_ptr().cast::<u8>();
    unsafe { maybe_capture_live_palette(sem_ptr, want_gen) };

    let mut theme_buf = vec![Align16([0u8; 16]); theme_bytes.div_ceil(16)].into_boxed_slice();
    let theme_dst = theme_buf.as_mut_ptr().cast::<u8>();
    unsafe {
        ptr::copy_nonoverlapping(orig_theme, theme_dst, theme_bytes);
        // Tag `0` = static `&'static SemanticColors` (never dropped by Discord).
        theme_dst.add(0x10).cast::<usize>().write_unaligned(0usize);
        theme_dst
            .add(0x18)
            .cast::<usize>()
            .write_unaligned(sem_ptr as usize);
    }
    let theme_leaked: &'static mut [Align16] = Box::leak(theme_buf);
    let theme_ptr = theme_leaked.as_ptr().cast::<u8>();

    let entry: &'static FastEntry = Box::leak(Box::new(FastEntry {
        orig_theme: orig_theme as usize,
        orig_sem: orig_sem as usize,
        gen: want_gen,
        theme_ptr,
    }));
    cache.insert(key, entry);
    FAST_ENTRY.store(ptr::from_ref(entry).cast_mut(), Ordering::Release);

    log::info!(
        "mana_theme: applied {applied} semantic color override(s) (gen={want_gen}, cached={}, backdrop_op={backdrop_op:?})",
        cache.len()
    );
    theme_ptr
}

unsafe extern "C" fn active_theme_detour(app: *const c_void) -> *const u8 {
    crate::actions::record_app_ptr(app, "active_theme");
    #[cfg(target_os = "windows")]
    if crate::native_input::needs_ui_attach() {
        crate::native_input::ensure_ui_thread_hook();
    }
    let tramp = ORIG_ACTIVE_THEME.load(Ordering::Acquire);
    if tramp == 0 {
        return ptr::null();
    }
    let orig = unsafe { std::mem::transmute::<usize, ThemeAccessorFn>(tramp) };
    let theme = unsafe { orig(app) };
    std::panic::catch_unwind(|| unsafe { intercept_theme(theme) }).unwrap_or(theme)
}

unsafe extern "C" fn global_theme_detour(app: *const c_void, loc: *const c_void) -> *const u8 {
    crate::actions::record_app_ptr_if_unknown(app, "global_theme");
    #[cfg(target_os = "windows")]
    if crate::native_input::needs_ui_attach() {
        crate::native_input::ensure_ui_thread_hook();
    }
    let tramp = ORIG_GLOBAL_THEME.load(Ordering::Acquire);
    if tramp == 0 {
        return ptr::null();
    }
    let orig = unsafe { std::mem::transmute::<usize, GlobalThemeAccessorFn>(tramp) };
    let theme = unsafe { orig(app, loc) };
    std::panic::catch_unwind(|| unsafe { intercept_theme(theme) }).unwrap_or(theme)
}
