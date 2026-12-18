//! Native OS file pickers, external path/URL opener, and Discord relaunch helpers.

use std::path::PathBuf;
use std::process::Command;

use super::net_backup::sanitize_dialog_filename;

#[cfg(target_os = "windows")]
mod win_dialogs {
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::ptr;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_EXPLORER: u32 = 0x0008_0000;

    #[repr(C)]
    #[allow(dead_code)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: *mut c_void,
        h_instance: *mut c_void,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *mut u16,
        n_max_cust_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *mut u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        l_cust_data: isize,
        lpfn_hook: *const c_void,
        lp_template_name: *const u16,
        pv_reserved: *mut c_void,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> i32;
        fn GetSaveFileNameW(lpofn: *mut OpenFileNameW) -> i32;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> *mut c_void;
    }

    fn owner_hwnd() -> *mut c_void {
        #[cfg(not(test))]
        {
            let h = crate::native_input::attached_hwnd();
            if !h.is_null() {
                return h;
            }
        }
        // SAFETY: `GetForegroundWindow` has no pointer preconditions.
        unsafe { GetForegroundWindow() }
    }

    fn run_file_dialog(
        save: bool,
        title: &str,
        filter_pairs: &[(&str, &str)],
        default_name: Option<&str>,
        def_ext: Option<&str>,
    ) -> Option<PathBuf> {
        let mut filter_w: Vec<u16> = Vec::new();
        for (label, pattern) in filter_pairs {
            filter_w.extend(label.encode_utf16());
            filter_w.push(0);
            filter_w.extend(pattern.encode_utf16());
            filter_w.push(0);
        }
        filter_w.push(0);

        let title_w: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        let def_ext_w: Option<Vec<u16>> =
            def_ext.map(|ext| ext.encode_utf16().chain(Some(0)).collect());

        let mut file_buf = vec![0u16; 32768];
        if let Some(name) = default_name {
            for (dst, ch) in file_buf.iter_mut().zip(name.encode_utf16()) {
                *dst = ch;
            }
        }

        let flags = if save {
            OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT
        } else {
            OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST
        };

        let mut ofn = OpenFileNameW {
            l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
            hwnd_owner: owner_hwnd(),
            h_instance: ptr::null_mut(),
            lpstr_filter: filter_w.as_ptr(),
            lpstr_custom_filter: ptr::null_mut(),
            n_max_cust_filter: 0,
            n_filter_index: 1,
            lpstr_file: file_buf.as_mut_ptr(),
            n_max_file: file_buf.len() as u32,
            lpstr_file_title: ptr::null_mut(),
            n_max_file_title: 0,
            lpstr_initial_dir: ptr::null(),
            lpstr_title: title_w.as_ptr(),
            flags,
            n_file_offset: 0,
            n_file_extension: 0,
            lpstr_def_ext: def_ext_w.as_ref().map_or(ptr::null(), Vec::as_ptr),
            l_cust_data: 0,
            lpfn_hook: ptr::null(),
            lp_template_name: ptr::null(),
            pv_reserved: ptr::null_mut(),
            dw_reserved: 0,
            flags_ex: 0,
        };

        // SAFETY: Initializes COM STA on this worker thread; balanced with `CoUninitialize` iff `hr >= 0`.
        let hr = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED) };
        // SAFETY: `ofn` matches 64-bit `OPENFILENAMEW` layout and all UTF-16 buffers outlive the dialog call.
        let ok = unsafe {
            if save {
                GetSaveFileNameW(&mut ofn)
            } else {
                GetOpenFileNameW(&mut ofn)
            }
        };
        if hr >= 0 {
            // SAFETY: Balanced with `CoInitializeEx` above (`S_OK` or `S_FALSE`).
            unsafe { CoUninitialize() };
        }
        if ok == 0 {
            return None;
        }
        let end = file_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(file_buf.len());
        if end == 0 {
            return None;
        }
        Some(PathBuf::from(OsString::from_wide(&file_buf[..end])))
    }

    pub(super) fn save_json(default_name: &str) -> Option<PathBuf> {
        run_file_dialog(
            true,
            "Export Phencord Settings",
            &[("JSON Files (*.json)", "*.json"), ("All Files (*.*)", "*.*")],
            Some(default_name),
            Some("json"),
        )
    }

    pub(super) fn open_json() -> Option<PathBuf> {
        run_file_dialog(
            false,
            "Import Phencord Settings",
            &[("JSON Files (*.json)", "*.json"), ("All Files (*.*)", "*.*")],
            None,
            None,
        )
    }

    pub(super) fn open_image() -> Option<PathBuf> {
        run_file_dialog(
            false,
            "Choose Background Wallpaper",
            &[
                (
                    "Images (*.png;*.jpg;*.jpeg;*.webp)",
                    "*.png;*.jpg;*.jpeg;*.webp",
                ),
                ("All Files (*.*)", "*.*"),
            ],
            None,
            None,
        )
    }
}

