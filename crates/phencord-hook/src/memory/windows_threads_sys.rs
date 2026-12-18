use std::ffi::c_void;
use std::mem::{align_of, offset_of, size_of};
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

pub(super) const THREAD_SUSPEND_RESUME: u32 = 0x0002;
pub(super) const THREAD_GET_CONTEXT: u32 = 0x0008;
pub(super) const THREAD_QUERY_LIMITED_INFORMATION: u32 = 0x0800;
pub(super) const THREAD_PARK_ACCESS: u32 =
    THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_LIMITED_INFORMATION;
pub(super) const STATUS_NO_MORE_ENTRIES: i32 = 0x8000_001Au32 as i32;
const THREAD_AM_I_LAST_THREAD: u32 = 12;
const STILL_ACTIVE: u32 = 259;

pub(super) type NtQueryInformationThreadFn = unsafe extern "system" fn(
    thread_handle: *mut c_void,
    info_class: u32,
    info: *mut c_void,
    info_len: u32,
    return_len: *mut u32,
) -> i32;

pub(super) type NtGetNextThreadFn = unsafe extern "system" fn(
    process_handle: *mut c_void,
    thread_handle: *mut c_void,
    desired_access: u32,
    handle_attributes: u32,
    flags: u32,
    new_thread_handle: *mut *mut c_void,
) -> i32;

pub(super) struct NtdllApi {
    pub(super) query_info_thread: Option<NtQueryInformationThreadFn>,
    pub(super) get_next_thread: Option<NtGetNextThreadFn>,
}

static NTDLL: OnceLock<NtdllApi> = OnceLock::new();

#[cfg(test)]
static FORCE_CTX_FAIL: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
pub(super) fn set_force_ctx_fail(enabled: bool) {
    FORCE_CTX_FAIL.store(enabled, Ordering::Release);
}

#[cfg(target_arch = "x86_64")]
const CONTEXT_CONTROL: u32 = 0x0010_0001;

#[cfg(target_arch = "x86_64")]
#[repr(C, align(16))]
struct ThreadContext {
    _p_home: [u64; 6],
    context_flags: u32,
    _mx_csr: u32,
    _segs: [u16; 6],
    _eflags: u32,
    _debug_regs: [u64; 6],
    _gprs: [u64; 16],
    rip: u64,
    _xmm_save: [u8; 512],
    _vector_regs: [[u64; 2]; 26],
    _tail: [u64; 6],
}

#[cfg(target_arch = "x86_64")]
const _: () = {
    assert!(size_of::<ThreadContext>() == 0x4d0);
    assert!(align_of::<ThreadContext>() == 16);
    assert!(offset_of!(ThreadContext, context_flags) == 0x30);
    assert!(offset_of!(ThreadContext, rip) == 0xf8);
};

#[cfg(target_arch = "aarch64")]
const CONTEXT_CONTROL: u32 = 0x0040_0001;

#[cfg(target_arch = "aarch64")]
#[repr(C, align(16))]
struct ThreadContext {
    context_flags: u32,
    _cpsr: u32,
    _x: [u64; 31],
    _sp: u64,
    pc: u64,
    _v: [[u64; 2]; 32],
    _fpcr: u32,
    _fpsr: u32,
    _bcr: [u32; 8],
    _bvr: [u64; 8],
    _wcr: [u32; 2],
    _wvr: [u64; 2],
}

#[cfg(target_arch = "aarch64")]
const _: () = {
    assert!(size_of::<ThreadContext>() == 0x390);
    assert!(align_of::<ThreadContext>() == 16);
    assert!(offset_of!(ThreadContext, context_flags) == 0x0);
    assert!(offset_of!(ThreadContext, pc) == 0x108);
};

