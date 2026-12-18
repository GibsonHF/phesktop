use crate::{HookError, Result};

extern "C" {
    fn mach_thread_self() -> u32;
    fn task_threads(
        target_task: u32,
        act_list: *mut *mut u32,
        act_list_cnt: *mut u32,
    ) -> i32;
    fn thread_suspend(target_act: u32) -> i32;
    fn thread_resume(target_act: u32) -> i32;
    fn thread_get_state(
        target_act: u32,
        flavor: i32,
        old_state: *mut u32,
        old_state_cnt: *mut u32,
    ) -> i32;
    fn mach_port_deallocate(task: u32, name: u32) -> i32;
    fn vm_deallocate(target_task: u32, address: usize, size: usize) -> i32;
}

#[cfg(target_arch = "aarch64")]
unsafe fn thread_pc_and_lr(th: u32) -> Option<(usize, usize)> {
    const ARM_THREAD_STATE64: i32 = 6;
    const PTR_MASK: u64 = 0x0000_ffff_ffff_ffff;
    #[repr(C)]
    struct ArmThreadState64 {
        x: [u64; 29],
        fp: u64,
        lr: u64,
        sp: u64,
        pc: u64,
        cpsr: u32,
        pad: u32,
    }
    let mut state: ArmThreadState64 = unsafe { std::mem::zeroed() };
    let mut count = (std::mem::size_of::<ArmThreadState64>() / std::mem::size_of::<u32>()) as u32;
    let kr = unsafe {
        thread_get_state(
            th,
            ARM_THREAD_STATE64,
            (&mut state as *mut ArmThreadState64).cast::<u32>(),
            &mut count,
        )
    };
    if kr != 0 {
        return None;
    }
    Some((
        (state.pc & PTR_MASK) as usize,
        (state.lr & PTR_MASK) as usize,
    ))
}

#[cfg(target_arch = "x86_64")]
unsafe fn thread_pc_and_lr(th: u32) -> Option<(usize, usize)> {
    const X86_THREAD_STATE64: i32 = 4;
    #[repr(C)]
    struct X86ThreadState64 {
        rax: u64,
        rbx: u64,
        rcx: u64,
        rdx: u64,
        rdi: u64,
        rsi: u64,
        rbp: u64,
        rsp: u64,
        r8: u64,
        r9: u64,
        r10: u64,
        r11: u64,
        r12: u64,
        r13: u64,
        r14: u64,
        r15: u64,
        rip: u64,
        rflags: u64,
        cs: u64,
        fs: u64,
        gs: u64,
    }
    let mut state: X86ThreadState64 = unsafe { std::mem::zeroed() };
    let mut count = (std::mem::size_of::<X86ThreadState64>() / std::mem::size_of::<u32>()) as u32;
    let kr = unsafe {
        thread_get_state(
            th,
            X86_THREAD_STATE64,
            (&mut state as *mut X86ThreadState64).cast::<u32>(),
            &mut count,
        )
    };
    if kr != 0 {
        return None;
    }
    Some((state.rip as usize, 0))
}

/// Checks whether a parked thread's `pc` or `lr` falls inside `[target, patch_end)`.
/// Checking `lr` prevents resuming a thread paused inside an outlined prologue helper (`bl`)
/// whose return address points into the overwritten prologue bytes.
fn addr_conflicts(pc: usize, lr: usize, target: usize, patch_end: usize) -> bool {
    (pc >= target && pc < patch_end) || (lr >= target && lr < patch_end)
}

pub(super) struct ParkedThreads {
    task: u32,
    threads: Vec<u32>,
}

impl ParkedThreads {
    /// Suspends all other threads in the task while a `__TEXT` page briefly loses `X` and
    /// verifies no parked thread's PC lies inside `[target, target + patch_len)`.
    ///
    /// Pre-allocates `Vec` storage *before* suspending any sibling thread (and `Drop` resumes
    /// all threads *before* `Vec` deallocates), preventing heap-lock deadlocks.
    pub(super) unsafe fn suspend_others(task: u32, target: usize, patch_len: usize) -> Result<Self> {
        let patch_end = target.saturating_add(patch_len);

        for _attempt in 0..8 {
            let me = unsafe { mach_thread_self() };
            let mut list: *mut u32 = std::ptr::null_mut();
            let mut count: u32 = 0;

            let kr = unsafe { task_threads(task, &mut list, &mut count) };
            if kr != 0 {
                unsafe { mach_port_deallocate(task, me) };
                return Err(HookError::MemoryProtect {
                    addr: target,
                    code: kr,
                });
            }

            // Allocate full capacity BEFORE suspending any thread so `push` never calls malloc.
            let mut threads = Vec::with_capacity(count as usize);
            if !list.is_null() && count > 0 {
                let slice = unsafe { std::slice::from_raw_parts(list, count as usize) };
                for &th in slice {
                    if th != me && unsafe { thread_suspend(th) } == 0 {
                        threads.push(th);
                    } else {
                        unsafe { mach_port_deallocate(task, th) };
                    }
                }
                unsafe {
                    vm_deallocate(
                        task,
                        list as usize,
                        (count as usize) * std::mem::size_of::<u32>(),
                    );
                }
            }
            unsafe { mach_port_deallocate(task, me) };

            let parked = Self { task, threads };
            let conflict = parked.threads.iter().any(|&th| {
                unsafe { thread_pc_and_lr(th) }
                    .is_some_and(|(pc, lr)| addr_conflicts(pc, lr, target, patch_end))
            });
            if !conflict {
                return Ok(parked);
            }
            // Resume all threads before yielding and retrying.
            drop(parked);
            std::thread::yield_now();
        }

        Err(HookError::Busy { addr: target })
    }
}

impl Drop for ParkedThreads {
    fn drop(&mut self) {
        // Runs before `self.threads` drops, so every sibling thread is resumed before `free`.
        for &th in &self.threads {
            unsafe {
                thread_resume(th);
                mach_port_deallocate(self.task, th);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::addr_conflicts;

    #[test]
    fn addr_conflicts_catches_both_pc_and_lr_inside_patch_range() {
        let target = 0x1_0000_1000usize;
        let patch_end = target + 16;
        // Clean PC and LR outside the patched prologue.
        assert!(!addr_conflicts(target + 0x40, target - 4, target, patch_end));
        // PC directly inside the patched prologue.
        assert!(addr_conflicts(target + 4, 0, target, patch_end));
        // PC inside an outlined prologue helper while LR points to `target + 8`.
        assert!(addr_conflicts(0x1_0000_9070, target + 8, target, patch_end));
        // Boundary: `patch_end` itself is the first unpatched instruction.
        assert!(!addr_conflicts(patch_end, patch_end, target, patch_end));
    }
}
