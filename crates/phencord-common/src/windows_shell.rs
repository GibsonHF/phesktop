//! Windows shell integration: Control Panel ("Programs and Features") Uninstall
//! registry entry under `HKCU` (zero admin/UAC required), Start Menu `.lnk` shortcut,
//! and verbatim `\\?\` path normalization.

use std::path::{Path, PathBuf};

/// Display name registered in Windows Control Panel ("Programs and Features").
pub const WINDOWS_DISPLAY_NAME: &str = "Discord Development";
/// Start Menu `.lnk` filename matching stock Discord Development.
pub const WINDOWS_SHORTCUT_FILENAME: &str = "Discord Development.lnk";
/// Shortcut description matching stock Discord Development.
pub const WINDOWS_SHORTCUT_DESCRIPTION: &str = "Discord Development";
/// Legacy Start Menu `.lnk` filename cleaned up on reinstall or uninstall.
pub const LEGACY_WINDOWS_SHORTCUT_FILENAME: &str = "Discord Phoenix (Phencord).lnk";

/// Builds a Start Menu `.lnk` path under `%APPDATA%\Microsoft\Windows\Start Menu\Programs`.
pub fn start_menu_shortcut_path_from(appdata: &Path, filename: &str) -> PathBuf {
    appdata
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join(filename)
}

/// Strips the Windows extended-length path prefix (`\\?\` or `\\?\UNC\`) produced by
/// `std::fs::canonicalize` so spawned executables, registry entries, and shortcuts receive
/// standard Win32 paths.
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// Formats the Control Panel `UninstallString` invoking `phencord.exe uninstall --app <exe>`.
pub fn format_uninstall_command(launcher_exe: &Path, phoenix_exe: &Path) -> String {
    let launcher = strip_verbatim_prefix(launcher_exe);
    let phoenix = strip_verbatim_prefix(phoenix_exe);
    format!(
        "\"{}\" uninstall --app \"{}\"",
        launcher.display(),
        phoenix.display()
    )
}

