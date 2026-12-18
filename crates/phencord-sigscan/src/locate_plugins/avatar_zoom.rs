use serde::{Deserialize, Serialize};

use crate::image::{Arch, BinaryFormat, BinaryImage};

const MOVSS_XMM0_RIP: [u8; 4] = [0xf3, 0x0f, 0x10, 0x05];
const MOVSS_XMM1_RIP: [u8; 4] = [0xf3, 0x0f, 0x10, 0x0d];
const CALL_THROUGH_SLOT: [u8; 2] = [0xff, 0x15];
const CLAMP_LOWER_TAIL: [u8; 8] = [0xf3, 0x0f, 0x5f, 0xc8, 0xf3, 0x0f, 0x10, 0x25];
const CLAMP_UPPER_TAIL: [u8; 9] = [0xf3, 0x0f, 0x5d, 0xe1, 0xf3, 0x0f, 0x10, 0x57, 0x08];
const MIN_ZOOM: f32 = 1.0;
const DEFAULT_MAX_ZOOM: f32 = 2.0;
const SLIDER_RANGE_IMM: [u8; 8] = [0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x40];
const SLIDER_STEP_STORE: [u8; 4] = [0xcd, 0xcc, 0xcc, 0x3c];
const SLIDER_MAX_IMM_OFFSET: usize = 4;
const SLIDER_STEP_WINDOW: usize = 0x100;
const INSN_LEN: usize = 8;
const DISP_OFFSET: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FloatLoadSite {
    pub disp_rva: u64,
    pub orig_disp: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvatarZoomSigs {
    pub slider_max: FloatLoadSite,
    pub clamp_max: FloatLoadSite,
    #[serde(default)]
    pub slider_max_is_immediate: bool,
}

pub(super) fn locate_avatar_zoom(img: &BinaryImage<'_>) -> Option<AvatarZoomSigs> {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return None;
    }
    let (slider_max, slider_max_is_immediate) = match locate_slider_max(img) {
        Some(site) => (site, false),
        None => (locate_slider_range_immediate(img)?, true),
    };
    Some(AvatarZoomSigs {
        slider_max,
        clamp_max: locate_clamp_max(img)?,
        slider_max_is_immediate,
    })
}

fn locate_slider_range_immediate(img: &BinaryImage<'_>) -> Option<FloatLoadSite> {
    let bytes = img.text.bytes;
    let mut sites = memchr::memmem::find_iter(bytes, &SLIDER_RANGE_IMM).filter_map(|off| {
        let movabs = bytes.get(off.checked_sub(2)?..off)?;
        let rex_w = matches!(movabs[0], 0x48 | 0x49) && (0xb8..=0xbf).contains(&movabs[1]);
        let after = bytes.get(off + SLIDER_RANGE_IMM.len()..)?;
        let window = &after[..after.len().min(SLIDER_STEP_WINDOW)];
        (rex_w && memchr::memmem::find(window, &SLIDER_STEP_STORE).is_some())
            .then_some(off + SLIDER_MAX_IMM_OFFSET)
    });
    let off = sites.next()?;
    if sites.next().is_some() {
        return None;
    }
    let bits = i32::from_le_bytes(bytes.get(off..off + 4)?.try_into().ok()?);
    Some(FloatLoadSite {
        disp_rva: img.va_to_rva(img.text.va + off as u64),
        orig_disp: bits,
    })
}

fn locate_slider_max(img: &BinaryImage<'_>) -> Option<FloatLoadSite> {
    let bytes = img.text.bytes;
    let mut sites = memchr::memmem::find_iter(bytes, &MOVSS_XMM0_RIP)
        .filter_map(|off| slider_site_at(img, off));
    let site = sites.next()?;
    sites.next().is_none().then_some(site)
}

fn slider_site_at(img: &BinaryImage<'_>, off: usize) -> Option<FloatLoadSite> {
    let bytes = img.text.bytes;
    let window = bytes.get(off..off + 2 * INSN_LEN + CALL_THROUGH_SLOT.len())?;
    if window[INSN_LEN..INSN_LEN + 4] != MOVSS_XMM1_RIP
        || window[2 * INSN_LEN..] != CALL_THROUGH_SLOT
    {
        return None;
    }
    float_load(img, off, MIN_ZOOM)?;
    float_load(img, off + INSN_LEN, DEFAULT_MAX_ZOOM)
}

fn locate_clamp_max(img: &BinaryImage<'_>) -> Option<FloatLoadSite> {
    let bytes = img.text.bytes;
    let mut sites = memchr::memmem::find_iter(bytes, &CLAMP_LOWER_TAIL)
        .filter_map(|off| clamp_site_at(img, off));
    let site = sites.next()?;
    sites.next().is_none().then_some(site)
}

fn clamp_site_at(img: &BinaryImage<'_>, tail_off: usize) -> Option<FloatLoadSite> {
    let bytes = img.text.bytes;
    let lower_off = tail_off.checked_sub(INSN_LEN)?;
    if bytes.get(lower_off..lower_off + 4)? != MOVSS_XMM1_RIP {
        return None;
    }
    let upper_off = tail_off + CLAMP_LOWER_TAIL.len() - 4;
    let after = upper_off + INSN_LEN;
    if bytes.get(after..after + CLAMP_UPPER_TAIL.len())? != CLAMP_UPPER_TAIL {
        return None;
    }
    float_load(img, lower_off, MIN_ZOOM)?;
    float_load(img, upper_off, DEFAULT_MAX_ZOOM)
}

fn float_load(img: &BinaryImage<'_>, off: usize, expected: f32) -> Option<FloatLoadSite> {
    let bytes = img.text.bytes;
    let disp_bytes: [u8; 4] = bytes
        .get(off + DISP_OFFSET..off + INSN_LEN)?
        .try_into()
        .ok()?;
    let orig_disp = i32::from_le_bytes(disp_bytes);
    let disp_va = img.text.va + (off + DISP_OFFSET) as u64;
    let target = (disp_va + 4).wrapping_add_signed(i64::from(orig_disp));
    let value = f32::from_le_bytes(img.read_va(target, 4)?.try_into().ok()?);
    (value == expected).then(|| FloatLoadSite {
        disp_rva: img.va_to_rva(disp_va),
        orig_disp,
    })
}
