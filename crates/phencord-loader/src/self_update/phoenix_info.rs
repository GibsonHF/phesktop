//! Cross-platform detection of the running Discord Phoenix version and release channel.
#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use phencord_updater::{parse_phoenix_version, validate_discord_channel};

const MAX_PE_RSRC_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InstalledPhoenixInfo {
    pub(crate) version: Option<String>,
    pub(crate) channel: String,
    pub(crate) sha: Option<String>,
}

fn parse_build_info_json(raw: &str) -> (Option<String>, Option<String>) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return (None, None);
    };
    let version = val
        .get("version")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| parse_phoenix_version(v).is_some())
        .map(str::to_owned);
    let channel = val
        .get("releaseChannel")
        .or_else(|| val.get("channel"))
        .and_then(|v| v.as_str())
        .and_then(|c| validate_discord_channel(c).ok())
        .map(str::to_owned);
    (version, channel)
}

fn parse_packaging_channel(raw: &str) -> Option<String> {
    let val = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let ch = val.get("channel")?.as_str()?;
    validate_discord_channel(ch).ok().map(str::to_owned)
}

fn parse_plist_short_version(raw: &str) -> Option<String> {
    let key = "<key>CFBundleShortVersionString</key>";
    let idx = raw.find(key)?;
    let rest = &raw[idx + key.len()..];
    let s_start = rest.find("<string>")? + "<string>".len();
    let after = &rest[s_start..];
    let s_end = after.find("</string>")?;
    let ver = after[..s_end].trim();
    parse_phoenix_version(ver).map(|_| ver.to_owned())
}

/// Extracts `"FileVersion"` from a PE `.rsrc` byte slice (UTF-16LE `StringFileInfo` block).
pub(super) fn extract_utf16_file_version(rsrc: &[u8]) -> Option<String> {
    const NEEDLE: &[u8] = &[
        b'F', 0, b'i', 0, b'l', 0, b'e', 0, b'V', 0, b'e', 0, b'r', 0, b's', 0, b'i', 0, b'o', 0,
        b'n', 0, 0, 0,
    ];
    let mut start = 0usize;
    while start + NEEDLE.len() < rsrc.len() {
        let rel = rsrc[start..].windows(NEEDLE.len()).position(|w| w == NEEDLE)?;
        let mut pos = start + rel + NEEDLE.len();
        // Skip up to 4 zero padding bytes (DWORD alignment between key and value).
        let mut skipped = 0usize;
        while pos + 1 < rsrc.len() && rsrc[pos] == 0 && rsrc[pos + 1] == 0 && skipped < 4 {
            pos += 2;
            skipped += 2;
        }
        let mut chars = String::new();
        while pos + 1 < rsrc.len() && chars.len() < 32 {
            let cu = u16::from_le_bytes([rsrc[pos], rsrc[pos + 1]]);
            if cu == 0 {
                break;
            }
            if let Some(ch) = char::from_u32(u32::from(cu)) {
                chars.push(ch);
            } else {
                break;
            }
            pos += 2;
        }
        let trimmed = chars.trim();
        if parse_phoenix_version(trimmed).is_some() {
            return Some(trimmed.to_owned());
        }
        start = start + rel + 2;
    }
    None
}

fn read_pe_file_version(exe: &Path) -> Option<String> {
    let mut f = File::open(exe).ok()?;
    let mut hdr = vec![0u8; 4096];
    let n = f.read(&mut hdr).ok()?;
    hdr.truncate(n);
    if hdr.len() < 0x40 || &hdr[0..2] != b"MZ" {
        return None;
    }
    let pe_off = u32::from_le_bytes([hdr[0x3c], hdr[0x3d], hdr[0x3e], hdr[0x3f]]) as usize;
    if pe_off + 24 > hdr.len() || &hdr[pe_off..pe_off + 4] != b"PE\0\0" {
        return None;
    }
    let num_sections = u16::from_le_bytes([hdr[pe_off + 6], hdr[pe_off + 7]]) as usize;
    let opt_size = u16::from_le_bytes([hdr[pe_off + 20], hdr[pe_off + 21]]) as usize;
    let sec_start = pe_off + 24 + opt_size;
    for i in 0..num_sections.min(64) {
        let off = sec_start + i * 40;
        if off + 40 > hdr.len() {
            break;
        }
        if &hdr[off..off + 6] == b".rsrc\0" {
            let raw_size =
                u32::from_le_bytes([hdr[off + 16], hdr[off + 17], hdr[off + 18], hdr[off + 19]])
                    as usize;
            let raw_ptr =
                u32::from_le_bytes([hdr[off + 20], hdr[off + 21], hdr[off + 22], hdr[off + 23]])
                    as u64;
            let to_read = raw_size.min(MAX_PE_RSRC_BYTES);
            if to_read == 0 {
                return None;
            }
            f.seek(SeekFrom::Start(raw_ptr)).ok()?;
            let mut buf = vec![0u8; to_read];
            f.read_exact(&mut buf).ok()?;
            return extract_utf16_file_version(&buf);
        }
    }
    None
}

