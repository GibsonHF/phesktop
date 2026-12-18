use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::sync::atomic::{AtomicU8, AtomicUsize};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_hook::x64::MidContext;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_hook::InlineHook;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_sigscan::PluginHookSigs;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use super::retry::SyncOutcome;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const MOV_BPL_FROM_RSP: [u8; 4] = [0x40, 0x8a, 0x6c, 0x24];
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const SITE_LEN: usize = 5;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const MAX_STACK_DISP: u8 = 0x7f;

static WANTED: AtomicBool = AtomicBool::new(false);

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static ATTACHED: AtomicUsize = AtomicUsize::new(0);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static MANAGE_FLAG_DISP: AtomicU8 = AtomicU8::new(0);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static LIFT_LOGGED: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_wanted(wanted: bool) {
    WANTED.store(wanted, Ordering::Release);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn lift_manage_flag(paused: bool, manage_flag: &mut u8) -> bool {
    if paused && *manage_flag == 0 {
        *manage_flag = 1;
        return true;
    }
    false
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
extern "sysv64" fn manage_flag_hook(ctx: &mut MidContext) {
    if !WANTED.load(Ordering::Acquire) {
        return;
    }
    let disp = MANAGE_FLAG_DISP.load(Ordering::Acquire);
    if disp == 0 {
        return;
    }
    let flag = (ctx.rsp() + u64::from(disp)) as *mut u8;
    // SAFETY: the site sits right after `has_permissions` filled the 12-byte permission summary at
    // `[rsp + disp]` (disp verified against the displaced `mov bpl, [rsp + disp]`); its first byte
    // is the MANAGE_GUILD flag and `rbx` holds the paused result of the caller.
    let flag = unsafe { &mut *flag };
    if lift_manage_flag(ctx.rbx & 1 != 0, flag) && !LIFT_LOGGED.swap(true, Ordering::Relaxed) {
        log::info!("plugin_bus: invites paused indicator lifted for a server without Manage Server");
    }
}

/// # Safety
/// `base_live` and `ph` must come from a validated `init_plugin_hooks` registration.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) unsafe fn sync_invites_hook(
    base_live: usize,
    ph: &PluginHookSigs,
    outcome: &mut SyncOutcome,
) {
    if !WANTED.load(Ordering::Acquire) || ATTACHED.load(Ordering::Acquire) != 0 {
        return;
    }
    let Some(rva) = ph.invites_paused_rva else {
        return;
    };
    let addr = base_live.wrapping_add(rva as usize);
    // SAFETY: `invites_paused_rva` points inside the mapped, executable image.
    let site = unsafe { std::slice::from_raw_parts(addr as *const u8, SITE_LEN) };
    let Some(disp) = stack_disp(site) else {
        log::warn!("plugin_bus: invites paused site rva={rva:#x} does not match, hook skipped");
        return;
    };
    MANAGE_FLAG_DISP.store(disp, Ordering::Release);
    // SAFETY: the verified site is a plain `mov bpl, [rsp + disp8]` the stub can relocate.
    match unsafe { InlineHook::attach_mid_into(addr, manage_flag_hook, &ATTACHED) } {
        Ok(hook) => {
            let _ = hook.leak();
            log::info!("plugin_bus: attached invites paused hook (rva={rva:#x})");
        }
        Err(e) => {
            MANAGE_FLAG_DISP.store(0, Ordering::Release);
            outcome.record_hook_error(&e);
            log::warn!("plugin_bus: failed to hook invites paused rva={rva:#x}: {e}");
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn stack_disp(site: &[u8]) -> Option<u8> {
    if site.len() != SITE_LEN || site[..MOV_BPL_FROM_RSP.len()] != MOV_BPL_FROM_RSP {
        return None;
    }
    let disp = site[MOV_BPL_FROM_RSP.len()];
    (disp != 0 && disp <= MAX_STACK_DISP).then_some(disp)
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "tests_invites_paused.rs"]
mod tests;
