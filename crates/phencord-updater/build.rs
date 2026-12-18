use std::fs;
use std::path::Path;
use std::process::Command;

fn parse_workspace_phoenix_version(raw: &str) -> Option<String> {
    let mut in_section = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed == "[workspace.metadata.phencord]";
            continue;
        }
        if !in_section || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("phoenix_version") {
            let rest = rest.trim_start();
            if let Some(val_part) = rest.strip_prefix('=') {
                let val = val_part
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches('"')
                    .trim();
                if is_valid_phoenix_version(val) {
                    return Some(val.to_owned());
                }
            }
        }
    }
    None
}

fn is_valid_phoenix_version(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() >= 2
        && parts.len() <= 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 10 && p.bytes().all(|b| b.is_ascii_digit()))
}

fn main() {
    println!("cargo:rerun-if-env-changed=PHENCORD_BUILD_CHANNEL");
    println!("cargo:rerun-if-env-changed=PHENCORD_BUILD_COMMIT");
    println!("cargo:rerun-if-env-changed=PHENCORD_PHOENIX_VERSION");
    println!("cargo:rerun-if-changed=../../Cargo.toml");

    let channel = std::env::var("PHENCORD_BUILD_CHANNEL")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "beta" | "nightly"))
        .unwrap_or_else(|| "beta".to_owned());

    let commit = std::env::var("PHENCORD_BUILD_COMMIT")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .or_else(|| {
            let out = Command::new("git")
                .args(["rev-parse", "--short=7", "HEAD"])
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let sha = String::from_utf8(out.stdout).ok()?.trim().to_owned();
            if !sha.is_empty() && sha.len() <= 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                Some(sha)
            } else {
                None
            }
        })
        .unwrap_or_default();

    let phoenix_version = std::env::var("PHENCORD_PHOENIX_VERSION")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| is_valid_phoenix_version(s))
        .or_else(|| {
            let cargo_path = Path::new("../../Cargo.toml");
            let raw = fs::read_to_string(cargo_path).ok()?;
            parse_workspace_phoenix_version(&raw)
        })
        .unwrap_or_default();

    println!("cargo:rustc-env=PHENCORD_BUILD_CHANNEL={channel}");
    println!("cargo:rustc-env=PHENCORD_BUILD_COMMIT={commit}");
    println!("cargo:rustc-env=PHENCORD_PHOENIX_VERSION={phoenix_version}");
}
