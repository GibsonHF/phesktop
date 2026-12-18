use std::sync::atomic::{AtomicBool, Ordering};

use crate::plugins::css_theming::{color_to_rgb_u32, resolve_profile_theme, rgb_u32_to_color};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::panic::{self, AssertUnwindSafe};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::sync::atomic::AtomicUsize;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_hook::x64::MidContext;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_hook::InlineHook;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_sigscan::PluginHookSigs;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use super::retry::SyncOutcome;

const BODY_BYTES: usize = 0xf8;
const BIO_OFFSET: usize = 0x58;
const THEME_OFFSET: usize = 0xe0;
const ABSENT_TAG: u32 = 2;
const SOME_TAG: u32 = 1;
const MAX_BIO_BYTES: usize = 8192;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const LOGGED_APPLICATIONS: usize = 3;

static WANTED: AtomicBool = AtomicBool::new(false);
static NITRO_FIRST: AtomicBool = AtomicBool::new(true);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static ATTACHED: AtomicUsize = AtomicUsize::new(0);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static APPLIED: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn set_wanted(wanted: bool) {
    WANTED.store(wanted, Ordering::Release);
}

pub(crate) fn set_nitro_first(nitro_first: bool) {
    NITRO_FIRST.store(nitro_first, Ordering::Release);
}

fn word(body: &[u8], offset: usize) -> u64 {
    body.get(offset..offset + 8)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u64::from_le_bytes)
}

fn half(body: &[u8], offset: usize) -> u32 {
    body.get(offset..offset + 4)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u32::from_le_bytes)
}

fn nitro_colors(body: &[u8]) -> Option<[u32; 2]> {
    let both_set = half(body, THEME_OFFSET) == SOME_TAG && half(body, THEME_OFFSET + 8) == SOME_TAG;
    both_set.then(|| [half(body, THEME_OFFSET + 4), half(body, THEME_OFFSET + 12)])
}

fn bio_text(body: &[u8], read: impl Fn(usize, usize) -> Option<Vec<u8>>) -> Option<String> {
    let cap = word(body, BIO_OFFSET);
    let ptr = usize::try_from(word(body, BIO_OFFSET + 8)).ok()?;
    let len = usize::try_from(word(body, BIO_OFFSET + 16)).ok()?;
    if cap > isize::MAX as u64 || len == 0 || len > MAX_BIO_BYTES || len as u64 > cap {
        return None;
    }
    String::from_utf8(read(ptr, len)?).ok()
}

pub(crate) fn themed_colors(
    body: &[u8],
    read: impl Fn(usize, usize) -> Option<Vec<u8>>,
    nitro_first: bool,
) -> Option<[u32; 2]> {
    if body.len() < BODY_BYTES || half(body, 0) == ABSENT_TAG {
        return None;
    }
    let bio = bio_text(body, read)?;
    let nitro = nitro_colors(body);
    let nitro_pair = nitro.map(|[primary, accent]| (rgb_u32_to_color(primary), rgb_u32_to_color(accent)));
    let (primary, accent) = resolve_profile_theme(nitro_pair, &bio, nitro_first)?;
    let resolved = [color_to_rgb_u32(primary), color_to_rgb_u32(accent)];
    (nitro != Some(resolved)).then_some(resolved)
}

pub(crate) fn theme_bytes(colors: [u32; 2]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&SOME_TAG.to_le_bytes());
    out[4..8].copy_from_slice(&colors[0].to_le_bytes());
    out[8..12].copy_from_slice(&SOME_TAG.to_le_bytes());
    out[12..16].copy_from_slice(&colors[1].to_le_bytes());
    out
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn retheme(body_addr: usize) {
    if !WANTED.load(Ordering::Acquire) {
        return;
    }
    let Some(body) = crate::actions::read_bytes(body_addr, BODY_BYTES) else {
        return;
    };
    let nitro_first = NITRO_FIRST.load(Ordering::Acquire);
    let Some(colors) = themed_colors(&body, crate::actions::read_bytes, nitro_first) else {
        return;
    };
    let bytes = theme_bytes(colors);
    // SAFETY: `read_bytes` just copied `body_addr..body_addr + BODY_BYTES`, so the host's profile
    // body is mapped, and `THEME_OFFSET + 16` lies inside it.
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            (body_addr + THEME_OFFSET) as *mut u8,
            bytes.len(),
        );
    }
    if APPLIED.fetch_add(1, Ordering::Relaxed) < LOGGED_APPLICATIONS {
        log::info!("profile theme: applied fake colours to a profile body");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
extern "sysv64" fn profile_body_hook(ctx: &mut MidContext) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| retheme(ctx.rbx as usize)));
}

/// # Safety
/// `base_live` and `ph` must come from a validated `init_plugin_hooks` registration.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) unsafe fn sync_profile_theme_hook(
    base_live: usize,
    ph: &PluginHookSigs,
    outcome: &mut SyncOutcome,
) {
    let Some(rva) = ph.profile_body_rva else {
        return;
    };
    if !WANTED.load(Ordering::Acquire) || ATTACHED.load(Ordering::Acquire) != 0 {
        return;
    }
    let addr = base_live.wrapping_add(rva as usize);
    // SAFETY: `profile_body_rva` is the verified return of the profile body deserialiser, whose
    // stolen bytes are position independent.
    match unsafe { InlineHook::attach_mid_into(addr, profile_body_hook, &ATTACHED) } {
        Ok(hook) => {
            let _ = hook.leak();
            log::info!("plugin_bus: lazily attached profile theme hook (rva={rva:#x})");
        }
        Err(e) => {
            outcome.record_hook_error(&e);
            log::warn!("plugin_bus: failed to hook profile body rva={rva:#x}: {e}");
        }
    }
}

#[cfg(test)]
#[path = "tests_profile_theme.rs"]
mod tests;
