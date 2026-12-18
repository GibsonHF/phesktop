//! Unified `is_page_visible` guard patching (`2.0.101081`) and detour coordination (`2.0.101686+`)
//! shared between User Settings (keeps the `Phoenix` settings page visible) and `plugin_bus`
//! (`Experiments` staff-page unlock) with zero double-hooking.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::Mutex;

use phencord_hook::{HookError, InlineHook};
use phencord_sigscan::SettingsSigs;

static PHOENIX_PAGE_VAL: AtomicU8 = AtomicU8::new(24);
static ORIG_IS_PAGE_VISIBLE: AtomicUsize = AtomicUsize::new(0);
static IS_PAGE_VISIBLE_HOOK_LOCK: Mutex<()> = Mutex::new(());
static SETTINGS_OWNS_PAGE_VIS: AtomicBool = AtomicBool::new(false);

/// Active `SettingsPage::Phoenix` discriminant (`24` in `2.0.101081`, `25` in `2.0.101686`).
pub(crate) fn phoenix_page() -> u8 {
    PHOENIX_PAGE_VAL.load(Ordering::Acquire)
}

/// Applies page-visibility handling at User Settings startup:
/// - `2.0.101081`: patches `visibility_guards` (`cmp #0xf -> #0xe`) in place with zero detours.
/// - `2.0.101686+`: hooks `is_page_visible_rva` once so `phoenix_page()` always returns `true`.
///
/// # Safety
/// `base_live` and `s` must come from a verified scan of the live Discord Phoenix process image.
pub(super) unsafe fn install_visibility(base_live: usize, s: &SettingsSigs) {
    let page = if s.phoenix_page == 0 { 24 } else { s.phoenix_page };
    PHOENIX_PAGE_VAL.store(page, Ordering::Release);

    if !s.visibility_guards.is_empty() {
        let mut guards_patched = 0usize;
        for guard in &s.visibility_guards {
            let addr = base_live.wrapping_add(guard.cmp_rva as usize);
            #[cfg(target_arch = "aarch64")]
            {
                // SAFETY: `addr` is a verified instruction address inside the live process image.
                let word = unsafe { (addr as *const u32).read_unaligned() };
                if (word & 0xffff_fc1f) != 0x7100_3c1f {
                    log::warn!(
                        "settings: skipped visibility guard @ {:#x}: unexpected arm64 word {word:#010x}",
                        guard.cmp_rva
                    );
                    continue;
                }
                let lowered = (word & !(0xfff << 10)) | (0xe << 10);
                // SAFETY: `addr` was verified to hold `cmp wN, #0xf`; patching 4-byte immediate in place.
                if unsafe { phencord_hook::patch_bytes(addr, &lowered.to_le_bytes()) }.is_ok() {
                    guards_patched += 1;
                }
            }
            #[cfg(target_arch = "x86_64")]
            {
                if !(3..=4).contains(&guard.len) {
                    log::warn!(
                        "settings: skipped visibility guard @ {:#x}: unexpected x64 len {}",
                        guard.cmp_rva,
                        guard.len
                    );
                    continue;
                }
                let op_addr = addr + (guard.len as usize) - 3;
                // SAFETY: `op_addr..op_addr+3` lies within the verified `cmp` instruction in live text.
                let (b0, b1, imm) = unsafe {
                    (
                        *(op_addr as *const u8),
                        *((op_addr + 1) as *const u8),
                        *((op_addr + 2) as *const u8),
                    )
                };
                if b0 != 0x83 || (b1 & 0xf8) != 0xf8 || imm != 0x0f {
                    log::warn!(
                        "settings: skipped visibility guard @ {:#x}: unexpected x64 bytes {b0:02x} {b1:02x} {imm:02x}",
                        guard.cmp_rva
                    );
                    continue;
                }
                let imm_addr = op_addr + 2;
                // SAFETY: `imm_addr` is the verified `0x0f` immediate byte of `cmp r, 0xf`.
                if unsafe { phencord_hook::patch_bytes(imm_addr, &[0x0e]) }.is_ok() {
                    guards_patched += 1;
                }
            }
        }
        log::info!(
            "settings: patched {guards_patched}/{} page visibility guard(s) (phoenix_page={page})",
            s.visibility_guards.len()
        );
        return;
    }

    if let Some(vis_rva) = s.is_page_visible_rva {
        SETTINGS_OWNS_PAGE_VIS.store(true, Ordering::Release);
        // SAFETY: `vis_rva` is the verified `is_page_visible(page: u8, flags: u64) -> bool` entry.
        match unsafe { ensure_is_page_visible_hook(base_live, Some(vis_rva)) } {
            Ok(true) => log::info!(
                "settings: hooked is_page_visible @ {vis_rva:#x} (phoenix_page={page})"
            ),
            Ok(false) => {}
            Err(e) => {
                SETTINGS_OWNS_PAGE_VIS.store(false, Ordering::Release);
                log::warn!("settings: is_page_visible hook failed: {e}");
            }
        }
    }
}

