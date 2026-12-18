use std::sync::atomic::Ordering;

use phencord_sigscan::ManaThemeSigs;

use super::ThemeEngine;

pub(super) type SemanticGetMutFn = unsafe extern "C" fn(*mut u8, *const u8, usize) -> *mut u32;

fn semantic_ptr_in_bounds(table_ptr: *mut u8, table_bytes: usize, ptr: *mut u32) -> bool {
    if table_ptr.is_null() || ptr.is_null() || !ptr.is_aligned() {
        return false;
    }
    if table_bytes < 4 {
        return false;
    }
    let start = table_ptr as usize;
    let p = ptr as usize;
    if p < start || !(p - start).is_multiple_of(4) {
        return false;
    }
    let Some(end) = start.checked_add(table_bytes) else {
        return false;
    };
    let Some(p_end) = p.checked_add(4) else {
        return false;
    };
    p_end <= end
}

impl ThemeEngine {
    /// Self-tests Discord's `SemanticColors::get_mut` against a scratch buffer before ever
    /// mutating live Discord theme state.
    ///
    /// # Safety
    /// `base_live` must be the live base virtual address of the Discord Phoenix image.
    pub unsafe fn bind_and_selftest(&self, base_live: usize, sigs: &ManaThemeSigs) -> bool {
        let Some(rva) = sigs.semantic_get_mut_rva else {
            log::warn!("themes: SemanticColors::get_mut RVA missing");
            return false;
        };
        let addr = base_live.wrapping_add(rva as usize);
        // SAFETY: Caller guarantees `base_live` is the live Discord image base and `rva`
        // points to `SemanticColors::get_mut(&mut self, &str) -> Option<&mut u32>`.
        let get_mut: SemanticGetMutFn = unsafe { std::mem::transmute(addr) };

        // Scratch table large enough for any SemanticColors table (16 KiB = 4096 u32 tokens).
        let mut scratch = vec![0u32; 4096];
        let base_ptr = scratch.as_mut_ptr().cast::<u8>();
        let probe = b"background-base-low";

        let slot = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `base_ptr` points to a writable 16 KiB aligned scratch table and
            // `probe` is a valid UTF-8 byte slice for the duration of the call.
            unsafe { get_mut(base_ptr, probe.as_ptr(), probe.len()) }
        }));

        match slot {
            Ok(ptr) if !ptr.is_null() => {
                let start = base_ptr as usize;
                let end = start + scratch.len() * 4;
                let p = ptr as usize;
                if ptr.is_aligned() && p >= start && p + 4 <= end && (p - start).is_multiple_of(4) {
                    let _ = self.get_mut_fn.set(get_mut);
                    self.semantic_table_bytes
                        .store(sigs.semantic_table_bytes, Ordering::Release);
                    self.get_mut_verified.store(true, Ordering::Release);
                    log::info!(
                        "themes: SemanticColors::get_mut self-test passed (offset +{:#x}, table={} bytes)",
                        p - start,
                        sigs.semantic_table_bytes
                    );
                    return true;
                }
                log::warn!("themes: SemanticColors::get_mut returned out-of-bounds pointer {p:#x}");
            }
            Ok(_) => log::warn!("themes: SemanticColors::get_mut returned null for probe token"),
            Err(_) => log::error!("themes: SemanticColors::get_mut panicked during self-test"),
        }
        false
    }

    /// Resolves the byte offset of a `SemanticColors` token by probing Discord's self-tested
    /// `get_mut` against a local scratch buffer (never touches live Discord memory).
    pub fn token_offset(&self, name: &str) -> Option<usize> {
        if !self.get_mut_verified.load(Ordering::Acquire) {
            return None;
        }
        let &get_mut = self.get_mut_fn.get()?;
        let mut scratch = vec![0u32; 4096];
        let base_ptr = scratch.as_mut_ptr().cast::<u8>();
        let ptr = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `get_mut` passed self-test, `base_ptr` points to our local scratch buffer,
            // and `name` is valid for `name.len()` bytes.
            unsafe { get_mut(base_ptr, name.as_ptr(), name.len()) }
        }))
        .ok()?;
        if ptr.is_null() {
            return None;
        }
        let start = base_ptr as usize;
        let end = start + scratch.len() * 4;
        let p = ptr as usize;
        if ptr.is_aligned() && p >= start && p + 4 <= end && (p - start).is_multiple_of(4) {
            Some(p - start)
        } else {
            None
        }
    }

    /// Applies the effective theme palette onto a live `SemanticColors` table buffer using
    /// the self-tested `SemanticColors::get_mut` function.
    ///
    /// When `backdrop_surface_opacity` is `Some(op)` AND `is_backdrop_drawn()` is true,
    /// Discord's main background surface tokens are also made translucent (even if no custom
    /// `.theme.css` is active) so the GPU wallpaper layer shows through cleanly.
    ///
    /// # Safety
    /// `table_ptr` must point to an owned, mutable, 4-byte-aligned `SemanticColors` table buffer
    /// covering at least `semantic_table_bytes` bytes.
    pub unsafe fn apply_to_semantic_table(
        &self,
        table_ptr: *mut u8,
        backdrop_surface_opacity: Option<f32>,
    ) -> usize {
        if table_ptr.is_null() || !self.get_mut_verified.load(Ordering::Acquire) {
            return 0;
        }
        let Some(&get_mut) = self.get_mut_fn.get() else {
            return 0;
        };
        let table_bytes = self.semantic_table_bytes.load(Ordering::Acquire);
        let mut applied = 0usize;

        // 1. If a wallpaper backdrop is active & drawn, reduce alpha of core canvas surfaces
        //    so the Metal/GPU wallpaper shines through even with Discord's default dark theme.
        if self.is_backdrop_drawn() {
            if let Some(op) = backdrop_surface_opacity.filter(|v| v.is_finite()) {
                let max_a = (op.clamp(0.08, 1.0) * 255.0).round() as u8;
                const BACKDROP_SURFACES: &[&str] = &[
                    "background-base-low",
                    "background-base-lower",
                    "background-base-lowest",
                    "background-surface-high",
                    "background-surface-higher",
                    "background-surface-highest",
                    "bg-base-primary",
                    "bg-base-secondary",
                    "bg-base-tertiary",
                    "background-primary",
                    "background-secondary",
                    "background-tertiary",
                    "channeltextarea-background",
                ];
                for &tok in BACKDROP_SURFACES {
                    // SAFETY: `get_mut` was self-tested and `table_ptr`/`tok` are valid for the call.
                    let ptr = unsafe { get_mut(table_ptr, tok.as_ptr(), tok.len()) };
                    if semantic_ptr_in_bounds(table_ptr, table_bytes, ptr) {
                        // SAFETY: `semantic_ptr_in_bounds` verified `ptr` is non-null, 4-byte aligned,
                        // and within `[table_ptr, table_ptr + table_bytes)`.
                        let cur = unsafe { ptr.read() };
                        let cur_a = (cur & 0xff) as u8;
                        let new_a = cur_a.min(max_a);
                        // SAFETY: Same alignment and bounds guarantee as the read above.
                        unsafe { ptr.write((cur & 0xffff_ff00) | u32::from(new_a)) };
                        applied += 1;
                    }
                }
            }
        }

        // 2. Apply explicit `.theme.css` / QuickCSS semantic color overrides on top.
        let palette = self.effective_palette(backdrop_surface_opacity);
        for (token, color) in palette {
            // SAFETY: `get_mut` was self-tested and `table_ptr`/`token` are valid for the call.
            let ptr = unsafe { get_mut(table_ptr, token.as_ptr(), token.len()) };
            if semantic_ptr_in_bounds(table_ptr, table_bytes, ptr) {
                // SAFETY: `semantic_ptr_in_bounds` verified `ptr` is non-null, 4-byte aligned,
                // and within `[table_ptr, table_ptr + table_bytes)`.
                unsafe {
                    ptr.write(color.to_rgba_u32());
                }
                applied += 1;
            }
        }
        applied
    }
}