/// Picks the best `DisplayIcon` string (`app.ico` next to the binary if present, else `<exe>,0`).
pub fn choose_display_icon(phoenix_exe: &Path) -> String {
    let clean_exe = strip_verbatim_prefix(phoenix_exe);
    if let Some(dir) = clean_exe.parent() {
        let ico = dir.join("app.ico");
        if ico.is_file() {
            return ico.display().to_string();
        }
    }
    format!("{},0", clean_exe.display())
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use crate::PhencordPaths;
    use anyhow::{bail, Context, Result};
    use std::ffi::{c_void, OsStr};
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    const UNINSTALL_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Phencord";

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;
    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const CLSID_SHELL_LINK: Guid = Guid {
        data1: 0x0002_1401,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };
    const IID_ISHELL_LINK_W: Guid = Guid {
        data1: 0x0002_14F9,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };
    const IID_IPERSIST_FILE: Guid = Guid {
        data1: 0x0000_010B,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    fn to_wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    fn estimate_dir_kb(dir: &Path) -> u32 {
        let mut total = 0u64;
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten() {
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if meta.is_file() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
        let kb = total / 1024;
        u32::try_from(kb.max(10_240)).unwrap_or(u32::MAX)
    }

    fn write_uninstall_registry(
        phoenix_exe: &Path,
        paths: &PhencordPaths,
        version: &str,
    ) -> Result<()> {
        let clean_exe = strip_verbatim_prefix(phoenix_exe);
        let install_dir = clean_exe
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| strip_verbatim_prefix(&paths.root));
        let launcher_exe = strip_verbatim_prefix(&paths.root.join("bin").join("phencord.exe"));
        let uninstall_cmd = format_uninstall_command(&launcher_exe, &clean_exe);
        let display_icon = choose_display_icon(&clean_exe);
        let est_kb = estimate_dir_kb(&install_dir);

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu
            .create_subkey(UNINSTALL_SUBKEY)
            .context("failed to create HKCU Uninstall registry key")?;
        key.set_value("DisplayName", &WINDOWS_DISPLAY_NAME)?;
        key.set_value("DisplayVersion", &version)?;
        key.set_value("Publisher", &"Phencord")?;
        key.set_value("InstallLocation", &install_dir.display().to_string())?;
        key.set_value("DisplayIcon", &display_icon)?;
        key.set_value("UninstallString", &uninstall_cmd)?;
        key.set_value("QuietUninstallString", &uninstall_cmd)?;
        key.set_value("URLInfoAbout", &"https://github.com/GibsonHF/phesktop")?;
        key.set_value("NoModify", &1u32)?;
        key.set_value("NoRepair", &1u32)?;
        key.set_value("EstimatedSize", &est_kb)?;
        Ok(())
    }

    fn start_menu_shortcut_path() -> Option<PathBuf> {
        let appdata = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
        Some(start_menu_shortcut_path_from(
            Path::new(&appdata),
            WINDOWS_SHORTCUT_FILENAME,
        ))
    }

    fn legacy_start_menu_shortcut_path() -> Option<PathBuf> {
        let appdata = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
        Some(start_menu_shortcut_path_from(
            Path::new(&appdata),
            LEGACY_WINDOWS_SHORTCUT_FILENAME,
        ))
    }

    struct ComGuard(bool);

    impl ComGuard {
        fn init_sta() -> Result<Self> {
            // SAFETY: Initializes COM on the current thread; paired with `CoUninitialize` in `Drop`
            // strictly when `CoInitializeEx` returns `S_OK` or `S_FALSE` (never on `RPC_E_CHANGED_MODE`).
            let hr = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED) };
            let should_uninit = hr == S_OK || hr == S_FALSE;
            if !should_uninit && hr != RPC_E_CHANGED_MODE {
                bail!("CoInitializeEx failed with HRESULT {hr:#x}");
            }
            Ok(Self(should_uninit))
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Matches the successful `CoInitializeEx` call on this thread after all
                // local `ComPtr` values declared after this guard have been released.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

    struct ComPtr(*mut c_void);

    impl Drop for ComPtr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is a valid owned COM interface pointer; vtable slot 2 is `IUnknown::Release`.
                unsafe {
                    let vtbl = *(self.0.cast::<*const *const c_void>());
                    let release = std::mem::transmute::<*const c_void, ReleaseFn>(*vtbl.add(2));
                    release(self.0);
                }
                self.0 = ptr::null_mut();
            }
        }
    }

    fn create_start_menu_shortcut(phoenix_exe: &Path) -> Result<()> {
        let Some(lnk_path) = start_menu_shortcut_path() else {
            return Ok(());
        };
        if let Some(parent) = lnk_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let clean_exe = strip_verbatim_prefix(phoenix_exe);
        let work_dir = clean_exe
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let icon_path = clean_exe
            .parent()
            .map(|d| d.join("app.ico"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| clean_exe.clone());

        // Declared first so `_com` drops (calling `CoUninitialize`) strictly after `shell_link` and `persist`.
        let _com = ComGuard::init_sta()?;

        let mut raw_shell_link: *mut c_void = ptr::null_mut();
        // SAFETY: COM is initialized on this thread; passes valid static CLSID/IID pointers.
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_SHELL_LINK,
                ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_ISHELL_LINK_W,
                &mut raw_shell_link,
            )
        };
        if hr < 0 || raw_shell_link.is_null() {
            bail!("CoCreateInstance(ShellLink) failed with HRESULT {hr:#x}");
        }
        let shell_link = ComPtr(raw_shell_link);

        type QueryInterfaceFn =
            unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32;
        type SetStrFn = unsafe extern "system" fn(*mut c_void, *const u16) -> i32;
        type SetIconFn = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32;
        type SaveFn = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32;

        let exe_w = to_wide(clean_exe.as_os_str());
        let dir_w = to_wide(work_dir.as_os_str());
        let icon_w = to_wide(icon_path.as_os_str());
        let desc_w = to_wide(OsStr::new(WINDOWS_SHORTCUT_DESCRIPTION));
        let lnk_w = to_wide(lnk_path.as_os_str());

        // SAFETY: `shell_link.0` is an `IShellLinkW` COM object (vtable slots 0=QI, 7=SetDescription,
        // 9=SetWorkingDirectory, 17=SetIconLocation, 20=SetPath); all wide strings are NUL-terminated.
        let hr_step = unsafe {
            let vtbl = *(shell_link.0.cast::<*const *const c_void>());
            let qi = std::mem::transmute::<*const c_void, QueryInterfaceFn>(*vtbl.add(0));
            let set_desc = std::mem::transmute::<*const c_void, SetStrFn>(*vtbl.add(7));
            let set_workdir = std::mem::transmute::<*const c_void, SetStrFn>(*vtbl.add(9));
            let set_icon = std::mem::transmute::<*const c_void, SetIconFn>(*vtbl.add(17));
            let set_path = std::mem::transmute::<*const c_void, SetStrFn>(*vtbl.add(20));

            let mut hr_step = set_path(shell_link.0, exe_w.as_ptr());
            if hr_step >= 0 {
                hr_step = set_workdir(shell_link.0, dir_w.as_ptr());
            }
            if hr_step >= 0 {
                hr_step = set_desc(shell_link.0, desc_w.as_ptr());
            }
            if hr_step >= 0 {
                hr_step = set_icon(shell_link.0, icon_w.as_ptr(), 0);
            }

            let mut raw_persist: *mut c_void = ptr::null_mut();
            if hr_step >= 0 {
                hr_step = qi(shell_link.0, &IID_IPERSIST_FILE, &mut raw_persist);
            }
            if hr_step >= 0 {
                if raw_persist.is_null() {
                    bail!("QueryInterface(IPersistFile) returned null");
                }
                let persist = ComPtr(raw_persist);
                let pvtbl = *(persist.0.cast::<*const *const c_void>());
                let save_pf = std::mem::transmute::<*const c_void, SaveFn>(*pvtbl.add(6));
                hr_step = save_pf(persist.0, lnk_w.as_ptr(), 1);
            }
            hr_step
        };

        if hr_step < 0 {
            bail!("IShellLinkW/IPersistFile failed with HRESULT {hr_step:#x}");
        }
        if let Some(legacy) = legacy_start_menu_shortcut_path() {
            if legacy != lnk_path {
                let _ = fs::remove_file(legacy);
            }
        }
        Ok(())
    }

    /// Registers Discord Development in Windows Control Panel ("Programs and Features")
    /// under `HKCU` and creates a Start Menu shortcut.
    pub fn register_windows_installation(
        phoenix_exe: &Path,
        paths: &PhencordPaths,
        version: &str,
        launcher_src: Option<&Path>,
    ) -> Result<()> {
        if let Some(src) = launcher_src {
            let bin_dir = paths.root.join("bin");
            let dest = bin_dir.join("phencord.exe");
            let src_clean = strip_verbatim_prefix(src);
            let dest_clean = strip_verbatim_prefix(&dest);
            if src_clean.is_file() && src_clean != dest_clean {
                let _ = fs::create_dir_all(&bin_dir);
                let _ = fs::copy(&src_clean, &dest_clean);
            }
        }
        write_uninstall_registry(phoenix_exe, paths, version)?;
        if let Err(e) = create_start_menu_shortcut(phoenix_exe) {
            log::warn!("windows_shell: Start Menu shortcut creation skipped: {e}");
        }
        Ok(())
    }

    /// Removes the Windows Control Panel Uninstall registry key and Start Menu shortcut.
    pub fn unregister_windows_installation() {
        let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(UNINSTALL_SUBKEY);
        if let Some(lnk) = start_menu_shortcut_path() {
            let _ = fs::remove_file(lnk);
        }
        if let Some(legacy) = legacy_start_menu_shortcut_path() {
            let _ = fs::remove_file(legacy);
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::{register_windows_installation, unregister_windows_installation};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_verbatim_prefix_normalizes_win32_and_unc_paths() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\aeross\DiscordDevelopment.exe")),
            PathBuf::from(r"C:\Users\aeross\DiscordDevelopment.exe")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\DiscordDevelopment.exe")),
            PathBuf::from(r"\\server\share\DiscordDevelopment.exe")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new("/Applications/Discord Development.app")),
            PathBuf::from("/Applications/Discord Development.app")
        );
    }

    #[test]
    fn uninstall_command_strips_verbatim_prefix_and_quotes_paths() {
        let cmd = format_uninstall_command(
            Path::new(r"\\?\C:\Users\aeross\AppData\Local\Phencord\bin\phencord.exe"),
            Path::new(r"\\?\C:\Users\aeross\AppData\Local\Phencord\phoenix\DiscordDevelopment.exe"),
        );
        assert_eq!(
            cmd,
            r#""C:\Users\aeross\AppData\Local\Phencord\bin\phencord.exe" uninstall --app "C:\Users\aeross\AppData\Local\Phencord\phoenix\DiscordDevelopment.exe""#
        );
    }

    #[test]
    fn display_icon_falls_back_to_exe_index_zero() {
        assert_eq!(
            choose_display_icon(Path::new(
                r"\\?\C:\nonexistent\phoenix\DiscordDevelopment.exe"
            )),
            r"C:\nonexistent\phoenix\DiscordDevelopment.exe,0"
        );
    }

    #[test]
    fn windows_shell_names_match_stock_discord_development() {
        assert_eq!(WINDOWS_DISPLAY_NAME, "Discord Development");
        assert_eq!(WINDOWS_SHORTCUT_FILENAME, "Discord Development.lnk");
        assert_eq!(WINDOWS_SHORTCUT_DESCRIPTION, "Discord Development");
        for name in [
            WINDOWS_DISPLAY_NAME,
            WINDOWS_SHORTCUT_FILENAME,
            WINDOWS_SHORTCUT_DESCRIPTION,
        ] {
            let lower = name.to_ascii_lowercase();
            assert!(!lower.contains("phencord"), "unexpected Phencord in {name}");
            assert!(!lower.contains("phoenix"), "unexpected Phoenix in {name}");
        }
        let lnk = start_menu_shortcut_path_from(Path::new("/appdata"), WINDOWS_SHORTCUT_FILENAME);
        assert_eq!(
            lnk,
            PathBuf::from("/appdata/Microsoft/Windows/Start Menu/Programs/Discord Development.lnk")
        );
        assert_eq!(
            LEGACY_WINDOWS_SHORTCUT_FILENAME,
            "Discord Phoenix (Phencord).lnk"
        );
    }
}
