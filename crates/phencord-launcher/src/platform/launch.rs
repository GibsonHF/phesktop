use std::path::Path;

#[cfg(any(target_os = "macos", target_os = "windows"))]
use anyhow::bail;
#[cfg(unix)]
use anyhow::Context;
use anyhow::Result;
use phencord_common::PhencordPaths;

use super::resolve_executable;

#[cfg(target_os = "macos")]
pub fn launch_with_loader(
    paths: &PhencordPaths,
    app_path: &Path,
    loader_lib: &Path,
    safe_mode: bool,
) -> Result<()> {
    use phencord_common::paths::file_sha256;
    use std::fs;
    use std::process::Command;

    if !app_path.is_dir() {
        bail!(
            "expected a .app bundle directory for macOS shadow copy, got {}",
            app_path.display()
        );
    }

    let src_exe = resolve_executable(app_path)?;
    let src_sha = file_sha256(&src_exe)?;

    let shadow_app = paths.shadow_dir.join("Discord Development.app");
    let stamp_path = paths.shadow_dir.join("source.sha256");
    let current_stamp = fs::read_to_string(&stamp_path).unwrap_or_default();

    if !shadow_app.exists() || current_stamp.trim() != src_sha {
        println!("Preparing ad-hoc shadow copy of Phoenix (without Hardened Runtime)...");
        if shadow_app.exists() {
            fs::remove_dir_all(&shadow_app)?;
        }
        let status = Command::new("/usr/bin/ditto")
            .arg(app_path)
            .arg(&shadow_app)
            .status()
            .context("failed to run /usr/bin/ditto")?;
        if !status.success() {
            bail!("ditto failed with status {status}");
        }
        let status = Command::new("/usr/bin/codesign")
            .args(["--force", "--deep", "--sign", "-"])
            .arg(&shadow_app)
            .status()
            .context("failed to run /usr/bin/codesign")?;
        if !status.success() {
            bail!("codesign failed with status {status}");
        }
        fs::write(&stamp_path, format!("{src_sha}\n"))?;
    }

    let shadow_exe = resolve_executable(&shadow_app)?;
    let abs_loader = fs::canonicalize(loader_lib)?;
    println!("Launching {}...", shadow_exe.display());

    let mut cmd = Command::new(&shadow_exe);
    cmd.env("DYLD_INSERT_LIBRARIES", &abs_loader)
        .env("PHENCORD_HOME", &paths.root)
        .env("PHENCORD_SAFE_MODE", if safe_mode { "1" } else { "0" });

    let child = cmd.spawn().context("failed to launch shadow Phoenix app")?;
    println!(
        "Phoenix started (pid={}). Logs: {}",
        child.id(),
        paths.log_file.display()
    );
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn launch_with_loader(
    paths: &PhencordPaths,
    app_path: &Path,
    loader_lib: &Path,
    safe_mode: bool,
) -> Result<()> {
    use std::fs;
    use std::process::Command;

    let exe = resolve_executable(app_path)?;
    let abs_loader = fs::canonicalize(loader_lib)?;
    let mut cmd = Command::new(&exe);
    cmd.env("LD_PRELOAD", &abs_loader)
        .env("PHENCORD_HOME", &paths.root)
        .env("PHENCORD_SAFE_MODE", if safe_mode { "1" } else { "0" });

    let child = cmd.spawn().context("failed to launch Phoenix with LD_PRELOAD")?;
    println!(
        "Phoenix started (pid={}). Logs: {}",
        child.id(),
        paths.log_file.display()
    );
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn launch_with_loader(
    paths: &PhencordPaths,
    app_path: &Path,
    loader_lib: &Path,
    safe_mode: bool,
) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const PAGE_READWRITE: u32 = 0x04;

    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        reserved: *mut u16,
        desktop: *mut u16,
        title: *mut u16,
        x: u32,
        y: u32,
        x_size: u32,
        y_size: u32,
        x_count_chars: u32,
        y_count_chars: u32,
        fill_attr: u32,
        flags: u32,
        show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        std_input: *mut std::ffi::c_void,
        std_output: *mut std::ffi::c_void,
        std_error: *mut std::ffi::c_void,
    }

    #[repr(C)]
    struct ProcessInformation {
        h_process: *mut std::ffi::c_void,
        h_thread: *mut std::ffi::c_void,
        dw_process_id: u32,
        dw_thread_id: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateProcessW(
            app: *const u16,
            cmd: *mut u16,
            pa: *const std::ffi::c_void,
            ta: *const std::ffi::c_void,
            inherit: i32,
            flags: u32,
            env: *const std::ffi::c_void,
            cwd: *const u16,
            si: *const StartupInfoW,
            pi: *mut ProcessInformation,
        ) -> i32;
        fn VirtualAllocEx(
            hp: *mut std::ffi::c_void,
            addr: *const std::ffi::c_void,
            size: usize,
            alloc_type: u32,
            prot: u32,
        ) -> *mut std::ffi::c_void;
        fn WriteProcessMemory(
            hp: *mut std::ffi::c_void,
            base: *mut std::ffi::c_void,
            buf: *const std::ffi::c_void,
            size: usize,
            written: *mut usize,
        ) -> i32;
        fn GetModuleHandleW(name: *const u16) -> *mut std::ffi::c_void;
        fn GetProcAddress(hmod: *mut std::ffi::c_void, name: *const u8) -> *mut std::ffi::c_void;
        fn QueueUserAPC(
            pfn: *mut std::ffi::c_void,
            thread: *mut std::ffi::c_void,
            data: usize,
        ) -> u32;
        fn ResumeThread(thread: *mut std::ffi::c_void) -> u32;
        fn TerminateProcess(hp: *mut std::ffi::c_void, exit_code: u32) -> i32;
        fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
    }

    struct SuspendedProcess {
        h_process: *mut std::ffi::c_void,
        h_thread: *mut std::ffi::c_void,
        resumed: bool,
    }

    impl SuspendedProcess {
        fn resume(&mut self) -> Result<()> {
            // SAFETY: `self.h_thread` is a valid suspended thread handle from `CreateProcessW`.
            let prev = unsafe { ResumeThread(self.h_thread) };
            if prev == u32::MAX {
                bail!("ResumeThread failed");
            }
            self.resumed = true;
            Ok(())
        }
    }

    impl Drop for SuspendedProcess {
        fn drop(&mut self) {
            // SAFETY: Terminates the suspended child on error before closing owned Win32 handles once.
            unsafe {
                if !self.resumed && !self.h_process.is_null() {
                    TerminateProcess(self.h_process, 1);
                }
                if !self.h_thread.is_null() {
                    CloseHandle(self.h_thread);
                }
                if !self.h_process.is_null() {
                    CloseHandle(self.h_process);
                }
            }
        }
    }

    fn to_wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    std::env::set_var("PHENCORD_HOME", &paths.root);
    std::env::set_var("PHENCORD_SAFE_MODE", if safe_mode { "1" } else { "0" });

    let exe = phencord_common::windows_shell::strip_verbatim_prefix(&resolve_executable(app_path)?);
    if phencord_sigscan::patcher::is_patched(&exe) {
        let child = std::process::Command::new(&exe)
            .env("PHENCORD_HOME", &paths.root)
            .env("PHENCORD_SAFE_MODE", if safe_mode { "1" } else { "0" })
            .spawn()
            .map_err(|e| anyhow::anyhow!("failed to launch {}: {e}", exe.display()))?;
        println!(
            "Phoenix started (PE-patched, pid={}). Logs: {}",
            child.id(),
            paths.log_file.display()
        );
        return Ok(());
    }
    let abs_loader =
        phencord_common::windows_shell::strip_verbatim_prefix(&std::fs::canonicalize(loader_lib)?);
    let app_w = to_wide(exe.as_os_str());
    let dll_w = to_wide(abs_loader.as_os_str());
    let kernel32_w = to_wide(OsStr::new("kernel32.dll"));

    // SAFETY: `StartupInfoW` and `ProcessInformation` are plain Win32 C structs valid when zeroed.
    let mut si: StartupInfoW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<StartupInfoW>() as u32;
    // SAFETY: Output buffer populated by `CreateProcessW`.
    let mut pi: ProcessInformation = unsafe { std::mem::zeroed() };

    // SAFETY: `app_w` is NUL-terminated UTF-16 and `si`/`pi` have valid size and alignment.
    let ok = unsafe {
        CreateProcessW(
            app_w.as_ptr(),
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_SUSPENDED,
            ptr::null(),
            ptr::null(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        bail!("CreateProcessW failed for {}", exe.display());
    }

    // Wrap handles immediately so any subsequent error terminates the suspended child and closes handles.
    let mut child = SuspendedProcess {
        h_process: pi.h_process,
        h_thread: pi.h_thread,
        resumed: false,
    };

    let bytes_len = dll_w.len() * 2;
    // SAFETY: `child.h_process` is a valid process handle created with full access by `CreateProcessW`.
    let remote = unsafe {
        VirtualAllocEx(
            child.h_process,
            ptr::null(),
            bytes_len,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if remote.is_null() {
        bail!("VirtualAllocEx failed");
    }
    let mut written = 0usize;
    // SAFETY: `remote` holds `bytes_len` writable bytes in `child.h_process`, matching `dll_w`.
    let wrote = unsafe {
        WriteProcessMemory(
            child.h_process,
            remote,
            dll_w.as_ptr().cast(),
            bytes_len,
            &mut written,
        )
    };
    if wrote == 0 || written != bytes_len {
        bail!("WriteProcessMemory failed");
    }

    // SAFETY: `kernel32_w` and `c"LoadLibraryW"` are NUL-terminated; `kernel32.dll` shares base across boot.
    let load_lib = unsafe {
        let k32 = GetModuleHandleW(kernel32_w.as_ptr());
        if k32.is_null() {
            bail!("GetModuleHandleW(kernel32.dll) failed");
        }
        GetProcAddress(k32, c"LoadLibraryW".as_ptr().cast::<u8>())
    };
    if load_lib.is_null() {
        bail!("failed to resolve kernel32!LoadLibraryW");
    }

    // SAFETY: Queues `LoadLibraryW(remote)` APC onto the suspended primary thread before entry.
    if unsafe { QueueUserAPC(load_lib, child.h_thread, remote as usize) } == 0 {
        bail!("QueueUserAPC failed");
    }
    child.resume()?;

    println!(
        "Phoenix started with APC loader injection (pid={}). Logs: {}",
        pi.dw_process_id,
        paths.log_file.display()
    );
    Ok(())
}