/// Detects the installed Discord Phoenix version and release channel from bundle metadata or PE `.rsrc`.
pub(crate) fn detect_installed_phoenix(
    exe_path: Option<&Path>,
    sha: Option<String>,
) -> InstalledPhoenixInfo {
    let mut version: Option<String> = None;
    let mut channel: Option<String> = None;

    if let Some(exe) = exe_path {
        let exe_dir = exe.parent();
        let parent_dir = exe_dir.and_then(Path::parent);

        // 1. Check `build_info.json` (macOS `Contents/Resources/build_info.json`, or adjacent).
        let build_info_candidates = [
            parent_dir.map(|p| p.join("Resources").join("build_info.json")),
            exe_dir.map(|d| d.join("build_info.json")),
            parent_dir.map(|p| p.join("resources").join("build_info.json")),
        ];
        for cand in build_info_candidates.into_iter().flatten() {
            if let Ok(raw) = fs::read_to_string(&cand) {
                let (v, c) = parse_build_info_json(&raw);
                if version.is_none() {
                    version = v;
                }
                if channel.is_none() {
                    channel = c;
                }
                if version.is_some() && channel.is_some() {
                    break;
                }
            }
        }

        // 2. Check macOS `Contents/Info.plist` for `CFBundleShortVersionString`.
        if version.is_none() {
            if let Some(plist) = parent_dir.map(|p| p.join("Info.plist")) {
                if let Ok(raw) = fs::read_to_string(plist) {
                    version = parse_plist_short_version(&raw);
                }
            }
        }

        // 3. Check `discord-packaging.json` (Windows/Linux) for channel.
        if channel.is_none() {
            let pkg_candidates = [
                exe_dir.map(|d| d.join("discord-packaging.json")),
                parent_dir.map(|p| p.join("discord-packaging.json")),
            ];
            for cand in pkg_candidates.into_iter().flatten() {
                if let Ok(raw) = fs::read_to_string(&cand) {
                    if let Some(ch) = parse_packaging_channel(&raw) {
                        channel = Some(ch);
                        break;
                    }
                }
            }
        }

        // 4. Windows PE fallback: read UTF-16LE `FileVersion` from `.rsrc`.
        if version.is_none() {
            version = read_pe_file_version(exe);
        }
    }

    InstalledPhoenixInfo {
        version,
        channel: channel.unwrap_or_else(|| "development".to_owned()),
        sha,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_macos_build_info_and_plist() {
        let (v, c) = parse_build_info_json(r#"{"releaseChannel": "development", "version": "2.0.101686"}"#);
        assert_eq!(v.as_deref(), Some("2.0.101686"));
        assert_eq!(c.as_deref(), Some("development"));

        let plist = "<dict><key>CFBundleShortVersionString</key><string>2.0.101686</string></dict>";
        assert_eq!(parse_plist_short_version(plist).as_deref(), Some("2.0.101686"));
    }

    #[test]
    fn parses_utf16_pe_file_version_and_packaging_channel() {
        let mut rsrc = vec![0u8; 16];
        for ch in "FileVersion\0\u{0000}2.0.101686\0".encode_utf16() {
            rsrc.extend_from_slice(&ch.to_le_bytes());
        }
        assert_eq!(
            extract_utf16_file_version(&rsrc).as_deref(),
            Some("2.0.101686")
        );
        assert_eq!(
            parse_packaging_channel(r#"{"channel":"stable","platform":"win"}"#).as_deref(),
            Some("stable")
        );
    }

    #[test]
    fn detects_macos_bundle_layout_from_temp_dir() {
        let root = std::env::temp_dir().join(format!("phencord-phx-info-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let macos = root.join("Contents/MacOS");
        let res = root.join("Contents/Resources");
        fs::create_dir_all(&macos).unwrap();
        fs::create_dir_all(&res).unwrap();
        let exe = macos.join("Discord Development");
        fs::write(&exe, b"stub").unwrap();
        fs::write(
            res.join("build_info.json"),
            r#"{"releaseChannel":"development","version":"2.0.101686"}"#,
        )
        .unwrap();

        let info = detect_installed_phoenix(Some(&exe), Some("abc123".to_owned()));
        assert_eq!(info.version.as_deref(), Some("2.0.101686"));
        assert_eq!(info.channel, "development");
        assert_eq!(info.sha.as_deref(), Some("abc123"));

        let _ = fs::remove_dir_all(&root);
    }
}
