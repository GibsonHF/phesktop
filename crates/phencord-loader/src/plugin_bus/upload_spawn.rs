use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};

use phencord_sigscan::MessageGateSigs;

use super::install_plugin_hooks::attach_once;
use super::message_gates::read_attachment_filename;
use super::retry::SyncOutcome;

pub(super) static UPLOAD_ID_OFF: AtomicUsize = AtomicUsize::new(0);
static ORIG_UPLOAD_SPAWN: AtomicUsize = AtomicUsize::new(0);

type UploadSpawnFn = unsafe extern "C" fn(
    usize,
    usize,
    usize,
    *const u8,
    usize,
    usize,
    usize,
) -> usize;

pub(super) unsafe fn attach_upload_spawn(
    base_live: usize,
    mg: &MessageGateSigs,
    outcome: &mut SyncOutcome,
) -> bool {
    let (Some(off), Some(_)) = (mg.upload_id_off, mg.upload_spawn_rva) else {
        return false;
    };
    UPLOAD_ID_OFF.store(off, Ordering::Release);
    let _ = unsafe {
        attach_once(
            base_live,
            mg.upload_spawn_rva,
            detour_upload_spawn as *const () as usize,
            &ORIG_UPLOAD_SPAWN,
            false,
            outcome,
        )
    };
    ORIG_UPLOAD_SPAWN.load(Ordering::Acquire) != 0
}

pub(super) unsafe extern "C" fn detour_upload_spawn(
    sret: usize,
    uploads: usize,
    channel: usize,
    upload: *const u8,
    notify: usize,
    flags: usize,
    handle: usize,
) -> usize {
    let tramp = ORIG_UPLOAD_SPAWN.load(Ordering::Acquire);
    if tramp == 0 {
        return sret;
    }
    if crate::plugins::chat_input::is_anonymise_file_names_active() {
        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
            unsafe { note_upload(upload) };
        }));
    }
    let orig: UploadSpawnFn = unsafe { std::mem::transmute(tramp) };
    unsafe { orig(sret, uploads, channel, upload, notify, flags, handle) }
}

pub(super) unsafe fn note_upload(upload: *const u8) {
    let off = UPLOAD_ID_OFF.load(Ordering::Acquire);
    let Some(name) = (unsafe { read_attachment_filename(upload) }) else {
        return;
    };
    if off == 0 {
        return;
    }
    let id = unsafe { upload.add(off).cast::<u64>().read_unaligned() };
    crate::plugins::chat_input::note_upload_spawn(id, &name);
}

#[cfg(test)]
#[path = "tests_upload_spawn.rs"]
mod tests;