#[link(name = "kernel32")]
extern "system" {
    pub(super) fn GetCurrentProcess() -> *mut c_void;
    fn GetCurrentThread() -> *mut c_void;
    pub(super) fn GetCurrentThreadId() -> u32;
    pub(super) fn GetThreadId(h_thread: *mut c_void) -> u32;
    fn GetExitCodeThread(h_thread: *mut c_void, lp_exit_code: *mut u32) -> i32;
    pub(super) fn SuspendThread(h_thread: *mut c_void) -> u32;
    pub(super) fn ResumeThread(h_thread: *mut c_void) -> u32;
    fn GetThreadContext(h_thread: *mut c_void, lp_context: *mut ThreadContext) -> i32;
    pub(super) fn CloseHandle(h_object: *mut c_void) -> i32;
    fn GetModuleHandleA(lp_module_name: *const i8) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const i8) -> *const c_void;
}

pub(super) fn ntdll_api() -> &'static NtdllApi {
    NTDLL.get_or_init(|| {
        // SAFETY: `ntdll.dll` is always mapped in every Win32 process; static NUL-terminated names.
        let module = unsafe { GetModuleHandleA(c"ntdll.dll".as_ptr()) };
        if module.is_null() {
            return NtdllApi {
                query_info_thread: None,
                get_next_thread: None,
            };
        }
        // SAFETY: `module` is `ntdll.dll`; resolved function pointer matches documented NT ABI.
        let query_info_thread = unsafe {
            let p = GetProcAddress(module, c"NtQueryInformationThread".as_ptr());
            (!p.is_null())
                .then(|| std::mem::transmute::<*const c_void, NtQueryInformationThreadFn>(p))
        };
        // SAFETY: `module` is `ntdll.dll`; resolved function pointer matches `NtGetNextThread` ABI.
        let get_next_thread = unsafe {
            let p = GetProcAddress(module, c"NtGetNextThread".as_ptr());
            (!p.is_null()).then(|| std::mem::transmute::<*const c_void, NtGetNextThreadFn>(p))
        };
        NtdllApi {
            query_info_thread,
            get_next_thread,
        }
    })
}

/// Fast single-thread check using `NtQueryInformationThread(ThreadAmILastThread)`.
/// When `true`, no other thread exists in this process so parking is unnecessary.
pub(super) fn am_i_last_thread() -> bool {
    let Some(query) = ntdll_api().query_info_thread else {
        return false;
    };
    let mut is_last: u32 = 0;
    let mut ret_len: u32 = 0;
    // SAFETY: `GetCurrentThread()` is always valid; `is_last` is a 4-byte `ULONG` matching
    // `ThreadAmILastThread` (info class 12).
    let status = unsafe {
        query(
            GetCurrentThread(),
            THREAD_AM_I_LAST_THREAD,
            (&mut is_last as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
            &mut ret_len,
        )
    };
    status >= 0 && is_last != 0
}

pub(super) fn thread_already_exited(h: *mut c_void) -> bool {
    let mut code: u32 = STILL_ACTIVE;
    // SAFETY: `h` was opened with `THREAD_QUERY_LIMITED_INFORMATION`.
    unsafe { GetExitCodeThread(h, &mut code) != 0 && code != STILL_ACTIVE }
}

/// Reads the instruction pointer of an already-suspended sibling thread.
///
/// Calling `GetThreadContext` after `SuspendThread` also serves as a kernel barrier ensuring
/// the target thread has stopped executing user-mode code on all CPUs.
pub(super) fn thread_pc(h: *mut c_void) -> Option<usize> {
    #[cfg(test)]
    if FORCE_CTX_FAIL.load(Ordering::Acquire) {
        return None;
    }
    // SAFETY: `ThreadContext` is POD (`repr(C, align(16))`), zero-initialization is valid.
    let mut ctx: ThreadContext = unsafe { std::mem::zeroed() };
    ctx.context_flags = CONTEXT_CONTROL;
    // SAFETY: `h` is a suspended thread handle opened with `THREAD_GET_CONTEXT` and `ctx` is
    // 16-byte aligned with `context_flags = CONTEXT_CONTROL`.
    if unsafe { GetThreadContext(h, &mut ctx) } == 0 {
        return None;
    }
    #[cfg(target_arch = "x86_64")]
    {
        Some(ctx.rip as usize)
    }
    #[cfg(target_arch = "aarch64")]
    {
        Some(ctx.pc as usize)
    }
}
