use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use phencord_hook::x64::{MidContext, MidHandler};
use phencord_hook::InlineHook;

use super::linux::{on_ui_thread, run_pending};

const MAX_SITES: usize = 2;

static SLOTS: [AtomicUsize; MAX_SITES] = [const { AtomicUsize::new(0) }; MAX_SITES];
static LOGGED_FIRST_WAIT: AtomicBool = AtomicBool::new(false);
static LOGGED_UI_WAIT: AtomicBool = AtomicBool::new(false);

extern "sysv64" fn before_wait(_ctx: &mut MidContext) {
    if !LOGGED_FIRST_WAIT.swap(true, Ordering::Relaxed) {
        log::info!(
            "native_input: event loop wait hook reached on {:?} (ui_thread={})",
            std::thread::current().id(),
            on_ui_thread()
        );
    }
    if !on_ui_thread() {
        return;
    }
    if !LOGGED_UI_WAIT.swap(true, Ordering::Relaxed) {
        log::info!("native_input: event loop wait hook is draining queued work on the UI thread");
    }
    run_pending();
}

pub(super) fn install(base_live: usize, rvas: &[u64]) -> usize {
    let handler: MidHandler = before_wait;
    let mut attached = 0;
    for (rva, slot) in rvas.iter().zip(&SLOTS) {
        let addr = base_live.wrapping_add(*rva as usize);
        // SAFETY: `rva` is a `mov eax, <epoll_pwait nr>` located by sigscan inside the event loop
        // wait function; `before_wait` preserves every register through the mid-function stub.
        match unsafe { InlineHook::attach_mid_into(addr, handler, slot) } {
            Ok(hook) => {
                let _ = hook.leak();
                attached += 1;
            }
            Err(e) => log::warn!("native_input: failed to hook event loop wait rva={rva:#x}: {e}"),
        }
    }
    log::info!("native_input: attached {attached}/{} event loop wait hooks", rvas.len());
    attached
}
