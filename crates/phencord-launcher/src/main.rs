#![cfg_attr(not(target_os = "windows"), forbid(unsafe_code))]

mod apply_update;
mod check;
mod check_actions;
mod desktop;
mod phoenix_install;
mod platform;
mod vesktop_import;

use std::env;
use std::fs;
use std::path::PathBuf;

use anyhow::{bail, Result};
use phencord_common::{PhencordConfig, PhencordPaths};
use phencord_sigscan::patcher;
use phencord_updater::{
    check_release, current_discord_arch, current_discord_platform, download_and_extract_phoenix,
    download_and_install_phoenix, fetch_phoenix_manifest, is_update_available, UpdateChannel,
    github_updates_enabled, BUILD_CHANNEL, BUILD_COMMIT, CURRENT_VERSION, LOCAL_BUILD_NOTICE,
};

const SAMPLE_GLASS_THEME: &str = include_str!("../../../themes/phencord-glass.theme.css");

fn print_usage() {
    println!(
        "Phencord v{CURRENT_VERSION} - cross-platform Desktop mod loader for Discord Phoenix\n\
         \n\
         Usage:\n\
           phencord install [--app <path>] [--dylib <path>]\n\
           phencord uninstall [--app <path>]\n\
           phencord run [--app <path>] [--safe] [--dylib <path>]\n\
           phencord safe [--app <path>] [--dylib <path>]\n\
           phencord check [--app <path>] [--json]\n\
           phencord download-phoenix [--out <dir>]\n\
           phencord update [--channel <beta|nightly>]\n\
           phencord install-phoenix [--dir <path>]\n\
           phencord update-phoenix [--dir <path>] [--check] [--yes]\n\
           phencord import-vesktop [--from <vesktop dir>] [--dry-run]\n\
           phencord install-desktop [--app <path>] [--dylib <path>] [--icon <png>] [--autostart] [--dry-run]\n\
           phencord uninstall-desktop\n\
           phencord apply-update --pid <pid> --src <lib> --dst <lib> --relaunch <target>\n\
           phencord init"
    );
}

fn ensure_starter_assets(paths: &PhencordPaths) -> Result<()> {
    paths.ensure_dirs()?;
    if !paths.config_file.exists() {
        PhencordConfig::default().save(&paths.config_file)?;
    }
    let glass_path = paths.themes_dir.join("phencord-glass.theme.css");
    if !glass_path.exists() {
        fs::write(&glass_path, SAMPLE_GLASS_THEME)?;
    }
    Ok(())
}

fn resolve_loader_library(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        if p.exists() {
            return Ok(p);
        }
        bail!("loader library not found at {}", p.display());
    }
    let lib_name = platform::loader_filename();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join(lib_name);
            if beside.exists() {
                return Ok(beside);
            }
            let deps = dir.join("deps").join(lib_name);
            if deps.exists() {
                return Ok(deps);
            }
        }
    }
    bail!("could not locate {lib_name} beside phencord binary; build workspace first or pass --dylib <path>")
}

fn cmd_run(app_arg: Option<PathBuf>, dylib_arg: Option<PathBuf>, safe_mode: bool) -> Result<()> {
    let paths = PhencordPaths::resolve()?;
    ensure_starter_assets(&paths)?;
    let app_path = platform::find_phoenix_app(app_arg)?;
    let loader_lib = resolve_loader_library(dylib_arg)?;

    println!("Phencord home: {}", paths.root.display());
    println!("Phoenix app:   {}", app_path.display());
    println!("Loader lib:    {}", loader_lib.display());
    if safe_mode {
        println!("Mode:          SAFE MODE (access gate only)");
    }

    platform::launch_with_loader(&paths, &app_path, &loader_lib, safe_mode)
}

fn cmd_download_phoenix(out_arg: Option<PathBuf>) -> Result<()> {
    let paths = PhencordPaths::resolve()?;
    ensure_starter_assets(&paths)?;
    let plat = current_discord_platform();
    let arch = current_discord_arch();
    println!("Checking official Discord Phoenix manifest ({plat}/{arch})...");
    let manifest = fetch_phoenix_manifest(plat, arch)?;
    println!(
        "Found Discord Phoenix v{} ({:.1} MiB, sha256={}...)",
        manifest.version,
        manifest.size as f64 / (1024.0 * 1024.0),
        &manifest.sha256[..12]
    );
    let installed = if let Some(dest) = out_arg {
        println!(
            "Downloading, verifying SHA-256, and extracting into {}...",
            dest.display()
        );
        download_and_extract_phoenix(&manifest, &dest)?
    } else {
        let managed = paths.root.join("phoenix");
        println!("Downloading, verifying SHA-256, and installing Discord Phoenix...");
        download_and_install_phoenix(&manifest, &managed)?
    };
    println!(
        "Discord Phoenix v{} ready at {}",
        manifest.version,
        installed.display()
    );
    Ok(())
}

