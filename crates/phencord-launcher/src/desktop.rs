use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

const ENTRY_FILE: &str = "discord-phoenix-modded.desktop";
const ICON_NAME: &str = "discord-phoenix-modded";
const OPT_DIR_NAME: &str = "phencord";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const PNG_END: &[u8] = b"IEND\xaeB`\x82";
const PACKAGE_ICON_SIDE: u32 = 256;
const PACKAGE_ICON_SHA256: &str =
    "2b4a9c8f3fc1e08227a34e42518a289c6b1229bec46b32bd44e32a1038447d3b";
const MAX_PNG_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug)]
pub struct DesktopDirs {
    pub opt_dir: PathBuf,
    pub applications_dir: PathBuf,
    pub autostart_dir: PathBuf,
    pub icon_dir: PathBuf,
}

impl DesktopDirs {
    pub fn resolve() -> Result<Self> {
        let home = env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .context("HOME environment variable is not set")?;
        let data = xdg_dir("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        let config = xdg_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        Ok(Self {
            opt_dir: home.join(".local/opt").join(OPT_DIR_NAME),
            applications_dir: data.join("applications"),
            autostart_dir: config.join("autostart"),
            icon_dir: data.join("icons/hicolor/256x256/apps"),
        })
    }

    fn entry_path(&self) -> PathBuf {
        self.applications_dir.join(ENTRY_FILE)
    }

    fn autostart_path(&self) -> PathBuf {
        self.autostart_dir.join(ENTRY_FILE)
    }

    fn icon_path(&self) -> PathBuf {
        self.icon_dir.join(format!("{ICON_NAME}.png"))
    }
}

fn xdg_dir(var: &str) -> Option<PathBuf> {
    env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[derive(Clone, Debug)]
pub struct DesktopOptions {
    pub app_dir: PathBuf,
    pub icon: Option<PathBuf>,
    pub autostart: bool,
    pub dry_run: bool,
}

fn quote_exec_arg(arg: &str) -> String {
    let needs_quotes = arg
        .chars()
        .any(|c| c.is_whitespace() || "\"'\\><~|&;$*?#()`".contains(c));
    if !needs_quotes {
        return arg.to_owned();
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    for c in arg.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

fn render_entry(launcher: &Path, app_dir: &Path, icon: &str, autostart: bool) -> String {
    let exec = format!(
        "{} run --app {}",
        quote_exec_arg(&launcher.to_string_lossy()),
        quote_exec_arg(&app_dir.to_string_lossy())
    );
    let mut entry = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Discord Phoenix (modded)\n\
         GenericName=Internet Messenger\n\
         Comment=Official Discord Phoenix client launched with Phencord native plugins\n\
         Exec={exec}\n\
         Icon={icon}\n\
         Terminal=false\n\
         Categories=Network;InstantMessaging;Chat;\n\
         Keywords=discord;phoenix;phencord;chat;\n\
         StartupWMClass=discord-phoenix\n"
    );
    if autostart {
        entry.push_str("X-GNOME-Autostart-enabled=true\n");
    }
    entry
}

fn png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    let width = u32::from_be_bytes(png.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(png.get(20..24)?.try_into().ok()?);
    Some((width, height))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn find_embedded_png(binary: &[u8], expected_sha256: &str) -> Option<Vec<u8>> {
    memchr::memmem::find_iter(binary, PNG_SIGNATURE).find_map(|start| {
        let window_end = binary.len().min(start + MAX_PNG_BYTES);
        let window = &binary[start..window_end];
        if png_dimensions(window)? != (PACKAGE_ICON_SIDE, PACKAGE_ICON_SIDE) {
            return None;
        }
        let end = memchr::memmem::find(window, PNG_END)? + PNG_END.len();
        let png = &window[..end];
        (sha256_hex(png) == expected_sha256).then(|| png.to_vec())
    })
}

fn package_icon(app_dir: &Path) -> Option<Vec<u8>> {
    let exe = phencord_sigscan::patcher::resolve_executable(app_dir).ok()?;
    let binary = fs::read(exe).ok()?;
    find_embedded_png(&binary, PACKAGE_ICON_SHA256)
}

fn write_executable(from: &Path, to: &Path) -> Result<()> {
    if let (Ok(a), Ok(b)) = (fs::canonicalize(from), fs::canonicalize(to)) {
        if a == b {
            return Ok(());
        }
    }
    let tmp = to.with_extension("new");
    fs::copy(from, &tmp)
        .with_context(|| format!("failed to copy {} to {}", from.display(), tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
    }
    fs::rename(&tmp, to).with_context(|| format!("failed to replace {}", to.display()))
}

fn write_text(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content).with_context(|| format!("failed to write {}", path.display()))
}

pub fn install_desktop(
    dirs: &DesktopDirs,
    launcher_exe: &Path,
    loader_lib: &Path,
    options: &DesktopOptions,
) -> Result<()> {
    if !options.app_dir.join("bin").is_dir() && !options.app_dir.is_file() {
        bail!(
            "no Discord Phoenix install at {}; run `phencord install-phoenix` first",
            options.app_dir.display()
        );
    }
    let launcher = dirs.opt_dir.join("phencord");
    let loader = dirs.opt_dir.join(
        loader_lib
            .file_name()
            .context("loader library path has no file name")?,
    );

    let icon_png = match &options.icon {
        Some(path) => Some(
            fs::read(path).with_context(|| format!("failed to read icon {}", path.display()))?,
        ),
        None => package_icon(&options.app_dir),
    };
    let icon_value = match &icon_png {
        Some(_) => dirs.icon_path().to_string_lossy().into_owned(),
        None => ICON_NAME.to_owned(),
    };

    let entry = render_entry(&launcher, &options.app_dir, &icon_value, false);
    let autostart_entry = render_entry(&launcher, &options.app_dir, &icon_value, true);

    println!("Launcher:  {}", launcher.display());
    println!("Loader:    {}", loader.display());
    match &icon_png {
        Some(_) => println!("Icon:      {}", dirs.icon_path().display()),
        None => println!("Icon:      none found in the package, using theme icon name {ICON_NAME}"),
    }
    println!("Entry:     {}", dirs.entry_path().display());
    if options.autostart {
        println!("Autostart: {}", dirs.autostart_path().display());
    }

    if options.dry_run {
        println!("\n{entry}");
        println!("Dry run: nothing was written.");
        return Ok(());
    }

    fs::create_dir_all(&dirs.opt_dir)?;
    write_executable(launcher_exe, &launcher)?;
    write_executable(loader_lib, &loader)?;
    if let Some(png) = &icon_png {
        if let Some(parent) = dirs.icon_path().parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(dirs.icon_path(), png)?;
    }
    write_text(&dirs.entry_path(), &entry)?;
    if options.autostart {
        write_text(&dirs.autostart_path(), &autostart_entry)?;
    }
    println!("Installed. Look for \"Discord Phoenix (modded)\" in the application launcher.");
    Ok(())
}

pub fn uninstall_desktop(dirs: &DesktopDirs) -> Result<()> {
    for file in [dirs.entry_path(), dirs.autostart_path(), dirs.icon_path()] {
        match fs::remove_file(&file) {
            Ok(()) => println!("Removed {}", file.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("failed to remove {}", file.display())),
        }
    }
    if dirs.opt_dir.exists() {
        fs::remove_dir_all(&dirs.opt_dir)
            .with_context(|| format!("failed to remove {}", dirs.opt_dir.display()))?;
        println!("Removed {}", dirs.opt_dir.display());
    }
    Ok(())
}

#[cfg(test)]
#[path = "desktop_tests.rs"]
mod tests;
