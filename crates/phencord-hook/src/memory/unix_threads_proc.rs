use std::ffi::c_void;

use super::unix_threads_sys::{get_errno, tgkill};

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ThreadComm {
    pub bytes: [u8; 16],
    pub len: usize,
}

impl ThreadComm {
    pub(super) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or("?")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NonResponderState {
    Exited,
    Deliverable,
    BlockedInSyscall { pc: usize },
    BlockedRunning,
    BlockedUnknown { comm: ThreadComm },
}

impl PartialEq for ThreadComm {
    fn eq(&self, other: &Self) -> bool {
        self.bytes[..self.len] == other.bytes[..other.len]
    }
}

impl Eq for ThreadComm {}

fn format_proc_path(buf: &mut [u8; 64], tid: libc::pid_t, suffix: &[u8]) -> *const libc::c_char {
    const PREFIX: &[u8] = b"/proc/self/task/";
    let mut pos = 0usize;
    buf[..PREFIX.len()].copy_from_slice(PREFIX);
    pos += PREFIX.len();

    let mut digits = [0u8; 12];
    let mut n = tid as u32;
    let mut dlen = 0usize;
    if n == 0 {
        digits[0] = b'0';
        dlen = 1;
    } else {
        while n > 0 && dlen < digits.len() {
            digits[dlen] = b'0' + (n % 10) as u8;
            n /= 10;
            dlen += 1;
        }
    }
    for i in (0..dlen).rev() {
        buf[pos] = digits[i];
        pos += 1;
    }
    buf[pos..pos + suffix.len()].copy_from_slice(suffix);
    pos += suffix.len();
    buf[pos] = 0;
    buf.as_ptr().cast::<libc::c_char>()
}

fn read_proc_file(path: *const libc::c_char, out: &mut [u8]) -> std::result::Result<usize, i32> {
    let fd = loop {
        // SAFETY: `path` is a NUL-terminated stack buffer; raw `open` takes no heap locks.
        let fd = unsafe { libc::open(path, libc::O_RDONLY | libc::O_CLOEXEC) };
        if fd >= 0 {
            break fd;
        }
        let err = get_errno();
        if err != libc::EINTR {
            return Err(err);
        }
    };

    let mut total = 0usize;
    let mut read_err = None;
    while total < out.len() {
        // SAFETY: `fd` is open and `out[total..]` is a valid writable stack slice.
        let n = unsafe {
            libc::read(
                fd,
                out[total..].as_mut_ptr().cast::<c_void>(),
                out.len() - total,
            )
        };
        if n == 0 {
            break;
        }
        if n < 0 {
            let err = get_errno();
            if err == libc::EINTR {
                continue;
            }
            read_err = Some(err);
            break;
        }
        total += n as usize;
    }

    // SAFETY: `fd` was opened above and is closed once.
    unsafe {
        libc::close(fd);
    }
    match read_err {
        Some(err) => Err(err),
        None => Ok(total),
    }
}

fn parse_hex_u64(raw: &[u8]) -> Option<u64> {
    let trimmed = raw
        .strip_prefix(b"0x")
        .or_else(|| raw.strip_prefix(b"0X"))
        .unwrap_or(raw);
    if trimmed.is_empty() {
        return None;
    }
    let mut val = 0u64;
    for &b in trimmed {
        let d = match b {
            b'0'..=b'9' => (b - b'0') as u64,
            b'a'..=b'f' => (b - b'a' + 10) as u64,
            b'A'..=b'F' => (b - b'A' + 10) as u64,
            _ => return None,
        };
        val = val.checked_shl(4)?.checked_add(d)?;
    }
    Some(val)
}

fn trim_ascii(mut s: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = s.split_first() {
        if b.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&b, rest)) = s.split_last() {
        if b.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Parses `/proc/self/task/<tid>/status` (raw bytes) for `Name`, `SigBlk`, and `SigIgn`.
pub(super) fn parse_status_masks(raw: &[u8]) -> Option<(ThreadComm, u64, u64)> {
    let mut comm = ThreadComm::default();
    let mut sig_blk: Option<u64> = None;
    let mut sig_ign: Option<u64> = None;
    for line in raw.split(|&b| b == b'\n') {
        if let Some(rest) = line.strip_prefix(b"Name:") {
            let name = trim_ascii(rest);
            let n = name.len().min(comm.bytes.len());
            comm.bytes[..n].copy_from_slice(&name[..n]);
            comm.len = n;
        } else if let Some(rest) = line.strip_prefix(b"SigBlk:") {
            sig_blk = parse_hex_u64(trim_ascii(rest));
        } else if let Some(rest) = line.strip_prefix(b"SigIgn:") {
            sig_ign = parse_hex_u64(trim_ascii(rest));
        }
    }
    Some((comm, sig_blk?, sig_ign?))
}

/// Parses `/proc/self/task/<tid>/syscall` for a thread known to block/ignore the park signal.
pub(super) fn parse_syscall_state(raw: &[u8], comm: ThreadComm) -> NonResponderState {
    let text = trim_ascii(raw);
    if text.starts_with(b"running") {
        return NonResponderState::BlockedRunning;
    }
    let mut iter = text
        .split(|&b| b.is_ascii_whitespace())
        .filter(|t| !t.is_empty());
    let Some(nr_tok) = iter.next() else {
        return NonResponderState::BlockedUnknown { comm };
    };
    // Kernel prints `-1 0x<sp> 0x<pc>` when stopped outside a syscall (e.g. SIGSTOP/ptrace);
    // extract its PC so we never fail open over a stopped thread inside `[target, patch_end)`.
    if nr_tok == b"-1" {
        let sp = iter.next();
        let pc_tok = iter.next();
        if sp.is_some() && iter.next().is_none() {
            if let Some(pc) = pc_tok.and_then(parse_hex_u64) {
                if pc != 0 {
                    return NonResponderState::BlockedInSyscall { pc: pc as usize };
                }
            }
        }
        return NonResponderState::BlockedUnknown { comm };
    }
    if nr_tok.starts_with(b"-") || !nr_tok.iter().all(u8::is_ascii_digit) {
        return NonResponderState::BlockedUnknown { comm };
    }
    let mut count = 1usize;
    let mut last: &[u8] = b"";
    for tok in iter {
        count += 1;
        last = tok;
    }
    // Format: `<nr> <a0> <a1> <a2> <a3> <a4> <a5> <sp> <pc>` (9 fields).
    if count >= 9 {
        if let Some(pc) = parse_hex_u64(last) {
            if pc != 0 {
                return NonResponderState::BlockedInSyscall { pc: pc as usize };
            }
        }
    }
    NonResponderState::BlockedUnknown { comm }
}

/// Inspects a single non-responder thread via raw stack-buffer `/proc` reads (zero allocation).
pub(super) fn classify_non_responder(
    pid: libc::pid_t,
    tid: libc::pid_t,
    sig: libc::c_int,
) -> NonResponderState {
    if tgkill(pid, tid, 0) != 0 && get_errno() == libc::ESRCH {
        return NonResponderState::Exited;
    }
    let mut path_buf = [0u8; 64];
    let status_path = format_proc_path(&mut path_buf, tid, b"/status");
    let mut status_buf = [0u8; 4096];
    let status_len = match read_proc_file(status_path, &mut status_buf) {
        Ok(n) => n,
        Err(e) if e == libc::ENOENT || e == libc::ESRCH => return NonResponderState::Exited,
        Err(_) => return NonResponderState::Deliverable,
    };
    let Some((comm, sig_blk, sig_ign)) = parse_status_masks(&status_buf[..status_len]) else {
        return NonResponderState::Deliverable;
    };
    let bit = if (1..=64).contains(&sig) {
        1u64 << (sig - 1)
    } else {
        return NonResponderState::Deliverable;
    };
    if ((sig_blk | sig_ign) & bit) == 0 {
        return NonResponderState::Deliverable;
    }

    let sc_path = format_proc_path(&mut path_buf, tid, b"/syscall");
    let mut sc_buf = [0u8; 256];
    match read_proc_file(sc_path, &mut sc_buf) {
        Ok(n) => parse_syscall_state(&sc_buf[..n], comm),
        Err(e) if e == libc::ENOENT || e == libc::ESRCH => NonResponderState::Exited,
        Err(e) if e == libc::EMFILE || e == libc::ENFILE => NonResponderState::Deliverable,
        Err(_) => NonResponderState::BlockedUnknown { comm },
    }
}