fn cmd_update(channel_override: Option<&str>) -> Result<()> {
    let paths = PhencordPaths::resolve()?;
    let cfg = PhencordConfig::load_or_default(&paths.config_file)?;
    let channel = UpdateChannel::parse(channel_override.unwrap_or(&cfg.updates.channel));
    if !github_updates_enabled(&cfg.updates.github_repo) {
        eprintln!("{LOCAL_BUILD_NOTICE}");
        std::process::exit(1);
    }
    println!(
        "Current Phencord build: v{CURRENT_VERSION} (channel={BUILD_CHANNEL}, commit={})",
        if BUILD_COMMIT.is_empty() {
            "unknown"
        } else {
            BUILD_COMMIT
        }
    );
    println!(
        "Checking GitHub {} releases ({})...",
        channel.label(),
        cfg.updates.github_repo
    );
    match check_release(&cfg.updates.github_repo, channel) {
        Ok(rel) => {
            if is_update_available(
                CURRENT_VERSION,
                BUILD_COMMIT,
                BUILD_CHANNEL,
                channel,
                &rel,
            ) {
                println!("New {} release available: {}", channel.label(), rel.version);
                println!("Release page: {}", rel.html_url);
                if let Some(asset) = rel.archive_asset_url.or(rel.platform_asset_url) {
                    println!("Platform package: {asset}");
                }
            } else {
                println!(
                    "Phencord is up to date (latest {}: {}).",
                    channel.label(),
                    rel.version
                );
            }
        }
        Err(e) => println!("Could not check GitHub releases: {e}"),
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print_usage();
        return Ok(());
    }

    let cmd = args[0].as_str();
    if cmd == "apply-update" {
        let paths = PhencordPaths::resolve()?;
        let cfg = PhencordConfig::load_or_default(&paths.config_file)?;
        if !github_updates_enabled(&cfg.updates.github_repo) {
            eprintln!("{LOCAL_BUILD_NOTICE}");
            std::process::exit(1);
        }
        return apply_update::cmd_apply_update(&args[1..]);
    }

    let mut app_arg: Option<PathBuf> = None;
    let mut dylib_arg: Option<PathBuf> = None;
    let mut out_arg: Option<PathBuf> = None;
    let mut channel_arg: Option<String> = None;
    let mut safe_mode = cmd == "safe";
    let mut json_out = false;
    let mut dir_arg: Option<PathBuf> = None;
    let mut from_arg: Option<PathBuf> = None;
    let mut icon_arg: Option<PathBuf> = None;
    let mut check_only = false;
    let mut assume_yes = false;
    let mut dry_run = false;
    let mut autostart = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--app" if i + 1 < args.len() => {
                app_arg = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--dylib" | "--loader" if i + 1 < args.len() => {
                dylib_arg = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--out" if i + 1 < args.len() => {
                out_arg = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--dir" if i + 1 < args.len() => {
                dir_arg = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--from" if i + 1 < args.len() => {
                from_arg = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--icon" if i + 1 < args.len() => {
                icon_arg = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--check" => {
                check_only = true;
                i += 1;
            }
            "--yes" | "-y" => {
                assume_yes = true;
                i += 1;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            "--autostart" => {
                autostart = true;
                i += 1;
            }
            "--channel" if i + 1 < args.len() => {
                channel_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--safe" => {
                safe_mode = true;
                i += 1;
            }
            "--json" => {
                json_out = true;
                i += 1;
            }
            other => {
                bail!("unknown argument: {other}");
            }
        }
    }

    match cmd {
        "init" => {
            let paths = PhencordPaths::resolve()?;
            ensure_starter_assets(&paths)?;
            println!("Initialized Phencord home at {}", paths.root.display());
            Ok(())
        }
        "check" => check::cmd_check(app_arg, json_out),
        "run" | "safe" => cmd_run(app_arg, dylib_arg, safe_mode),
        "download-phoenix" => cmd_download_phoenix(out_arg),
        "update" => cmd_update(channel_arg.as_deref()),
        "install-phoenix" => phoenix_install::cmd_install_phoenix(dir_arg),
        "update-phoenix" => phoenix_install::cmd_update_phoenix(dir_arg, check_only, assume_yes),
        "import-vesktop" => {
            let paths = PhencordPaths::resolve()?;
            vesktop_import::cmd_import_vesktop(from_arg, &paths, dry_run)
        }
        "install-desktop" => {
            let app_dir = match app_arg {
                Some(dir) => dir,
                None => phoenix_install::default_install_dir()?,
            };
            let loader_lib = resolve_loader_library(dylib_arg)?;
            let launcher_exe = env::current_exe()?;
            desktop::install_desktop(
                &desktop::DesktopDirs::resolve()?,
                &launcher_exe,
                &loader_lib,
                &desktop::DesktopOptions {
                    app_dir,
                    icon: icon_arg,
                    autostart,
                    dry_run,
                },
            )
        }
        "uninstall-desktop" => desktop::uninstall_desktop(&desktop::DesktopDirs::resolve()?),
        "install" | "install-app" => {
            let paths = PhencordPaths::resolve()?;
            ensure_starter_assets(&paths)?;
            let app_path = platform::find_phoenix_app(app_arg)?;
            let loader_lib = resolve_loader_library(dylib_arg)?;
            let msg = patcher::patch_install(&app_path, &loader_lib)?;
            #[cfg(target_os = "windows")]
            if let Ok(exe_path) = platform::resolve_executable(&app_path) {
                let self_exe = env::current_exe().ok();
                if let Err(e) = phencord_common::windows_shell::register_windows_installation(
                    &exe_path,
                    &paths,
                    CURRENT_VERSION,
                    self_exe.as_deref(),
                ) {
                    eprintln!("Warning: Windows Control Panel/Start Menu registration skipped: {e}");
                }
            }
            println!("{msg}");
            Ok(())
        }
        "uninstall" => {
            let paths = PhencordPaths::resolve()?;
            let msg = match platform::find_phoenix_app(app_arg) {
                Ok(app_path) => patcher::unpatch_install(&app_path)?,
                Err(_) => {
                    "Discord Phoenix binary already removed; cleaned up Phencord registration"
                        .to_owned()
                }
            };
            platform::uninstall(&paths)?;
            println!("{msg}");
            Ok(())
        }
        other => {
            bail!("unknown command '{other}'. Run `phencord --help`.");
        }
    }
}
