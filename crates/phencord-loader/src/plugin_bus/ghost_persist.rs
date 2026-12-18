use std::collections::HashSet;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use phencord_hook::x64::MidContext;
use phencord_sigscan::PluginHookSigs;

use super::ghost_keep::{
    attach_ghost_site, ghost_message_id, ghost_vec, has_kept_ids, is_kept, read_word, restamp,
    GHOST_ROW_OFFSET, GHOST_STRIDE, MAX_SCANNED_GHOSTS, STATE_GHOSTS_LEN_OFFSET,
    STATE_GHOSTS_PTR_OFFSET,
};
use super::retry::SyncOutcome;

const GHOST_WORDS: usize = GHOST_STRIDE / size_of::<u64>();
const GHOST_RC_WORD: usize = 3;
const GHOST_ANCHOR_WORD: usize = 4;
const STATE_GHOSTS_CAP_OFFSET: usize = 0x50;
const ROW_MESSAGE_ID_OFFSET: usize = 0x7f0;
const FRAME_ROWS_LEN_OFFSET: usize = 0x30;
const FRAME_ROWS_PTR_OFFSET: usize = 0x38;
const FRAME_NOW_SECS_OFFSET: usize = 0x100;
const FRAME_NOW_NANOS_OFFSET: usize = 0x108;
const MAX_STASHED: usize = 256;
const MAX_SCANNED_ROWS: usize = 8192;
const RESERVE_ALIGN: usize = 8;

type ReserveGhosts = extern "sysv64" fn(
    vec: *mut usize,
    len: usize,
    additional: usize,
    align: usize,
    elem_size: usize,
);

type GhostRecord = [u64; GHOST_WORDS];

struct StashedGhost {
    message_id: u64,
    anchor_id: u64,
    record: GhostRecord,
}

static STASH: Mutex<Vec<StashedGhost>> = Mutex::new(Vec::new());
static STASHED: AtomicUsize = AtomicUsize::new(0);
static RESERVE: AtomicUsize = AtomicUsize::new(0);
static STASH_ATTACHED: AtomicUsize = AtomicUsize::new(0);
static RESTORE_ATTACHED: AtomicUsize = AtomicUsize::new(0);

unsafe fn read_record(ghost: usize) -> Option<GhostRecord> {
    let mut record = [0u64; GHOST_WORDS];
    for (index, word) in record.iter_mut().enumerate() {
        // SAFETY: `ghost` is an element of the host's ghost vec, `GHOST_STRIDE` bytes long.
        *word = unsafe { read_word(ghost + index * size_of::<u64>())? } as u64;
    }
    Some(record)
}

unsafe fn retain_references(record: &GhostRecord) -> Option<()> {
    let arc = record[GHOST_ROW_OFFSET / size_of::<u64>()] as usize;
    let rc = record[GHOST_RC_WORD] as usize;
    // SAFETY: both words are the host's live refcount pointers; the stash takes one extra strong each.
    unsafe {
        read_word(arc)?;
        read_word(rc)?;
        (*(arc as *const AtomicUsize)).fetch_add(1, Ordering::Relaxed);
        let rc = rc as *mut usize;
        rc.write(rc.read() + 1);
    }
    Some(())
}

unsafe fn stash_kept_ghosts(state: usize) {
    // SAFETY: `state` is the host's keyed list state, passed through from the hooked site.
    let Some((ptr, len)) = (unsafe { ghost_vec(state) }) else {
        return;
    };
    let Ok(mut stash) = STASH.try_lock() else {
        return;
    };
    for index in 0..len.min(MAX_SCANNED_GHOSTS) {
        let ghost = ptr + index * GHOST_STRIDE;
        // SAFETY: `index < len`, so the element lies inside the host's ghost vec.
        let Some(id) = (unsafe { ghost_message_id(ghost) }).filter(|&id| is_kept(id)) else {
            continue;
        };
        if stash.len() >= MAX_STASHED || stash.iter().any(|entry| entry.message_id == id) {
            continue;
        }
        // SAFETY: same live element as above.
        let Some(record) = (unsafe { read_record(ghost) }) else {
            continue;
        };
        // SAFETY: `record` was copied from a live element that still owns both references.
        if unsafe { retain_references(&record) }.is_some() {
            stash.push(StashedGhost {
                message_id: id,
                anchor_id: record[GHOST_ANCHOR_WORD],
                record,
            });
        }
    }
    STASHED.store(stash.len(), Ordering::Release);
}

unsafe fn frame_row_ids(frame: usize) -> Option<HashSet<u64>> {
    // SAFETY: `frame` is the stack frame of the host's list update function.
    let (rows, len) = unsafe {
        (
            read_word(frame + FRAME_ROWS_PTR_OFFSET)?,
            read_word(frame + FRAME_ROWS_LEN_OFFSET)?,
        )
    };
    let mut ids = HashSet::new();
    for index in 0..len.min(MAX_SCANNED_ROWS) {
        // SAFETY: `index < len`, so the slot lies inside the rows slice; each row is a live `Arc`.
        let id = unsafe {
            let row = read_word(rows + index * size_of::<usize>())?;
            read_word(row.checked_add(ROW_MESSAGE_ID_OFFSET)?)?
        };
        ids.insert(id as u64);
    }
    Some(ids)
}

unsafe fn vec_message_ids(ptr: usize, len: usize) -> HashSet<u64> {
    (0..len.min(MAX_SCANNED_GHOSTS))
        // SAFETY: `index < len`, so the element lies inside the host's ghost vec.
        .filter_map(|index| unsafe { ghost_message_id(ptr + index * GHOST_STRIDE) })
        .collect()
}

