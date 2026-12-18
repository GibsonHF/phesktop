#![cfg_attr(not(all(target_os = "linux", target_arch = "x86_64")), allow(dead_code))]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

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
use super::ghost_keep::read_word;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use super::retry::SyncOutcome;

const VIEW_ROWS_LEN_DELTA: usize = 8;
const ROW_SIZE: usize = 0x70;
const ROW_TAG_OFFSET: usize = 0;
const ROW_HEADER_KEY_OFFSET: usize = 0x18;
const ROW_USER_ID_OFFSET: usize = 0x60;
const HEADER_TAG: u64 = 2;
const HEADER_PENDING_RECEIVED: u64 = 2;
const HEADER_PENDING_SENT: u64 = 3;
const RELATIONSHIP_INCOMING: u8 = 3;
const RELATIONSHIP_OUTGOING: u8 = 4;
const MAX_ROWS: usize = 4096;
const REFRESH_COOLDOWN: Duration = Duration::from_secs(3);

static WANTED: AtomicBool = AtomicBool::new(false);
static REQUESTS: Mutex<Option<Instant>> = Mutex::new(None);
static SINCE: Mutex<Option<HashMap<u64, (u8, i64)>>> = Mutex::new(None);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static ATTACHED: AtomicUsize = AtomicUsize::new(0);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static VIEW_ROWS_OFFSET: AtomicUsize = AtomicUsize::new(0);
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static REORDER_LOGGED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RowKey {
    pub(super) tag: u64,
    pub(super) header: u64,
    pub(super) user_id: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Plan {
    Keep,
    MissingData,
    Reorder(Vec<usize>),
}

pub(crate) fn set_wanted(wanted: bool) {
    WANTED.store(wanted, Ordering::Release);
    if wanted {
        request_refresh();
    }
}

fn is_pending_header(key: &RowKey) -> bool {
    key.tag == HEADER_TAG
        && matches!(key.header, HEADER_PENDING_RECEIVED | HEADER_PENDING_SENT)
}

pub(super) fn plan_order(rows: &[RowKey], since_of: impl Fn(u64) -> Option<i64>) -> Plan {
    let mut order: Vec<usize> = (0..rows.len()).collect();
    let mut missing = false;
    let mut at = 0;
    while at < rows.len() {
        if !is_pending_header(&rows[at]) {
            at += 1;
            continue;
        }
        let start = at + 1;
        let end = rows[start..]
            .iter()
            .position(|row| row.tag == HEADER_TAG)
            .map_or(rows.len(), |offset| start + offset);
        at = end;
        let dated: Vec<Option<i64>> = rows[start..end]
            .iter()
            .map(|row| since_of(row.user_id))
            .collect();
        if dated.iter().any(Option::is_none) {
            missing = true;
            continue;
        }
        let mut segment: Vec<usize> = (start..end).collect();
        segment.sort_by_key(|&index| std::cmp::Reverse(dated[index - start]));
        order[start..end].copy_from_slice(&segment);
    }
    if missing {
        Plan::MissingData
    } else if order.iter().enumerate().all(|(index, &source)| index == source) {
        Plan::Keep
    } else {
        Plan::Reorder(order)
    }
}

fn since_of(user_id: u64) -> Option<i64> {
    let cache = SINCE.lock().unwrap_or_else(PoisonError::into_inner);
    let (kind, since) = cache.as_ref()?.get(&user_id)?;
    matches!(*kind, RELATIONSHIP_INCOMING | RELATIONSHIP_OUTGOING).then_some(*since)
}

fn request_refresh() {
    {
        let mut asked = REQUESTS.lock().unwrap_or_else(PoisonError::into_inner);
        if asked.is_some_and(|at| at.elapsed() < REFRESH_COOLDOWN) {
            return;
        }
        *asked = Some(Instant::now());
    }
    crate::plugins::api::actions::read(
        |view| view.relationships(),
        |relationships| {
            let Some(relationships) = relationships else {
                return;
            };
            let fresh: HashMap<u64, (u8, i64)> = relationships
                .into_iter()
                .map(|relationship| {
                    let since = relationship
                        .since
                        .as_deref()
                        .and_then(crate::plugins::permissions_rpc_dev::parse_iso8601_epoch_secs)
                        .unwrap_or(i64::MIN);
                    (relationship.user_id, (relationship.kind, since))
                })
                .collect();
            let mut cache = SINCE.lock().unwrap_or_else(PoisonError::into_inner);
            if cache.as_ref() == Some(&fresh) {
                return;
            }
            *cache = Some(fresh);
            drop(cache);
            crate::ui_tap::request_refresh();
        },
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const MIN_ROWS_ADDR: usize = 0x10000;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const USER_ADDR_LIMIT: usize = 1 << 47;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe fn rows_vec(view: usize) -> Option<(usize, usize)> {
    let ptr_offset = VIEW_ROWS_OFFSET.load(Ordering::Acquire);
    if ptr_offset == 0 {
        return None;
    }
    // SAFETY: `view` is the friends view the hooked row renderer received in `rsi`.
    let (ptr, len) = unsafe {
        (
            read_word(view.checked_add(ptr_offset)?)?,
            read_word(view.checked_add(ptr_offset + VIEW_ROWS_LEN_DELTA)?)?,
        )
    };
    let bytes = len.checked_mul(ROW_SIZE)?;
    let plausible = ptr >= MIN_ROWS_ADDR
        && ptr.is_multiple_of(align_of::<u64>())
        && ptr.checked_add(bytes)? < USER_ADDR_LIMIT
        && (2..=MAX_ROWS).contains(&len);
    plausible.then_some((ptr, len))
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe fn read_key(row: usize) -> Option<RowKey> {
    // SAFETY: `row` lies inside the host's row vec, whose elements are `ROW_SIZE` bytes.
    unsafe {
        Some(RowKey {
            tag: read_word(row + ROW_TAG_OFFSET)? as u64,
            header: read_word(row + ROW_HEADER_KEY_OFFSET)? as u64,
            user_id: read_word(row + ROW_USER_ID_OFFSET)? as u64,
        })
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe fn has_pending_header(ptr: usize, len: usize) -> bool {
    (0..len).any(|index| {
        let row = ptr + index * ROW_SIZE;
        // SAFETY: `index < len`, so the row lies inside the host's row vec.
        let key = unsafe { read_key(row) };
        key.is_some_and(|key| is_pending_header(&key))
    })
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe fn apply_order(ptr: usize, order: &[usize]) {
    let mut original = vec![0u8; order.len() * ROW_SIZE];
    // SAFETY: the vec holds `order.len()` rows of `ROW_SIZE` bytes, as checked by `rows_vec`.
    unsafe {
        std::ptr::copy_nonoverlapping(ptr as *const u8, original.as_mut_ptr(), original.len());
        for (index, &source) in order.iter().enumerate().filter(|&(i, &s)| i != s) {
            std::ptr::copy_nonoverlapping(
                original.as_ptr().add(source * ROW_SIZE),
                (ptr + index * ROW_SIZE) as *mut u8,
                ROW_SIZE,
            );
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn sort_pending_rows(view: usize) {
    if !WANTED.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: `view` is `r14` at the hooked instruction, the friends view the renderer indexes.
    let Some((ptr, len)) = (unsafe { rows_vec(view) }) else {
        return;
    };
    // SAFETY: `rows_vec` bounded `len` rows of `ROW_SIZE` bytes starting at `ptr`.
    if !unsafe { has_pending_header(ptr, len) } {
        return;
    }
    let mut keys = Vec::with_capacity(len);
    for index in 0..len {
        // SAFETY: `index < len`, so the row lies inside the host's row vec.
        let Some(key) = (unsafe { read_key(ptr + index * ROW_SIZE) }) else {
            return;
        };
        keys.push(key);
    }
    match plan_order(&keys, since_of) {
        Plan::Keep => {}
        Plan::MissingData => request_refresh(),
        // SAFETY: the plan permutes exactly the `len` rows read above.
        Plan::Reorder(order) => {
            unsafe { apply_order(ptr, &order) };
            if !REORDER_LOGGED.swap(true, Ordering::Relaxed) {
                log::info!("plugin_bus: friend rows reordered (rows={len})");
            }
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) extern "sysv64" fn friend_rows_hook(ctx: &mut MidContext) {
    let _ = panic::catch_unwind(AssertUnwindSafe(|| sort_pending_rows(ctx.r14 as usize)));
}

/// # Safety
/// `base_live` and `ph` must come from a validated `init_plugin_hooks` registration.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) unsafe fn sync_friend_rows_hook(
    base_live: usize,
    ph: &PluginHookSigs,
    outcome: &mut SyncOutcome,
) {
    let (Some(rva), Some(vec_off)) = (ph.friend_rows_rva, ph.friend_rows_vec_off) else {
        return;
    };
    if !WANTED.load(Ordering::Acquire) || ATTACHED.load(Ordering::Acquire) != 0 {
        return;
    }
    VIEW_ROWS_OFFSET.store(vec_off as usize, Ordering::Release);
    let addr = base_live.wrapping_add(rva as usize);
    // SAFETY: `friend_rows_rva` is the verified row fetch of the friends list renderer.
    match unsafe { InlineHook::attach_mid_into(addr, friend_rows_hook, &ATTACHED) } {
        Ok(hook) => {
            let _ = hook.leak();
            log::info!("plugin_bus: attached friend rows hook (rva={rva:#x})");
        }
        Err(e) => {
            outcome.record_hook_error(&e);
            log::warn!("plugin_bus: failed to hook friend rows rva={rva:#x}: {e}");
        }
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "tests_friend_rows.rs"]
mod tests;