/// Ensures the single shared `is_page_visible` detour is attached once (safe to call from both
/// `settings::install` and `plugin_bus` `Experiments` activation without ever double-hooking).
///
/// # Safety
/// `rva` (when `Some`) must be a verified `is_page_visible(page: u8, flags: u64) -> u8` entry
/// inside the live image mapped at `base_live`.
pub(crate) unsafe fn ensure_is_page_visible_hook(
    base_live: usize,
    rva: Option<u64>,
) -> Result<bool, HookError> {
    if ORIG_IS_PAGE_VISIBLE.load(Ordering::Acquire) != 0 {
        return Ok(true);
    }
    let Some(rva) = rva else {
        return Ok(false);
    };
    let _guard = IS_PAGE_VISIBLE_HOOK_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if ORIG_IS_PAGE_VISIBLE.load(Ordering::Acquire) != 0 {
        return Ok(true);
    }
    let addr = base_live.wrapping_add(rva as usize);
    // SAFETY: `addr` is a verified `is_page_visible` entry; trampoline published before patching.
    let hook = unsafe {
        InlineHook::attach_into(
            addr,
            is_page_visible_detour as *const () as usize,
            &ORIG_IS_PAGE_VISIBLE,
        )?
    };
    let _ = hook.leak();
    Ok(true)
}

fn eval_page_visible(
    page: u8,
    flags: u64,
    owns_phoenix: bool,
    phoenix_page_val: u8,
    experiments_active: bool,
    orig: impl FnOnce(u8, u64) -> u8,
) -> u8 {
    if owns_phoenix && page == phoenix_page_val {
        return 1;
    }
    let effective_flags =
        crate::plugin_bus::experiments_page_flags(page, flags, experiments_active);
    orig(page, effective_flags)
}

unsafe extern "C" fn is_page_visible_detour(page: u8, flags: u64) -> u8 {
    let tramp = ORIG_IS_PAGE_VISIBLE.load(Ordering::Acquire);
    if tramp == 0 {
        return u8::from(
            SETTINGS_OWNS_PAGE_VIS.load(Ordering::Relaxed) && page == phoenix_page(),
        );
    }
    // SAFETY: `ORIG_IS_PAGE_VISIBLE` was published by `attach_into` before patching.
    let orig: unsafe extern "C" fn(u8, u64) -> u8 = unsafe { std::mem::transmute(tramp) };
    eval_page_visible(
        page,
        flags,
        SETTINGS_OWNS_PAGE_VIS.load(Ordering::Relaxed),
        phoenix_page(),
        crate::plugin_bus::is_experiments_active(),
        // SAFETY: Forwarding `page` and adjusted flags to Discord's trampoline.
        |p, f| unsafe { orig(p, f) },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_is_page_visible_handles_phoenix_and_experiments_together() {
        let mut seen = None;
        let visible = eval_page_visible(25, 0, true, 25, false, |p, f| {
            seen = Some((p, f));
            0
        });
        assert_eq!(visible, 1);
        assert_eq!(seen, None);

        let visible_exp = eval_page_visible(22, 0x100, true, 25, true, |p, f| {
            seen = Some((p, f));
            u8::from((f & 1) != 0)
        });
        assert_eq!(visible_exp, 1);
        assert_eq!(seen, Some((22, 0x101)));

        let visible_no_exp = eval_page_visible(22, 0x100, true, 25, false, |p, f| {
            seen = Some((p, f));
            u8::from((f & 1) != 0)
        });
        assert_eq!(visible_no_exp, 0);
        assert_eq!(seen, Some((22, 0x100)));
    }
}
