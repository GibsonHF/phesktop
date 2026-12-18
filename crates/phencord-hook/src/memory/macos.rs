use std::sync::{Mutex, OnceLock};

use super::macos_threads::ParkedThreads;
use crate::{HookError, Result};

#[cfg(target_arch = "aarch64")]
const MAP_JIT: i32 = 0x0800;

static PATCH_LOCK: Mutex<()> = Mutex::new(());

extern "C" {
    static mach_task_self_: u32;
    fn sys_icache_invalidate(start: *mut std::ffi::c_void, len: usize);
    #[cfg(target_arch = "aarch64")]
    fn pthread_jit_write_protect_np(enabled: i32);
}

pub fn page_size() -> usize {
    // SAFETY: `sysconf(_SC_PAGESIZE)` is thread-safe and returns a positive power-of-two page size on macOS.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

type PatcherFn = unsafe extern "C" fn(
    task: u64,
    page_start: u64,
    page_len: u64,
    dst: *mut u8,
    src: *const u8,
    nbytes: usize,
) -> i32;

/// Tiny standalone machine-code patcher placed on its own separate executable page so
/// patching code on the caller's own `__TEXT` page never faults while `X` is stripped.
fn isolated_patcher() -> Result<PatcherFn> {
    static PATCHER: OnceLock<usize> = OnceLock::new();
    if let Some(&addr) = PATCHER.get() {
        // SAFETY: `addr` was initialized from a sealed executable page matching `PatcherFn`'s ABI.
        return Ok(unsafe { std::mem::transmute::<usize, PatcherFn>(addr) });
    }

    #[cfg(target_arch = "aarch64")]
    let code_buf = {
        // ABI args: x0=task, x1=page_start, x2=page_len, x3=dst, x4=src, x5=nbytes
        // Darwin syscall preserves x19..x28, so save x19..x24 on stack cleanly.
        let insns: &[u32] = &[
            0xa9bd_53f3, // stp x19, x20, [sp, #-48]!
            0xa901_5bf5, // stp x21, x22, [sp, #16]
            0xa902_63f7, // stp x23, x24, [sp, #32]
            0xaa00_03f3, // mov x19, x0 (task)
            0xaa01_03f4, // mov x20, x1 (page_start)
            0xaa02_03f5, // mov x21, x2 (page_len)
            0xaa03_03f6, // mov x22, x3 (dst)
            0xaa04_03f7, // mov x23, x4 (src)
            0xaa05_03f8, // mov x24, x5 (nbytes)
            // Trap 1: _kernelrpc_mach_vm_protect_trap(task, page_start, page_len, 0, RW|COPY=0x13)
            0xd280_0003, // mov x3, #0
            0xd280_0264, // mov x4, #0x13 (VM_PROT_READ|VM_PROT_WRITE|VM_PROT_COPY)
            0x9280_01b0, // mov x16, #-14
            0xd400_1001, // svc #0x80
            0x3500_01a0, // cbnz w0, done (patched below to index 29)
            // Copy loop (index 14): byte-by-byte from x23 to x22 for x24 bytes
            0xd280_0009, // mov x9, #0
            // loop (index 15):
            0xeb18_013f, // cmp x9, x24
            0x5400_00a2, // b.hs after_loop (+5 insns -> index 21)
            0x3869_6aea, // ldrb w10, [x23, x9]
            0x3829_6aca, // strb w10, [x22, x9]
            0x9100_0529, // add x9, x9, #1
            0x17ff_fffb, // b loop (-5 insns -> index 15)
            // after_loop (index 21): dsb ish; Trap 2: restore RX (0x05)
            0xd503_3b9f, // dsb ish
            0xaa13_03e0, // mov x0, x19
            0xaa14_03e1, // mov x1, x20
            0xaa15_03e2, // mov x2, x21
            0xd280_0003, // mov x3, #0
            0xd280_00a4, // mov x4, #0x05 (VM_PROT_READ|VM_PROT_EXECUTE)
            0x9280_01b0, // mov x16, #-14
            0xd400_1001, // svc #0x80
            // done (index 29):
            0xa942_63f7, // ldp x23, x24, [sp, #32]
            0xa941_5bf5, // ldp x21, x22, [sp, #16]
            0xa8c3_53f3, // ldp x19, x20, [sp], #48
            0xd65f_03c0, // ret
        ];

        // Fix cbnz delta at index 13: 29 - 13 = 16 (0x10 << 5 = 0x200).
        let mut buf = Vec::with_capacity(insns.len() * 4);
        for (i, &w) in insns.iter().enumerate() {
            let word = if i == 13 { 0x3500_0200 } else { w };
            buf.extend_from_slice(&word.to_le_bytes());
        }
        buf
    };
    #[cfg(target_arch = "aarch64")]
    let code: &[u8] = &code_buf;

    #[cfg(target_arch = "x86_64")]
    let code: &[u8] = &[
        // SysV ABI: rdi=task, rsi=page_start, rdx=page_len, rcx=dst, r8=src, r9=nbytes
        // Save callee-saved regs: push rbx, r12, r13, r14, r15, rbp
        0x53, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, 0x55,
        // Preserve arguments across Mach traps:
        0x48, 0x89, 0xfb, // mov rbx, rdi (task)
        0x49, 0x89, 0xf4, // mov r12, rsi (page_start)
        0x49, 0x89, 0xd5, // mov r13, rdx (page_len)
        0x49, 0x89, 0xce, // mov r14, rcx (dst)
        0x4d, 0x89, 0xc7, // mov r15, r8  (src)
        0x4c, 0x89, 0xcd, // mov rbp, r9  (nbytes)
        // Trap 1: _kernelrpc_mach_vm_protect_trap(task, page_start, page_len, 0, RW|COPY=0x13)
        0x45, 0x31, 0xd2, // xor r10d, r10d
        0x41, 0xb8, 0x13, 0x00, 0x00, 0x00, // mov r8d, 0x13
        0xb8, 0x0e, 0x00, 0x00, 0x01, // mov eax, 0x0100000e (SYSCALL_CLASS_MACH | 14)
        0x0f, 0x05, // syscall
        0x85, 0xc0, // test eax, eax
        0x75, 0x25, // jne done (+0x25 -> 0x55 `pop rbp`)
        // Copy nbytes from src (r15) to dst (r14):
        0x4c, 0x89, 0xf7, // mov rdi, r14
        0x4c, 0x89, 0xfe, // mov rsi, r15
        0x48, 0x89, 0xe9, // mov rcx, rbp
        0xfc, // cld
        0xf3, 0xa4, // rep movsb
        // Trap 2: restore VM_PROT_READ|VM_PROT_EXECUTE (0x05):
        0x48, 0x89, 0xdf, // mov rdi, rbx
        0x4c, 0x89, 0xe6, // mov rsi, r12
        0x4c, 0x89, 0xea, // mov rdx, r13
        0x45, 0x31, 0xd2, // xor r10d, r10d
        0x41, 0xb8, 0x05, 0x00, 0x00, 0x00, // mov r8d, 0x05
        0xb8, 0x0e, 0x00, 0x00, 0x01, // mov eax, 0x0100000e
        0x0f, 0x05, // syscall
        // done (0x55): restore callee-saved regs and return kern_return_t in eax
        0x5d, 0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0x5b, 0xc3,
    ];

    let ps = page_size();
    let ptr = alloc_and_write_trampoline(code, ps)?;
    // SAFETY: `ptr` points to a newly mapped `ps`-byte page containing `code.len()` bytes.
    unsafe {
        flush_icache(ptr as usize, code.len());
    }
    let addr = *PATCHER.get_or_init(|| ptr as usize);
    // SAFETY: `addr` is the sealed executable stub matching `PatcherFn`'s ABI.
    Ok(unsafe { std::mem::transmute::<usize, PatcherFn>(addr) })
}

/// Writes `bytes` into executable code memory at `target` and invalidates the icache.
///
/// # Safety
/// `target` must point to valid mapped executable memory covering `bytes.len()` bytes.
pub unsafe fn write_code(target: usize, bytes: &[u8]) -> Result<()> {
    let _guard = PATCH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ps = page_size();
    let start = target & !(ps - 1);
    let end = (target + bytes.len() + ps - 1) & !(ps - 1);
    let len = end - start;
    // SAFETY: `mach_task_self_` is a process-wide Mach port name populated by libsystem_kernel.
    let task = unsafe { mach_task_self_ };

    let patcher = isolated_patcher()?;

    // Park sibling threads so none execute from the target __TEXT page while X is removed
    // and verify no thread's PC lies inside `[target, target + bytes.len())`.
    // SAFETY: `task` is the current task port and `target..target+bytes.len()` is the patch range.
    let _parked = unsafe { ParkedThreads::suspend_others(task, target, bytes.len())? };

    // SAFETY: Sibling threads are parked; `patcher` runs on a separate page, flips `[start, end)`
    // to RW|COPY, copies `bytes` into `target`, and restores RX before returning.
    let kr = unsafe {
        patcher(
            task as u64,
            start as u64,
            len as u64,
            target as *mut u8,
            bytes.as_ptr(),
            bytes.len(),
        )
    };
    if kr != 0 {
        return Err(HookError::MemoryProtect {
            addr: target,
            code: kr,
        });
    }

    // SAFETY: Caller guarantees `target..target+bytes.len()` is valid mapped code memory.
    unsafe {
        flush_icache(target, bytes.len());
    }
    Ok(())
}

pub fn alloc_and_build_trampoline_near<F>(
    target: usize,
    alloc_len: usize,
    build: F,
) -> Result<(*mut u8, usize)>
where
    F: FnOnce(usize) -> Result<Vec<u8>>,
{
    #[cfg(target_arch = "aarch64")]
    {
        let _ = target;
        // SAFETY: `MAP_JIT` anonymous mapping for Apple Silicon executable trampoline pages.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                alloc_len,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANON | MAP_JIT,
                -1,
                0,
            )
        };
        if ptr != libc::MAP_FAILED {
            let code = match build(ptr as usize) {
                Ok(c) if c.len() <= alloc_len => c,
                Ok(_) => {
                    free_trampoline(ptr.cast(), alloc_len);
                    return Err(HookError::TrampolineAlloc);
                }
                Err(e) => {
                    free_trampoline(ptr.cast(), alloc_len);
                    return Err(e);
                }
            };
            // SAFETY: Thread-local JIT write enable around volatile copy into freshly mapped `MAP_JIT` page.
            unsafe {
                pthread_jit_write_protect_np(0);
                for (i, &b) in code.iter().enumerate() {
                    std::ptr::write_volatile(ptr.cast::<u8>().add(i), b);
                }
                pthread_jit_write_protect_np(1);
            }
            return Ok((ptr.cast::<u8>(), code.len()));
        }
    }

    let ps = page_size();
    let base = target & !(ps - 1);
    const MAX_DIST: usize = 0x7800_0000;
    let mut ptr: *mut std::ffi::c_void = libc::MAP_FAILED;
    for delta in [
        0x0100_0000usize,
        0x0400_0000,
        0x1000_0000,
        0x2000_0000,
        0x4000_0000,
        0x6000_0000,
    ] {
        for hint in [base.saturating_add(delta), base.saturating_sub(delta)] {
            if hint < 0x10000 {
                continue;
            }
            // SAFETY: Non-fixed anonymous RW `mmap` hint cannot clobber existing mappings.
            let cand = unsafe {
                libc::mmap(
                    hint as *mut std::ffi::c_void,
                    alloc_len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANON,
                    -1,
                    0,
                )
            };
            if cand == libc::MAP_FAILED {
                continue;
            }
            if target.abs_diff(cand as usize) <= MAX_DIST {
                ptr = cand;
                break;
            }
            // SAFETY: `cand` was just mapped with `alloc_len`.
            unsafe {
                libc::munmap(cand, alloc_len);
            }
        }
        if ptr != libc::MAP_FAILED {
            break;
        }
    }
    if ptr == libc::MAP_FAILED {
        // SAFETY: Unconstrained anonymous RW `mmap` fallback.
        ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                alloc_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
    }
    if ptr == libc::MAP_FAILED {
        return Err(HookError::TrampolineAlloc);
    }
    let code = match build(ptr as usize) {
        Ok(c) if c.len() <= alloc_len => c,
        Ok(_) => {
            free_trampoline(ptr.cast(), alloc_len);
            return Err(HookError::TrampolineAlloc);
        }
        Err(e) => {
            free_trampoline(ptr.cast(), alloc_len);
            return Err(e);
        }
    };
    // SAFETY: `ptr` is a freshly mapped RW page of `alloc_len >= code.len()` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), ptr.cast::<u8>(), code.len());
        let rc = libc::mprotect(ptr, alloc_len, libc::PROT_READ | libc::PROT_EXEC);
        if rc != 0 {
            libc::munmap(ptr, alloc_len);
            return Err(HookError::MemoryProtect {
                addr: ptr as usize,
                code: rc,
            });
        }
    }
    Ok((ptr.cast::<u8>(), code.len()))
}

