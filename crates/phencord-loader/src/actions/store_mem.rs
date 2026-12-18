//! Fault-tolerant memory access for `State` store reads: every pointer is range-checked and every
//! read goes through the kernel (`process_vm_readv` on Linux), so a wrong offset yields `None`
//! instead of a crash.

use std::sync::atomic::{AtomicBool, Ordering};

pub(super) const MIN_PTR: usize = 0x10000;
const USER_SPACE_END: usize = 0x0000_8000_0000_0000;
pub(super) const MAX_STR_BYTES: usize = 4096;
pub(super) const MAX_TABLE_SLOTS: usize = 1 << 18;
pub(super) const MAX_ITEMS: usize = 16_384;
const GROUP_WIDTH: usize = 16;
const TABLE_HEADER_BYTES: usize = 0x20;
const INDEX_MAP_HEADER_BYTES: usize = 0x38;
const INDEX_MAP_ENTRIES_OFF: usize = 8;
const MAX_INDEX_ENTRIES: usize = 1 << 22;

static DIRECT_READS: AtomicBool = AtomicBool::new(!cfg!(target_os = "linux"));

pub(super) fn is_plausible_ptr(addr: usize, align: usize) -> bool {
    (MIN_PTR..USER_SPACE_END).contains(&addr) && addr.is_multiple_of(align.max(1))
}

pub(super) fn is_plausible_range(addr: usize, len: usize) -> bool {
    len > 0
        && (MIN_PTR..USER_SPACE_END).contains(&addr)
        && addr.checked_add(len).is_some_and(|end| end <= USER_SPACE_END)
}

#[cfg(target_os = "linux")]
fn copy_checked(addr: usize, buf: &mut [u8]) -> bool {
    if DIRECT_READS.load(Ordering::Relaxed) {
        return copy_direct(addr, buf);
    }
    let local = libc::iovec {
        iov_base: buf.as_mut_ptr().cast(),
        iov_len: buf.len(),
    };
    let remote = libc::iovec {
        iov_base: addr as *mut libc::c_void,
        iov_len: buf.len(),
    };
    // SAFETY: `local` points at `buf`; the kernel validates `remote` and fails with EFAULT
    // instead of faulting when the range is unmapped.
    let copied = unsafe { libc::process_vm_readv(libc::getpid(), &local, 1, &remote, 1, 0) };
    if copied >= 0 {
        return copied as usize == buf.len();
    }
    let errno = std::io::Error::last_os_error().raw_os_error();
    if matches!(errno, Some(libc::ENOSYS | libc::EPERM)) {
        DIRECT_READS.store(true, Ordering::Relaxed);
        return copy_direct(addr, buf);
    }
    false
}

#[cfg(not(target_os = "linux"))]
fn copy_checked(addr: usize, buf: &mut [u8]) -> bool {
    copy_direct(addr, buf)
}

fn copy_direct(addr: usize, buf: &mut [u8]) -> bool {
    if !is_plausible_range(addr, buf.len()) {
        return false;
    }
    // SAFETY: only reached where the kernel cannot validate the range for us; the range was
    // bounds-checked above and the caller holds Discord's `State` read guard.
    unsafe { std::ptr::copy_nonoverlapping(addr as *const u8, buf.as_mut_ptr(), buf.len()) };
    true
}

pub(crate) fn read_bytes(addr: usize, len: usize) -> Option<Vec<u8>> {
    if !is_plausible_range(addr, len) {
        return None;
    }
    let mut buf = vec![0u8; len];
    copy_checked(addr, &mut buf).then_some(buf)
}

pub(super) fn read_u32(addr: usize) -> Option<u32> {
    read_array::<4>(addr).map(u32::from_le_bytes)
}

pub(super) fn read_u64(addr: usize) -> Option<u64> {
    read_array::<8>(addr).map(u64::from_le_bytes)
}

pub(super) fn read_usize(addr: usize) -> Option<usize> {
    read_u64(addr).and_then(|v| usize::try_from(v).ok())
}

