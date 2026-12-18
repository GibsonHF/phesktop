use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(phencord_embedded_payload)");
    println!("cargo:rerun-if-env-changed=PHENCORD_EMBED_LOADER_PATH");
    println!("cargo:rerun-if-env-changed=PHENCORD_EMBED_LAUNCHER_PATH");
    println!("cargo:rerun-if-changed=../../assets/phencord.ico");

    configure_embedded_payload();
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources("Phencord Installer", "PhencordInstaller.exe");
    }
}

fn configure_embedded_payload() {
    let loader = env::var("PHENCORD_EMBED_LOADER_PATH")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let launcher = env::var("PHENCORD_EMBED_LAUNCHER_PATH")
        .ok()
        .filter(|s| !s.trim().is_empty());

    match (loader, launcher) {
        (Some(loader_raw), Some(launcher_raw)) => {
            let loader_abs = fs::canonicalize(&loader_raw).unwrap_or_else(|e| {
                panic!("PHENCORD_EMBED_LOADER_PATH '{loader_raw}' not found: {e}")
            });
            let launcher_abs = fs::canonicalize(&launcher_raw).unwrap_or_else(|e| {
                panic!("PHENCORD_EMBED_LAUNCHER_PATH '{launcher_raw}' not found: {e}")
            });
            println!("cargo:rerun-if-changed={}", loader_abs.display());
            println!("cargo:rerun-if-changed={}", launcher_abs.display());
            println!("cargo:rustc-cfg=phencord_embedded_payload");
            println!(
                "cargo:rustc-env=PHENCORD_EMBED_LOADER_ABS={}",
                loader_abs.display()
            );
            println!(
                "cargo:rustc-env=PHENCORD_EMBED_LAUNCHER_ABS={}",
                launcher_abs.display()
            );
        }
        (None, None) => {}
        _ => panic!(
            "Both PHENCORD_EMBED_LOADER_PATH and PHENCORD_EMBED_LAUNCHER_PATH must be set together"
        ),
    }
}

fn parse_win_version(ver: &str) -> (u16, u16, u16, u16) {
    let core = ver.split(['-', '+']).next().unwrap_or("0.1.0");
    let mut parts = core.split('.').map(|p| p.parse::<u16>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(1),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("RC") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    if Command::new("rc.exe")
        .arg("/?")
        .output()
        .is_ok()
    {
        return Some(PathBuf::from("rc.exe"));
    }
    let arch_dir = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "x64",
    };
    let host_arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let pf86 = env::var_os("ProgramFiles(x86)").unwrap_or_else(|| "C:\\Program Files (x86)".into());
    let kits_bin = Path::new(&pf86).join("Windows Kits").join("10").join("bin");
    let mut versions: Vec<PathBuf> = fs::read_dir(&kits_bin)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    versions.reverse();
    for ver_dir in versions {
        for sub in [host_arch, arch_dir, "x64", "x86"] {
            let cand = ver_dir.join(sub).join("rc.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn find_windres() -> Option<PathBuf> {
    let target = env::var("TARGET").unwrap_or_default();
    let candidates = [
        format!("{target}-windres"),
        "x86_64-w64-mingw32-windres".to_owned(),
        "llvm-windres".to_owned(),
        "windres".to_owned(),
    ];
    for c in candidates {
        if Command::new(&c).arg("--version").output().is_ok() {
            return Some(PathBuf::from(c));
        }
    }
    None
}

fn embed_windows_resources(description: &str, original_filename: &str) {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir.join("../../assets/phencord.ico");
    let Ok(ico_canon) = fs::canonicalize(&ico_path) else {
        println!(
            "cargo:warning=assets/phencord.ico not found at {}; skipping Windows icon",
            ico_path.display()
        );
        return;
    };
    // Strip Windows extended-length prefix \\?\ which rc.exe rejects inside string literals.
    let ico_str = ico_canon
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "\\\\");

    let ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned());
    let (maj, min, pat, bld) = parse_win_version(&ver);
    let rc_content = format!(
        "1 ICON \"{ico_str}\"\n\
         1 VERSIONINFO\n\
         FILEVERSION {maj},{min},{pat},{bld}\n\
         PRODUCTVERSION {maj},{min},{pat},{bld}\n\
         FILEFLAGSMASK 0x3fL\n\
         FILEFLAGS 0x0L\n\
         FILEOS 0x40004L\n\
         FILETYPE 0x1L\n\
         FILESUBTYPE 0x0L\n\
         BEGIN\n\
           BLOCK \"StringFileInfo\"\n\
           BEGIN\n\
             BLOCK \"040904B0\"\n\
             BEGIN\n\
               VALUE \"CompanyName\", \"Phencord\"\n\
               VALUE \"FileDescription\", \"{description}\"\n\
               VALUE \"FileVersion\", \"{ver}\"\n\
               VALUE \"InternalName\", \"{original_filename}\"\n\
               VALUE \"OriginalFilename\", \"{original_filename}\"\n\
               VALUE \"ProductName\", \"Phencord\"\n\
               VALUE \"ProductVersion\", \"{ver}\"\n\
             END\n\
           END\n\
           BLOCK \"VarFileInfo\"\n\
           BEGIN\n\
             VALUE \"Translation\", 0x0409, 1200\n\
           END\n\
         END\n"
    );

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_file = out_dir.join("phencord_app.rc");
    fs::write(&rc_file, rc_content).expect("failed to write Windows .rc file");

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        if let Some(rc_exe) = find_rc_exe() {
            let res_file = out_dir.join("phencord_app.res");
            let status = Command::new(&rc_exe)
                .arg("/nologo")
                .arg("/fo")
                .arg(&res_file)
                .arg(&rc_file)
                .status()
                .expect("failed to execute rc.exe");
            assert!(status.success(), "rc.exe failed with status {status}");
            println!("cargo:rustc-link-arg-bins={}", res_file.display());
            return;
        }
    }

    if let Some(windres) = find_windres() {
        let obj_file = out_dir.join("phencord_app_res.o");
        let status = Command::new(&windres)
            .args(["-O", "coff"])
            .arg("-i")
            .arg(&rc_file)
            .arg("-o")
            .arg(&obj_file)
            .status()
            .expect("failed to execute windres");
        assert!(status.success(), "windres failed with status {status}");
        println!("cargo:rustc-link-arg-bins={}", obj_file.display());
        return;
    }

    println!("cargo:warning=Neither rc.exe nor windres found; Windows icon/version info was not embedded");
}
