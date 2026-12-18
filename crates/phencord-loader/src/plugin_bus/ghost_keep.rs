use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError, RwLock};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::panic::{self, AssertUnwindSafe};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::sync::atomic::AtomicU64;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_hook::x64::MidContext;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_hook::InlineHook;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use phencord_sigscan::PluginHookSigs;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use super::retry::SyncOutcome;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) const GHOST_ROW_OFFSET: usize = 0x10;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const GHOST_NANOS_OFFSET: usize = 8;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const MIN_HOST_ADDR: usize = 0x10000;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const SAMPLE_LIMIT: usize = 5;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) const STATE_GHOSTS_PTR_OFFSET: usize = 0x58;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) const STATE_GHOSTS_LEN_OFFSET: usize = 0x60;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) const GHOST_STRIDE: usize = 0x30;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) const MAX_SCANNED_GHOSTS: usize = 256;
const GRACE_SLOTS: usize = 64;
const GRACE_NANOS: u128 = 5_000_000_000;

struct GraceTable {
    seen: [Option<(u64, u64, u32)>; GRACE_SLOTS],
    next: usize,
}

impl GraceTable {
    const fn new() -> Self {
        Self {
            seen: [None; GRACE_SLOTS],
            next: 0,
        }
    }

    fn is_within_grace(&mut self, id: u64, secs: u64, nanos: u32) -> bool {
        let first = self.seen.iter().flatten().find(|entry| entry.0 == id);
        let Some(&(_, first_secs, first_nanos)) = first else {
            self.seen[self.next] = Some((id, secs, nanos));
            self.next = (self.next + 1) % GRACE_SLOTS;
            return true;
        };
        let elapsed = (u128::from(secs) * 1_000_000_000 + u128::from(nanos))
            .saturating_sub(u128::from(first_secs) * 1_000_000_000 + u128::from(first_nanos));
        elapsed <= GRACE_NANOS
    }
}

static KEPT_IDS: RwLock<BTreeSet<u64>> = RwLock::new(BTreeSet::new());
static KEPT_COUNT: AtomicUsize = AtomicUsize::new(0);
static KNOWN_IDS: RwLock<BTreeSet<u64>> = RwLock::new(BTreeSet::new());
static KNOWN_COUNT: AtomicUsize = AtomicUsize::new(0);
static KNOWING: AtomicBool = AtomicBool::new(false);
static GRACE: Mutex<GraceTable> = Mutex::new(GraceTable::new());
static WANTED: AtomicBool = AtomicBool::new(false);

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) static ROW_ID_OFFSET: AtomicUsize = AtomicUsize::new(0);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static ATTACHED: AtomicUsize = AtomicUsize::new(0);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static GATE_ATTACHED: AtomicUsize = AtomicUsize::new(0);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static CLEAR_SKIP_LOGGED: AtomicBool = AtomicBool::new(false);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static SAMPLED_IDS: [AtomicU64; SAMPLE_LIMIT] = [const { AtomicU64::new(0) }; SAMPLE_LIMIT];
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static SAMPLED_COUNT: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn set_wanted(wanted: bool) {
    WANTED.store(wanted, Ordering::Release);
}

pub(crate) fn keep(id: u64) {
    let mut ids = KEPT_IDS.write().unwrap_or_else(PoisonError::into_inner);
    ids.insert(id);
    KEPT_COUNT.store(ids.len(), Ordering::Release);
}

pub(crate) fn unkeep(id: u64) {
    let mut ids = KEPT_IDS.write().unwrap_or_else(PoisonError::into_inner);
    ids.remove(&id);
    KEPT_COUNT.store(ids.len(), Ordering::Release);
}

pub(crate) fn know(id: u64) {
    if !KNOWING.load(Ordering::Acquire) {
        return;
    }
    let mut ids = KNOWN_IDS.write().unwrap_or_else(PoisonError::into_inner);
    ids.insert(id);
    KNOWN_COUNT.store(ids.len(), Ordering::Release);
}

pub(crate) fn forget(id: u64) {
    let mut ids = KNOWN_IDS.write().unwrap_or_else(PoisonError::into_inner);
    ids.remove(&id);
    KNOWN_COUNT.store(ids.len(), Ordering::Release);
}

