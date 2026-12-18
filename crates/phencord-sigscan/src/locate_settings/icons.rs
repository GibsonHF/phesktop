//! Native Mana icon metadata table scanner anchored on `"DoorExit"`.

use std::collections::HashSet;

use crate::image::BinaryImage;

use super::SettingsIcons;

/// Resolves ManaIcon enum indices by locating `"DoorExit"` in the icon metadata table.
pub(super) fn locate_mana_icons(img: &BinaryImage<'_>) -> Option<SettingsIcons> {
    const ANCHOR: &[u8] = b"DoorExit";
    let anchor_vas: HashSet<u64> = img.find_bytes_in_rodata(ANCHOR).into_iter().collect();
    if anchor_vas.is_empty() {
        return None;
    }

    for sec in &img.data {
        let bytes = sec.bytes;
        if bytes.len() < 32 {
            continue;
        }
        let align_pad = ((8 - (sec.va % 8)) % 8) as usize;
        let mut off = align_pad;
        while off + 16 <= bytes.len() {
            let len_val = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap());
            if len_val == ANCHOR.len() as u64 {
                let slot_va = sec.va + off as u64;
                if let Some(ptr) = img.read_ptr(slot_va) {
                    if anchor_vas.contains(&ptr) {
                        if let Some(icons) =
                            scan_icon_table_from(img, sec.va, sec.end_va(), slot_va)
                        {
                            return Some(icons);
                        }
                    }
                }
            }
            off += 8;
        }
    }

    // Fallback for split pointer/length tables (Windows PE).
    for sec in &img.data {
        let bytes = sec.bytes;
        let align_pad = ((8 - (sec.va % 8)) % 8) as usize;
        let mut off = align_pad;
        while off + 8 <= bytes.len() {
            let slot_va = sec.va + off as u64;
            if let Some(ptr) = img.read_ptr(slot_va) {
                if anchor_vas.contains(&ptr) {
                    if let Some(icons) = scan_split_icon_table(img, sec.va, sec.end_va(), slot_va) {
                        return Some(icons);
                    }
                }
            }
            off += 8;
        }
    }

    None
}

fn is_icon_entry(img: &BinaryImage<'_>, va: u64) -> Option<String> {
    let ptr = img.read_ptr(va)?;
    let len = img.read_u64(va + 8)? as usize;
    if !(1..=64).contains(&len) {
        return None;
    }
    let bytes = img.read_va(ptr, len)?;
    if !bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_') {
        return None;
    }
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

fn scan_icon_table_from(
    img: &BinaryImage<'_>,
    sec_start: u64,
    sec_end: u64,
    slot_va: u64,
) -> Option<SettingsIcons> {
    for stride in (16u64..=256).step_by(8) {
        if slot_va + stride + 16 > sec_end || slot_va < sec_start + stride {
            continue;
        }
        if is_icon_entry(img, slot_va - stride).is_none()
            || is_icon_entry(img, slot_va + stride).is_none()
        {
            continue;
        }
        let mut start = slot_va;
        while start >= sec_start + stride && is_icon_entry(img, start - stride).is_some() {
            start -= stride;
        }
        let mut end = slot_va;
        while end + stride + 16 <= sec_end && is_icon_entry(img, end + stride).is_some() {
            end += stride;
        }
        let count = ((end - start) / stride + 1) as usize;
        if count < 200 {
            continue;
        }
        let mut names = Vec::with_capacity(count);
        for i in 0..count {
            let s = is_icon_entry(img, start + (i as u64) * stride).unwrap_or_default();
            names.push(s);
        }
        if let Some(icons) = pick_icons(&names) {
            return Some(icons);
        }
    }
    None
}