unsafe fn reserve_ghost_slots(state: usize, len: usize, additional: usize) -> Option<()> {
    // SAFETY: `state` is the host's keyed list state; its ghost vec header is `{ cap, ptr, len }`.
    let cap = unsafe { read_word(state + STATE_GHOSTS_CAP_OFFSET)? };
    if cap.saturating_sub(len) >= additional {
        return Some(());
    }
    let reserve = RESERVE.load(Ordering::Acquire);
    if reserve == 0 {
        return None;
    }
    // SAFETY: `reserve` is the host's `RawVecInner::reserve` slot value read at attach time.
    unsafe {
        let reserve = std::mem::transmute::<usize, ReserveGhosts>(reserve);
        reserve(
            (state + STATE_GHOSTS_CAP_OFFSET) as *mut usize,
            len,
            additional,
            RESERVE_ALIGN,
            GHOST_STRIDE,
        );
    }
    Some(())
}

unsafe fn restore_stashed_ghosts(state: usize, frame: usize) {
    // SAFETY: `frame` is the host's update frame and `state` its keyed list state.
    let (Some(rows), Some((ptr, len))) = (unsafe { frame_row_ids(frame) }, unsafe {
        ghost_vec(state)
    }) else {
        return;
    };
    // SAFETY: the vec was just read from `state`.
    let present = unsafe { vec_message_ids(ptr, len) };
    let Ok(mut stash) = STASH.try_lock() else {
        return;
    };
    let wanted = |entry: &StashedGhost| {
        rows.contains(&entry.anchor_id) && !present.contains(&entry.message_id)
    };
    let count = stash.iter().filter(|entry| wanted(entry)).count();
    // SAFETY: `state` is the host's keyed list state.
    if count == 0 || unsafe { reserve_ghost_slots(state, len, count) }.is_none() {
        return;
    }
    // SAFETY: the reserve above may have moved the buffer, so the header is read again.
    let Some(ptr) = (unsafe { read_word(state + STATE_GHOSTS_PTR_OFFSET) }) else {
        return;
    };
    // SAFETY: the host stores the frame's `now` at these slots before the hooked site.
    let (secs, nanos) = unsafe {
        (
            read_word(frame + FRAME_NOW_SECS_OFFSET),
            read_word(frame + FRAME_NOW_NANOS_OFFSET),
        )
    };
    let mut restored = len;
    let (due, kept): (Vec<_>, Vec<_>) = stash.drain(..).partition(wanted);
    for entry in &due {
        let slot = ptr + restored * GHOST_STRIDE;
        // SAFETY: the reserve guarantees room for `count` records past `len`; the stash hands its
        // references over with the copied record.
        unsafe {
            (slot as *mut GhostRecord).write_unaligned(entry.record);
            if let (Some(secs), Some(nanos)) = (secs, nanos) {
                restamp(slot, secs as u64, nanos as u32);
            }
        }
        restored += 1;
    }
    // SAFETY: the records below `restored` are fully written.
    unsafe { ((state + STATE_GHOSTS_LEN_OFFSET) as *mut usize).write(restored) };
    *stash = kept;
    STASHED.store(stash.len(), Ordering::Release);
}

extern "sysv64" fn ghost_stash_hook(ctx: &mut MidContext) {
    if !has_kept_ids() {
        return;
    }
    let state = ctx.rbx as usize;
    // SAFETY: `rbx` is the keyed list state at the hooked identity-change clear.
    let _ = panic::catch_unwind(AssertUnwindSafe(|| unsafe { stash_kept_ghosts(state) }));
}

extern "sysv64" fn ghost_restore_hook(ctx: &mut MidContext) {
    if STASHED.load(Ordering::Acquire) == 0 {
        return;
    }
    let (state, frame) = (ctx.rbx as usize, ctx.rsp() as usize);
    // SAFETY: `rbx` is the keyed list state and `rsp` the update frame at the hooked site.
    let _ = panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        restore_stashed_ghosts(state, frame)
    }));
}

/// # Safety
/// `base_live` and `ph` must come from a validated `init_plugin_hooks` registration.
pub(super) unsafe fn sync_ghost_persist(
    base_live: usize,
    ph: &PluginHookSigs,
    outcome: &mut SyncOutcome,
) {
    let (Some(stash), Some(restore), Some(slot)) = (
        ph.ghost_stash_rva,
        ph.ghost_restore_rva,
        ph.ghost_reserve_slot_rva,
    ) else {
        return;
    };
    if RESERVE.load(Ordering::Acquire) == 0 {
        // SAFETY: `slot` is the verified GOT slot of the host's vec reserve routine.
        let Some(reserve) = (unsafe { read_word(base_live.wrapping_add(slot as usize)) }) else {
            return;
        };
        RESERVE.store(reserve, Ordering::Release);
    }
    // SAFETY: both RVAs are verified sites of the host's list update function.
    unsafe {
        attach_ghost_site(base_live, Some(restore), ghost_restore_hook, &RESTORE_ATTACHED, outcome);
        if RESTORE_ATTACHED.load(Ordering::Acquire) != 0 {
            attach_ghost_site(base_live, Some(stash), ghost_stash_hook, &STASH_ATTACHED, outcome);
        }
    }
}

#[cfg(test)]
#[path = "tests_ghost_persist.rs"]
mod tests;