fn read_array<const N: usize>(addr: usize) -> Option<[u8; N]> {
    if !is_plausible_range(addr, N) {
        return None;
    }
    let mut buf = [0u8; N];
    copy_checked(addr, &mut buf).then_some(buf)
}

/// Bounds-checked little-endian view over a copied struct; out-of-range reads yield zero.
pub(super) struct Snap<'a>(pub(super) &'a [u8]);

impl Snap<'_> {
    fn array<const N: usize>(&self, off: usize) -> Option<[u8; N]> {
        self.0.get(off..off.checked_add(N)?)?.try_into().ok()
    }

    pub(super) fn u8(&self, off: usize) -> u8 {
        self.array::<1>(off).map_or(0, |b| b[0])
    }

    pub(super) fn u32(&self, off: usize) -> u32 {
        self.array(off).map_or(0, u32::from_le_bytes)
    }

    pub(super) fn u64(&self, off: usize) -> u64 {
        self.array(off).map_or(0, u64::from_le_bytes)
    }

    pub(super) fn usize(&self, off: usize) -> usize {
        usize::try_from(self.u64(off)).unwrap_or(0)
    }

    pub(super) fn option_u64(&self, tag_off: usize) -> Option<u64> {
        (self.u8(tag_off) == 1)
            .then(|| self.u64(tag_off + 8))
            .filter(|&v| v != 0)
    }

    pub(super) fn arc_str(&self, off: usize) -> Option<String> {
        arc_str_parts(self.usize(off), self.usize(off + 8))
    }

    pub(super) fn plain_opt_string(&self, off: usize) -> Option<String> {
        plain_string_parts(self.usize(off), self.usize(off + 8), self.usize(off + 16))
    }
}

