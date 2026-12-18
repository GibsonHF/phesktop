use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use phencord_hook::memory::TrampolinePage;
use phencord_sigscan::{AvatarZoomSigs, FloatLoadSite, PluginHookSigs};

use super::retry::SyncOutcome;

const DISP_LEN: usize = 4;
const DEFAULT_MAX_ZOOM: f32 = 4.0;

static WANTED: AtomicBool = AtomicBool::new(false);
static MAX_ZOOM_BITS: AtomicU32 = AtomicU32::new(DEFAULT_MAX_ZOOM.to_bits());
static CELL: AtomicUsize = AtomicUsize::new(0);
static WRITTEN_SLIDER_BITS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn set_wanted(wanted: bool, max_zoom: f32) {
    MAX_ZOOM_BITS.store(max_zoom.to_bits(), Ordering::Release);
    WANTED.store(wanted, Ordering::Release);
}

fn disp_to(cell: usize, field: usize) -> Option<i32> {
    let delta = cell.wrapping_sub(field + DISP_LEN) as isize;
    i32::try_from(delta).ok()
}

fn alloc_cell(near: usize, bits: u32) -> Option<usize> {
    let page =
        TrampolinePage::from_builder_near(near, DISP_LEN, |_| Ok(bits.to_le_bytes().to_vec()))
            .inspect_err(|e| log::warn!("plugin_bus: avatar zoom constant page failed: {e}"))
            .ok()?;
    let addr = page.as_ptr() as usize;
    std::mem::forget(page);
    Some(addr)
}

unsafe fn write_cell(cell: usize, bits: u32, outcome: &mut SyncOutcome) {
    // SAFETY: `cell` is the leaked constant page created by `alloc_cell`, always readable.
    let live = unsafe { std::ptr::read_unaligned(cell as *const u32) };
    if live == bits {
        return;
    }
    // SAFETY: `cell` is a mapped constant page, `patch_bytes` handles its page protection.
    if let Err(e) = unsafe { phencord_hook::patch_bytes(cell, &bits.to_le_bytes()) } {
        outcome.record_hook_error(&e);
        log::warn!("plugin_bus: avatar zoom constant update failed: {e}");
    }
}

fn live_disp(field: usize) -> [u8; DISP_LEN] {
    let mut bytes = [0u8; DISP_LEN];
    // SAFETY: `field` is the displacement of a verified `movss` inside the mapped Phoenix text.
    unsafe { std::ptr::copy_nonoverlapping(field as *const u8, bytes.as_mut_ptr(), DISP_LEN) };
    bytes
}

fn holds_known_disp(field: usize, first: i32, second: i32) -> bool {
    let live = live_disp(field);
    live == first.to_le_bytes() || live == second.to_le_bytes()
}

unsafe fn retarget(field: usize, to: i32, label: &str, outcome: &mut SyncOutcome) {
    let to = to.to_le_bytes();
    if live_disp(field) == to {
        return;
    }
    // SAFETY: the live displacement was checked against the located original, `patch_bytes` handles W^X.
    match unsafe { phencord_hook::patch_bytes(field, &to) } {
        Ok(_) => log::info!("plugin_bus: avatar zoom {label} retargeted"),
        Err(e) => {
            outcome.record_hook_error(&e);
            log::warn!("plugin_bus: avatar zoom {label} patch failed: {e}");
        }
    }
}

fn known_slider(zoom: &AvatarZoomSigs, value: i32) -> i32 {
    match WRITTEN_SLIDER_BITS.load(Ordering::Acquire) {
        0 => value,
        written if zoom.slider_max_is_immediate => written as i32,
        _ => value,
    }
}

fn field_addr(base_live: usize, site: FloatLoadSite) -> usize {
    base_live.wrapping_add(site.disp_rva as usize)
}