pub(super) fn native_save_json_dialog(default_name: &str) -> Option<PathBuf> {
    let safe_name = sanitize_dialog_filename(default_name);
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "tell current application to activate\nPOSIX path of (choose file name with prompt \"Export Phencord Settings\" default name \"{safe_name}\")"
        );
        let out = Command::new("osascript")
            .args(["-e", &script])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
    #[cfg(target_os = "windows")]
    {
        win_dialogs::save_json(&safe_name)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let out = Command::new("zenity")
            .args([
                "--file-selection",
                "--save",
                "--confirm-overwrite",
                &format!("--filename={safe_name}"),
            ])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
}

pub(super) fn native_open_json_dialog() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let script = "tell current application to activate\nPOSIX path of (choose file with prompt \"Import Phencord Settings\" of type {\"public.json\"})";
        let out = Command::new("osascript")
            .args(["-e", script])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
    #[cfg(target_os = "windows")]
    {
        win_dialogs::open_json()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let out = Command::new("zenity")
            .args(["--file-selection", "--file-filter=*.json"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
}

pub(super) fn native_open_image_dialog() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let script = "tell current application to activate\nPOSIX path of (choose file with prompt \"Choose Background Wallpaper\" of type {\"public.image\"})";
        let out = Command::new("osascript")
            .args(["-e", script])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
    #[cfg(target_os = "windows")]
    {
        win_dialogs::open_image()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let out = Command::new("zenity")
            .args(["--file-selection", "--file-filter=*.png *.jpg *.jpeg *.webp"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!s.is_empty()).then(|| PathBuf::from(s))
    }
}

pub(super) fn relaunch_discord() {
    #[cfg(target_os = "macos")]
    {
        let app_path = std::env::current_exe()
            .ok()
            .and_then(|p| {
                p.ancestors()
                    .find(|a| a.extension().and_then(|e| e.to_str()) == Some("app"))
                    .map(std::path::Path::to_path_buf)
            })
            .unwrap_or_else(|| PathBuf::from("/Applications/Discord Development.app"));
        let _ = Command::new("/bin/sh")
            .args([
                "-c",
                "sleep 0.7 && open -n \"$1\"",
                "phencord-relaunch",
                &app_path.to_string_lossy(),
            ])
            .spawn();
        std::process::exit(0);
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Ok(exe) = std::env::current_exe() {
            let clean = phencord_common::windows_shell::strip_verbatim_prefix(&exe);
            let _ = Command::new(clean).spawn();
            std::process::exit(0);
        }
    }
}

pub(super) fn open_path_or_url(target: &str) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").args(["--", target]).spawn();
    #[cfg(target_os = "windows")]
    {
        if target.starts_with("https://") || target.starts_with("http://") {
            let _ = Command::new("rundll32.exe")
                .args(["url.dll,FileProtocolHandler", target])
                .spawn();
        } else {
            let clean = phencord_common::windows_shell::strip_verbatim_prefix(
                std::path::Path::new(target),
            );
            let _ = Command::new("explorer.exe").arg(clean).spawn();
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Standard `xdg-utils` `xdg-open` rejects `--` as an option; reject leading `-` instead.
        if target.starts_with('-') {
            return;
        }
        let _ = Command::new("xdg-open").arg(target).spawn();
    }
}
