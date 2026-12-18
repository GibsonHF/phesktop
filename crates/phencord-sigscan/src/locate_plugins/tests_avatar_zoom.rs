use super::avatar_zoom::{locate_avatar_zoom, FloatLoadSite};
use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};

const TEXT_VA: u64 = 0x1000;
const CONST_VA: u64 = 0x3000;
const SLIDER_AT: usize = 0x00;
const CLAMP_AT: usize = 0x40;

fn rip_disp(insn_va: u64, target: u64) -> [u8; 4] {
    ((target as i64 - (insn_va + 8) as i64) as i32).to_le_bytes()
}

fn movss(code: &mut Vec<u8>, at: usize, opcode: [u8; 4], target: u64) {
    let insn_va = TEXT_VA + (at + code.len()) as u64;
    code.extend_from_slice(&opcode);
    code.extend_from_slice(&rip_disp(insn_va, target));
}

fn slider_code(at: usize) -> Vec<u8> {
    let mut code = vec![0xf3, 0x41, 0x0f, 0x10, 0x14, 0x24];
    movss(&mut code, at, [0xf3, 0x0f, 0x10, 0x05], CONST_VA);
    movss(&mut code, at, [0xf3, 0x0f, 0x10, 0x0d], CONST_VA + 4);
    code.extend_from_slice(&[0xff, 0x15, 0x10, 0x00, 0x00, 0x00, 0xc3]);
    code
}

fn clamp_code(at: usize) -> Vec<u8> {
    let mut code = Vec::new();
    movss(&mut code, at, [0xf3, 0x0f, 0x10, 0x0d], CONST_VA);
    code.extend_from_slice(&[0xf3, 0x0f, 0x5f, 0xc8]);
    movss(&mut code, at, [0xf3, 0x0f, 0x10, 0x25], CONST_VA + 4);
    code.extend_from_slice(&[0xf3, 0x0f, 0x5d, 0xe1, 0xf3, 0x0f, 0x10, 0x57, 0x08, 0xc3]);
    code
}

fn text(clamps: &[usize]) -> Vec<u8> {
    let mut text = vec![0xcc; 0x200];
    let slider = slider_code(SLIDER_AT);
    text[SLIDER_AT..SLIDER_AT + slider.len()].copy_from_slice(&slider);
    for &at in clamps {
        let clamp = clamp_code(at);
        text[at..at + clamp.len()].copy_from_slice(&clamp);
    }
    text
}

fn constants(min: f32, max: f32) -> Vec<u8> {
    let mut bytes = min.to_le_bytes().to_vec();
    bytes.extend_from_slice(&max.to_le_bytes());
    bytes
}

fn image<'a>(code: &'a [u8], rodata: &'a [u8]) -> BinaryImage<'a> {
    BinaryImage {
        format: BinaryFormat::Elf,
        arch: Arch::X64,
        base_va: 0,
        slide: 0,
        text: Section {
            name: ".text".to_owned(),
            va: TEXT_VA,
            bytes: code,
            executable: true,
        },
        rodata: vec![Section {
            name: ".rodata".to_owned(),
            va: CONST_VA,
            bytes: rodata,
            executable: false,
        }],
        data: Vec::new(),
        function_starts: vec![TEXT_VA, TEXT_VA + CLAMP_AT as u64],
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    }
}

#[test]
fn avatar_zoom_sites_are_the_range_max_loads() {
    let code = text(&[CLAMP_AT]);
    let rodata = constants(1.0, 2.0);
    let img = image(&code, &rodata);
    let sigs = locate_avatar_zoom(&img).expect("both sites");
    let slider_disp_va = TEXT_VA + 6 + 8 + 4;
    let clamp_disp_va = TEXT_VA + CLAMP_AT as u64 + 12 + 4;
    assert_eq!(
        sigs.slider_max,
        FloatLoadSite {
            disp_rva: slider_disp_va,
            orig_disp: (CONST_VA + 4 - (slider_disp_va + 4)) as i32,
        }
    );
    assert_eq!(
        sigs.clamp_max,
        FloatLoadSite {
            disp_rva: clamp_disp_va,
            orig_disp: (CONST_VA + 4 - (clamp_disp_va + 4)) as i32,
        }
    );
}

#[test]
fn avatar_zoom_rejects_other_range_constants() {
    let code = text(&[CLAMP_AT]);
    let rodata = constants(1.0, 3.0);
    assert_eq!(locate_avatar_zoom(&image(&code, &rodata)), None);
    let rodata = constants(0.5, 2.0);
    assert_eq!(locate_avatar_zoom(&image(&code, &rodata)), None);
}

#[test]
fn avatar_zoom_needs_both_sites() {
    let code = text(&[]);
    let rodata = constants(1.0, 2.0);
    assert_eq!(locate_avatar_zoom(&image(&code, &rodata)), None);

    let mut no_slider = text(&[CLAMP_AT]);
    no_slider[SLIDER_AT..SLIDER_AT + 0x20].fill(0xcc);
    assert_eq!(locate_avatar_zoom(&image(&no_slider, &rodata)), None);
}

#[test]
fn avatar_zoom_rejects_ambiguous_clamps() {
    let code = text(&[CLAMP_AT, 0x80]);
    let rodata = constants(1.0, 2.0);
    assert_eq!(locate_avatar_zoom(&image(&code, &rodata)), None);
}

#[test]
fn avatar_zoom_is_linux_x64_only() {
    let code = text(&[CLAMP_AT]);
    let rodata = constants(1.0, 2.0);
    let mut img = image(&code, &rodata);
    img.arch = Arch::Arm64;
    assert_eq!(locate_avatar_zoom(&img), None);
}