fn scan_split_icon_table(
    img: &BinaryImage<'_>,
    sec_start: u64,
    sec_end: u64,
    slot_va: u64,
) -> Option<SettingsIcons> {
    let valid_ptr = |va: u64| img.read_ptr(va).and_then(|p| img.read_va(p, 1)).is_some();
    let mut start = slot_va;
    while start >= sec_start + 8 && valid_ptr(start - 8) {
        start -= 8;
    }
    let mut end = slot_va;
    while end + 16 <= sec_end && valid_ptr(end + 8) {
        end += 8;
    }
    let count = ((end - start) / 8 + 1) as usize;
    if count < 200 {
        return None;
    }
    let lengths = start.checked_sub((count as u64) * 8)?;
    if lengths < sec_start {
        return None;
    }
    let mut names = Vec::with_capacity(count);
    for i in 0..count {
        let ptr = img.read_ptr(start + (i as u64) * 8)?;
        let len = img.read_u64(lengths + (i as u64) * 8)? as usize;
        let bytes = img.read_va(ptr, len)?;
        names.push(std::str::from_utf8(bytes).ok()?.to_owned());
    }
    pick_icons(&names)
}

fn pick_icons(names: &[String]) -> Option<SettingsIcons> {
    let find = |candidates: &[&str]| -> Option<u16> {
        for &c in candidates {
            if let Some(idx) = names.iter().position(|n| n == c) {
                return u16::try_from(idx).ok();
            }
        }
        None
    };
    let settings = find(&["Settings", "Cog"])?;
    Some(SettingsIcons {
        settings,
        plugins: find(&["PuzzlePiece", "Wrench"]).unwrap_or(settings),
        themes: find(&[
            "PencilSparkle",
            "PaintbrushThick",
            "PaintbrushThin",
            "PaintPalette",
        ])
        .unwrap_or(settings),
        updater: find(&["Download", "CloudDownload"]).unwrap_or(settings),
        backup: find(&["Refresh", "Retry", "Rotate", "Save"]).unwrap_or(settings),
        cloud: find(&["Cloud", "CloudUpload"]).unwrap_or(settings),
        info: find(&["CircleInformation", "Info", "Help"]).unwrap_or(settings),
        close: find(&["XSmall", "XLarge", "XSmallBold"]).unwrap_or(settings),
        chevron_down: find(&["ChevronSmallDown", "ChevronLargeDown"]).unwrap_or(settings),
        chevron_up: find(&["ChevronSmallUp", "ChevronLargeUp"]).unwrap_or(settings),
        check: find(&["CheckmarkSmall", "CheckmarkSmallBold", "CheckmarkLarge"])
            .unwrap_or(settings),
        star: find(&["Star", "StarShooting"]).unwrap_or(settings),
        star_outline: find(&["StarOutline", "Star"]).unwrap_or(settings),
        globe: find(&["GlobeEarth", "Browser"]).unwrap_or(settings),
        code: find(&["AngleBrackets", "LinkExternalSmall"]).unwrap_or(settings),
        image: find(&["Image", "ImagePlus"]).unwrap_or(settings),
        trash: find(&["Trash", "XSmall"]).unwrap_or(settings),
        plus: find(&["PlusSmall", "PlusMedium"]).unwrap_or(settings),
        user: find(&["UserCircle", "User"]).unwrap_or(settings),
        folder: find(&["Folder", "FolderPlus"]).unwrap_or(settings),
        retry: find(&["Retry", "Rotate", "Refresh"]).unwrap_or(settings),
        cloud_upload: find(&["CloudUpload", "Upload", "Cloud"]).unwrap_or(settings),
        cloud_download: find(&["CloudDownload", "Download", "Cloud"]).unwrap_or(settings),
        log_doc: find(&["Book", "File", "BookCheck", "CircleInformation"]).unwrap_or(settings),
        pencil_sparkle: find(&["PencilSparkle", "PaintbrushThick", "PaintbrushThin"])
            .unwrap_or(settings),
        chevron_right: find(&["ChevronSmallRight", "ChevronLargeRight"]).unwrap_or(settings),
        close_large: find(&["XLarge", "XLargeBold", "XSmall"]).unwrap_or(settings),
        names: names.to_vec(),
    })
}