pub(super) fn arc_str_parts(arc: usize, len: usize) -> Option<String> {
    if !is_plausible_ptr(arc, 8) || len > MAX_STR_BYTES {
        return None;
    }
    if len == 0 {
        return Some(String::new());
    }
    let bytes = read_bytes(arc.checked_add(0x10)?, len)?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

pub(super) fn plain_string_parts(cap: usize, ptr: usize, len: usize) -> Option<String> {
    if cap == usize::MAX {
        return None;
    }
    if len == 0 {
        return Some(String::new());
    }
    if len > MAX_STR_BYTES || len > cap || !is_plausible_ptr(ptr, 1) {
        return None;
    }
    let bytes = read_bytes(ptr, len)?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

pub(super) fn read_u64_slice(ptr: usize, len: usize, max_len: usize) -> Option<Vec<u64>> {
    if len == 0 || len > max_len || !is_plausible_ptr(ptr, 8) {
        return None;
    }
    let bytes = read_bytes(ptr, len.checked_mul(8)?)?;
    Some(
        bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| u64::from_le_bytes(*c))
            .collect(),
    )
}

/// Validated header and control bytes of a hashbrown `RawTable` (`{ ctrl, mask, growth, items }`).
pub(super) struct RawTableView {
    pub(super) ctrl: usize,
    pub(super) ctrl_bytes: Vec<u8>,
    pub(super) buckets: usize,
    pub(super) items: usize,
}

fn ctrl_mirror_matches(ctrl_bytes: &[u8], buckets: usize) -> bool {
    let (span, mirror) = if buckets >= GROUP_WIDTH {
        (GROUP_WIDTH, buckets)
    } else {
        (buckets, GROUP_WIDTH)
    };
    (0..span).all(|i| ctrl_bytes[mirror + i] == ctrl_bytes[i])
}

fn table_header(tab: usize) -> Option<(usize, usize, usize, usize)> {
    if !is_plausible_ptr(tab, 8) {
        return None;
    }
    let raw = read_bytes(tab, TABLE_HEADER_BYTES)?;
    let snap = Snap(&raw);
    let (ctrl, mask, growth, items) = (snap.usize(0), snap.usize(8), snap.usize(16), snap.usize(24));
    let buckets = mask.checked_add(1)?;
    let sane = is_plausible_ptr(ctrl, GROUP_WIDTH)
        && (3..MAX_TABLE_SLOTS).contains(&mask)
        && buckets.is_power_of_two()
        && items > 0
        && items <= mask
        && growth <= buckets;
    sane.then_some((ctrl, buckets, items, growth))
}

/// Reads and cross-checks a `RawTable` header against its control bytes: mirrored trailing group
/// and the count of occupied slots must match `items`.
pub(super) fn raw_table(tab: usize) -> Option<RawTableView> {
    let (ctrl, buckets, items, _) = table_header(tab)?;
    let ctrl_bytes = read_bytes(ctrl, buckets + GROUP_WIDTH)?;
    let occupied = ctrl_bytes[..buckets].iter().filter(|&&b| b & 0x80 == 0).count();
    (occupied == items && ctrl_mirror_matches(&ctrl_bytes, buckets)).then_some(RawTableView {
        ctrl,
        ctrl_bytes,
        buckets,
        items,
    })
}

/// Visits every occupied bucket base (`ctrl - (index + 1) * stride`) of a validated `RawTable`.
pub(super) fn scan_raw_table(tab: usize, stride: usize, mut visit: impl FnMut(usize)) {
    if stride == 0 {
        return;
    }
    let Some(view) = raw_table(tab) else {
        return;
    };
    let mut seen = 0usize;
    for (i, &b) in view.ctrl_bytes[..view.buckets].iter().enumerate() {
        if b & 0x80 != 0 {
            continue;
        }
        let Some(back) = (i + 1).checked_mul(stride) else {
            break;
        };
        let Some(bucket) = view.ctrl.checked_sub(back).filter(|&b| b >= MIN_PTR) else {
            break;
        };
        visit(bucket);
        seen += 1;
        if seen >= view.items || seen >= MAX_ITEMS {
            break;
        }
    }
}

/// Validated header of Discord's `ChannelMap` (`{ cap, entries, len, ctrl, mask, growth, items }`,
/// starting `entries_off - 8` bytes into the map).
pub(super) struct IndexMapView {
    pub(super) entries: usize,
    pub(super) len: usize,
}

pub(super) fn index_map(map: usize, entries_off: usize) -> Option<IndexMapView> {
    let header = map.checked_add(entries_off.checked_sub(INDEX_MAP_ENTRIES_OFF)?)?;
    if !is_plausible_ptr(map, 8) {
        return None;
    }
    let raw = read_bytes(header, INDEX_MAP_HEADER_BYTES)?;
    let snap = Snap(&raw);
    let (cap, entries, len) = (snap.usize(0), snap.usize(8), snap.usize(16));
    let (ctrl, mask, items) = (snap.usize(0x18), snap.usize(0x20), snap.usize(0x30));
    let buckets = mask.checked_add(1)?;
    let sane = len > 0
        && len <= cap
        && cap <= MAX_INDEX_ENTRIES
        && is_plausible_ptr(entries, 8)
        && items <= len
        && mask < MAX_INDEX_ENTRIES
        && buckets.is_power_of_two()
        && is_plausible_ptr(ctrl, GROUP_WIDTH);
    if !sane {
        return None;
    }
    let edge = read_bytes(ctrl, GROUP_WIDTH.min(buckets) + GROUP_WIDTH.min(buckets))?;
    let head = GROUP_WIDTH.min(buckets);
    let mirror_ok = if buckets >= GROUP_WIDTH {
        let tail = read_bytes(ctrl + buckets, GROUP_WIDTH)?;
        tail[..] == edge[..GROUP_WIDTH]
    } else {
        edge.len() == head * 2
    };
    mirror_ok.then_some(IndexMapView { entries, len })
}

impl IndexMapView {
    pub(super) fn owns_entry(&self, entry: usize, stride: usize) -> bool {
        entry
            .checked_sub(self.entries)
            .is_some_and(|rel| rel % stride == 0 && rel / stride < self.len)
    }
}