pub(crate) fn replace(
    kept: impl IntoIterator<Item = u64>,
    known: impl IntoIterator<Item = u64>,
) {
    KNOWING.store(true, Ordering::Release);
    let mut ids = KEPT_IDS.write().unwrap_or_else(PoisonError::into_inner);
    *ids = kept.into_iter().collect();
    KEPT_COUNT.store(ids.len(), Ordering::Release);
    let mut ids = KNOWN_IDS.write().unwrap_or_else(PoisonError::into_inner);
    *ids = known.into_iter().collect();
    KNOWN_COUNT.store(ids.len(), Ordering::Release);
}

pub(crate) fn clear() {
    replace([], []);
    KNOWING.store(false, Ordering::Release);
    *GRACE.lock().unwrap_or_else(PoisonError::into_inner) = GraceTable::new();
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) fn has_kept_ids() -> bool {
    KEPT_COUNT.load(Ordering::Acquire) != 0
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) fn is_kept(id: u64) -> bool {
    KEPT_IDS
        .try_read()
        .is_ok_and(|ids| ids.contains(&id))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn is_known(id: u64) -> bool {
    KNOWN_IDS
        .try_read()
        .is_ok_and(|ids| ids.contains(&id))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn is_within_grace(id: u64, secs: u64, nanos: u32) -> bool {
    GRACE
        .try_lock()
        .is_ok_and(|mut table| table.is_within_grace(id, secs, nanos))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) fn row_id_offset() -> Option<usize> {
    Some(ROW_ID_OFFSET.load(Ordering::Acquire)).filter(|&offset| offset != 0)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) unsafe fn read_word(addr: usize) -> Option<usize> {
    if addr < MIN_HOST_ADDR || !addr.is_multiple_of(align_of::<usize>()) {
        return None;
    }
    // SAFETY: `addr` is non-null and aligned; the caller passes it inside a live host structure.
    Some(unsafe { (addr as *const usize).read_volatile() })
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) unsafe fn ghost_message_id(ghost: usize) -> Option<u64> {
    // SAFETY: `ghost` is the first argument of the host's ghost-alive predicate, a live 0x30-byte record.
    let row = unsafe { read_word(ghost.checked_add(GHOST_ROW_OFFSET)?)? };
    // SAFETY: `row` is the `ArcInner` of the host's message row, which is larger than the located id offset.
    let id = unsafe { read_word(row.checked_add(row_id_offset()?)?)? };
    Some(id as u64)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) unsafe fn restamp(ghost: usize, secs: u64, nanos: u32) {
    // SAFETY: `ghost` was validated by `ghost_message_id`; the record starts with `{ secs: u64, nanos: u32 }`.
    unsafe {
        (ghost as *mut u64).write_unaligned(secs);
        ((ghost + GHOST_NANOS_OFFSET) as *mut u32).write_unaligned(nanos);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn sample_first_ids(id: u64) {
    let seen = SAMPLED_COUNT.load(Ordering::Relaxed);
    if seen >= SAMPLE_LIMIT
        || SAMPLED_IDS[..seen]
            .iter()
            .any(|known| known.load(Ordering::Relaxed) == id)
    {
        return;
    }
    SAMPLED_IDS[seen].store(id, Ordering::Relaxed);
    SAMPLED_COUNT.store(seen + 1, Ordering::Relaxed);
    log::info!(
        "plugin_bus: ghost row id={id} kept={} known={} ({} of {SAMPLE_LIMIT} sampled)",
        is_kept(id),
        is_known(id),
        seen + 1
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn keep_ghost_alive(ctx: &mut MidContext) {
    let nothing_to_keep = KEPT_COUNT.load(Ordering::Acquire) == 0
        && KNOWN_COUNT.load(Ordering::Acquire) == 0;
    if nothing_to_keep && SAMPLED_COUNT.load(Ordering::Relaxed) >= SAMPLE_LIMIT {
        return;
    }
    let ghost = ctx.rdi as usize;
    // SAFETY: `rdi` is the ghost record argument of the hooked predicate.
    let Some(id) = (unsafe { ghost_message_id(ghost) }) else {
        return;
    };
    sample_first_ids(id);
    let keep = is_kept(id)
        || (is_known(id) && is_within_grace(id, ctx.rsi, ctx.rdx as u32));
    if keep {
        // SAFETY: the same ghost record `ghost_message_id` just read from.
        unsafe { restamp(ghost, ctx.rsi, ctx.rdx as u32) };
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) extern "sysv64" fn ghost_alive_hook(ctx: &mut MidContext) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| keep_ghost_alive(ctx)));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) unsafe fn ghost_vec(state: usize) -> Option<(usize, usize)> {
    // SAFETY: `state` is the host's keyed list state; its ghost vec is `{ cap, ptr, len }` at +0x50.
    unsafe {
        let ptr = read_word(state.checked_add(STATE_GHOSTS_PTR_OFFSET)?)?;
        let len = read_word(state.checked_add(STATE_GHOSTS_LEN_OFFSET)?)?;
        Some((ptr, len))
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe fn holds_wanted_ghost(state: usize) -> bool {
    // SAFETY: the caller passes the host's keyed list state.
    let Some((ptr, len)) = (unsafe { ghost_vec(state) }) else {
        return false;
    };
    (0..len.min(MAX_SCANNED_GHOSTS)).any(|index| {
        // SAFETY: `index < len`, so the element lies inside the host's ghost vec.
        let id = unsafe { ghost_message_id(ptr + index * GHOST_STRIDE) };
        id.is_some_and(|id| is_kept(id) || is_known(id))
    })
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn skip_ghost_clear(ctx: &mut MidContext) {
    let animate_off = ctx.rbx as u8 != 1;
    let nothing_wanted = KEPT_COUNT.load(Ordering::Acquire) == 0
        && KNOWN_COUNT.load(Ordering::Acquire) == 0;
    if !animate_off || nothing_wanted {
        return;
    }
    // SAFETY: `rax` is the keyed list state returned by the host just before the hooked compare.
    if unsafe { holds_wanted_ghost(ctx.rax as usize) } {
        ctx.rbx = (ctx.rbx & !0xff) | 1;
        if !CLEAR_SKIP_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!("plugin_bus: animate is off, skipping the clear of ghost rows that are kept");
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) extern "sysv64" fn ghost_animate_gate_hook(ctx: &mut MidContext) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| skip_ghost_clear(ctx)));
}

/// # Safety
/// `base_live` and `ph` must come from a validated `init_plugin_hooks` registration.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) unsafe fn sync_ghost_hook(
    base_live: usize,
    ph: &PluginHookSigs,
    outcome: &mut SyncOutcome,
) {
    if !WANTED.load(Ordering::Acquire) {
        return;
    }
    let Some(row_id_off) = ph.ghost_row_id_off else {
        return;
    };
    ROW_ID_OFFSET.store(row_id_off as usize, Ordering::Release);
    // SAFETY: both RVAs are verified ghost sites whose displaced instructions the hooks replace.
    unsafe {
        attach_ghost_site(base_live, ph.ghost_alive_rva, ghost_alive_hook, &ATTACHED, outcome);
        attach_ghost_site(
            base_live,
            ph.ghost_animate_gate_rva,
            ghost_animate_gate_hook,
            &GATE_ATTACHED,
            outcome,
        );
        super::ghost_persist::sync_ghost_persist(base_live, ph, outcome);
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) unsafe fn attach_ghost_site(
    base_live: usize,
    rva: Option<u64>,
    handler: phencord_hook::x64::MidHandler,
    slot: &AtomicUsize,
    outcome: &mut SyncOutcome,
) {
    let Some(rva) = rva else {
        return;
    };
    if slot.load(Ordering::Acquire) != 0 {
        return;
    }
    let addr = base_live.wrapping_add(rva as usize);
    // SAFETY: `ghost_alive_rva` is the verified ghost-alive predicate entry whose prologue `handler` may replace.
    match unsafe { InlineHook::attach_mid_into(addr, handler, slot) } {
        Ok(hook) => {
            let _ = hook.leak();
            log::info!("plugin_bus: lazily attached ghost row hook (rva={rva:#x})");
        }
        Err(e) => {
            outcome.record_hook_error(&e);
            log::warn!("plugin_bus: failed to hook ghost rva={rva:#x}: {e}");
        }
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "tests_ghost_keep.rs"]
mod tests;