unsafe fn apply(base_live: usize, zoom: &AvatarZoomSigs, bits: u32, outcome: &mut SyncOutcome) {
    let slider = field_addr(base_live, zoom.slider_max);
    let clamp = field_addr(base_live, zoom.clamp_max);
    let mut cell = CELL.load(Ordering::Acquire);
    if cell == 0 {
        let Some(addr) = alloc_cell(slider, bits) else {
            outcome.failed = true;
            return;
        };
        cell = addr;
        CELL.store(cell, Ordering::Release);
    }
    let slider_value = if zoom.slider_max_is_immediate {
        Some(bits as i32)
    } else {
        disp_to(cell, slider)
    };
    let (Some(slider_value), Some(clamp_disp)) = (slider_value, disp_to(cell, clamp)) else {
        log::warn!("plugin_bus: avatar zoom constant page is out of reach of the patch sites");
        outcome.failed = true;
        return;
    };
    if !holds_known_disp(slider, zoom.slider_max.orig_disp, known_slider(zoom, slider_value))
        || !holds_known_disp(clamp, zoom.clamp_max.orig_disp, clamp_disp)
    {
        log::warn!("plugin_bus: avatar zoom site bytes mismatch, leaving both untouched");
        outcome.failed = true;
        return;
    }
    // SAFETY: both fields were located and verified against the live image, `cell` is mapped.
    unsafe {
        write_cell(cell, bits, outcome);
        retarget(slider, slider_value, "slider max", outcome);
        retarget(clamp, clamp_disp, "zoom clamp", outcome);
    }
    if zoom.slider_max_is_immediate {
        WRITTEN_SLIDER_BITS.store(bits, Ordering::Release);
    }
}

unsafe fn restore(base_live: usize, zoom: &AvatarZoomSigs, outcome: &mut SyncOutcome) {
    let cell = CELL.load(Ordering::Acquire);
    if cell == 0 {
        return;
    }
    let slider = field_addr(base_live, zoom.slider_max);
    let clamp = field_addr(base_live, zoom.clamp_max);
    let slider_value = if zoom.slider_max_is_immediate {
        Some(0)
    } else {
        disp_to(cell, slider)
    };
    let (Some(slider_value), Some(clamp_disp)) = (slider_value, disp_to(cell, clamp)) else {
        return;
    };
    if !holds_known_disp(slider, zoom.slider_max.orig_disp, known_slider(zoom, slider_value))
        || !holds_known_disp(clamp, zoom.clamp_max.orig_disp, clamp_disp)
    {
        log::warn!("plugin_bus: avatar zoom site bytes mismatch, leaving both untouched");
        outcome.failed = true;
        return;
    }
    // SAFETY: both fields were located and verified against the live image.
    unsafe {
        retarget(slider, zoom.slider_max.orig_disp, "slider max", outcome);
        retarget(clamp, zoom.clamp_max.orig_disp, "zoom clamp", outcome);
    }
    WRITTEN_SLIDER_BITS.store(0, Ordering::Release);
}

#[cfg(test)]
pub(crate) fn requested() -> (bool, f32) {
    (
        WANTED.load(Ordering::Acquire),
        f32::from_bits(MAX_ZOOM_BITS.load(Ordering::Acquire)),
    )
}

/// # Safety
/// `base_live` and `ph` must come from a validated `init_plugin_hooks` registration.
pub(super) unsafe fn sync_avatar_zoom(
    base_live: usize,
    ph: &PluginHookSigs,
    outcome: &mut SyncOutcome,
) {
    let Some(zoom) = ph.avatar_zoom else {
        return;
    };
    if WANTED.load(Ordering::Acquire) {
        let bits = MAX_ZOOM_BITS.load(Ordering::Acquire);
        // SAFETY: the sites come from the validated registration.
        unsafe { apply(base_live, &zoom, bits, outcome) };
    } else {
        // SAFETY: the sites come from the validated registration.
        unsafe { restore(base_live, &zoom, outcome) };
    }
}

#[cfg(test)]
#[path = "tests_avatar_zoom.rs"]
mod tests;