pub fn alloc_and_write_trampoline(code: &[u8], alloc_len: usize) -> Result<*mut u8> {
    #[cfg(target_arch = "aarch64")]
    {
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                alloc_len,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANON | MAP_JIT,
                -1,
                0,
            )
        };
        if ptr != libc::MAP_FAILED {
            unsafe {
                pthread_jit_write_protect_np(0);
                for (i, &b) in code.iter().enumerate() {
                    std::ptr::write_volatile(ptr.cast::<u8>().add(i), b);
                }
                pthread_jit_write_protect_np(1);
            }
            return Ok(ptr.cast::<u8>());
        }
    }

    // Fallback (x86_64 or if MAP_JIT is unavailable): RW -> RX.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            alloc_len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(HookError::TrampolineAlloc);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), ptr.cast::<u8>(), code.len());
        let rc = libc::mprotect(ptr, alloc_len, libc::PROT_READ | libc::PROT_EXEC);
        if rc != 0 {
            libc::munmap(ptr, alloc_len);
            return Err(HookError::MemoryProtect {
                addr: ptr as usize,
                code: rc,
            });
        }
    }
    Ok(ptr.cast::<u8>())
}

pub fn free_trampoline(ptr: *mut u8, len: usize) {
    unsafe {
        libc::munmap(ptr.cast(), len);
    }
}

/// Invalidates the instruction cache covering `[addr, addr + len)`.
///
/// # Safety
/// `[addr, addr + len)` must be valid mapped readable/executable memory.
pub unsafe fn flush_icache(addr: usize, len: usize) {
    // SAFETY: Caller guarantees `[addr, addr + len)` is valid mapped memory.
    unsafe {
        sys_icache_invalidate(addr as *mut std::ffi::c_void, len);
    }
}
