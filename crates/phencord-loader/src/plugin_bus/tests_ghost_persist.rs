use std::sync::atomic::Ordering;
use std::sync::{MutexGuard, PoisonError};

use super::super::ghost_keep::{clear, replace, ROW_ID_OFFSET};
use super::{
    restore_stashed_ghosts, stash_kept_ghosts, GhostRecord, RESERVE, STASH, STASHED,
};

const ROW_MESSAGE_ID_OFFSET: usize = 0x808;

fn lock() -> MutexGuard<'static, ()> {
    let guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    ROW_ID_OFFSET.store(ROW_MESSAGE_ID_OFFSET, Ordering::Release);
    guard
}

const ANCHOR_ID: u64 = 900;
const KEPT_ID: u64 = 4242;

struct FakeRow(Vec<u64>);

impl FakeRow {
    fn with_id(id: u64) -> Self {
        let mut words = vec![1u64; ROW_MESSAGE_ID_OFFSET / 8 + 1];
        words[ROW_MESSAGE_ID_OFFSET / 8] = id;
        Self(words)
    }

    fn ptr(&self) -> u64 {
        self.0.as_ptr() as u64
    }
}

fn ghost_of(row: &FakeRow, rc: &mut usize, anchor: u64) -> GhostRecord {
    [100, 7, row.ptr(), std::ptr::from_mut(rc) as u64, anchor, 0]
}

fn state_of(ghosts: &mut [GhostRecord], len: usize) -> [u64; 16] {
    let mut state = [0u64; 16];
    state[0x50 / 8] = ghosts.len() as u64;
    state[0x58 / 8] = ghosts.as_mut_ptr() as u64;
    state[0x60 / 8] = len as u64;
    state
}

fn frame_of(rows: &[u64], secs: u64, nanos: u32) -> Vec<u64> {
    let mut frame = vec![0u64; 0x40];
    frame[0x30 / 8] = rows.len() as u64;
    frame[0x38 / 8] = rows.as_ptr() as u64;
    frame[0x100 / 8] = secs;
    frame[0x108 / 8] = u64::from(nanos);
    frame
}

fn reset() {
    STASH.lock().unwrap_or_else(PoisonError::into_inner).clear();
    STASHED.store(0, Ordering::Release);
    RESERVE.store(0, Ordering::Release);
    clear();
}

extern "sysv64" fn grow_into_leaked_buffer(
    vec: *mut usize,
    len: usize,
    additional: usize,
    _align: usize,
    _elem_size: usize,
) {
    let mut grown: Vec<GhostRecord> = Vec::with_capacity(len + additional);
    // SAFETY: the test passes a `{ cap, ptr, len }` header whose first `len` records are valid.
    unsafe {
        let old = (*vec.add(1)) as *const GhostRecord;
        grown.extend_from_slice(std::slice::from_raw_parts(old, len));
        *vec = grown.capacity();
        *vec.add(1) = grown.as_mut_ptr() as usize;
    }
    std::mem::forget(grown);
}

#[test]
fn stash_takes_references_for_kept_ghosts_only() {
    let _guard = lock();
    reset();
    let (kept, other) = (FakeRow::with_id(KEPT_ID), FakeRow::with_id(KEPT_ID + 1));
    let (mut kept_rc, mut other_rc) = (1usize, 1usize);
    let mut ghosts = [
        ghost_of(&other, &mut other_rc, ANCHOR_ID),
        ghost_of(&kept, &mut kept_rc, ANCHOR_ID),
    ];
    let state = state_of(&mut ghosts, 2);
    replace([KEPT_ID], []);

    unsafe { stash_kept_ghosts(state.as_ptr() as usize) };
    unsafe { stash_kept_ghosts(state.as_ptr() as usize) };

    assert_eq!(STASHED.load(Ordering::Acquire), 1);
    assert_eq!(kept.0[0], 2);
    assert_eq!(kept_rc, 2);
    assert_eq!(other.0[0], 1);
    assert_eq!(other_rc, 1);
    reset();
}

#[test]
fn restore_reinserts_stashed_ghost_when_its_anchor_row_is_listed() {
    let _guard = lock();
    reset();
    let kept = FakeRow::with_id(KEPT_ID);
    let anchor = FakeRow::with_id(ANCHOR_ID);
    let mut rc = 1usize;
    let mut old = [ghost_of(&kept, &mut rc, ANCHOR_ID)];
    let old_state = state_of(&mut old, 1);
    replace([KEPT_ID], []);
    unsafe { stash_kept_ghosts(old_state.as_ptr() as usize) };

    let mut buffer = [[0u64; 6]; 4];
    let mut state = state_of(&mut buffer, 0);
    let rows = [anchor.ptr()];
    let frame = frame_of(&rows, 5000, 42);
    unsafe { restore_stashed_ghosts(state.as_mut_ptr() as usize, frame.as_ptr() as usize) };

    assert_eq!(state[0x60 / 8], 1);
    assert_eq!(buffer[0][0], 5000);
    assert_eq!(buffer[0][1] as u32, 42);
    assert_eq!(buffer[0][2], kept.ptr());
    assert_eq!(buffer[0][4], ANCHOR_ID);
    assert_eq!(STASHED.load(Ordering::Acquire), 0);
    assert_eq!(kept.0[0], 2);
    reset();
}

#[test]
fn restore_keeps_the_stash_when_the_anchor_row_is_missing() {
    let _guard = lock();
    reset();
    let kept = FakeRow::with_id(KEPT_ID);
    let stranger = FakeRow::with_id(ANCHOR_ID + 1);
    let mut rc = 1usize;
    let mut old = [ghost_of(&kept, &mut rc, ANCHOR_ID)];
    let old_state = state_of(&mut old, 1);
    replace([KEPT_ID], []);
    unsafe { stash_kept_ghosts(old_state.as_ptr() as usize) };

    let mut buffer = [[0u64; 6]; 4];
    let mut state = state_of(&mut buffer, 0);
    let rows = [stranger.ptr()];
    let frame = frame_of(&rows, 5000, 42);
    unsafe { restore_stashed_ghosts(state.as_mut_ptr() as usize, frame.as_ptr() as usize) };

    assert_eq!(state[0x60 / 8], 0);
    assert_eq!(STASHED.load(Ordering::Acquire), 1);
    reset();
}

#[test]
fn restore_grows_the_host_vec_when_it_is_full() {
    let _guard = lock();
    reset();
    let kept = FakeRow::with_id(KEPT_ID);
    let anchor = FakeRow::with_id(ANCHOR_ID);
    let mut rc = 1usize;
    let mut old = [ghost_of(&kept, &mut rc, ANCHOR_ID)];
    let old_state = state_of(&mut old, 1);
    replace([KEPT_ID], []);
    unsafe { stash_kept_ghosts(old_state.as_ptr() as usize) };
    RESERVE.store(grow_into_leaked_buffer as *const () as usize, Ordering::Release);

    let mut state = state_of(&mut [], 0);
    state[0x58 / 8] = 8;
    let rows = [anchor.ptr()];
    let frame = frame_of(&rows, 9, 1);
    unsafe { restore_stashed_ghosts(state.as_mut_ptr() as usize, frame.as_ptr() as usize) };

    assert_eq!(state[0x60 / 8], 1);
    assert!(state[0x50 / 8] >= 1);
    let grown = state[0x58 / 8] as *const GhostRecord;
    assert_eq!(unsafe { (*grown)[2] }, kept.ptr());
    reset();
}
