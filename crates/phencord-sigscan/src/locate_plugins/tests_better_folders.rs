use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};

const BASE_VA: u64 = 0x1000;
const ID_VA: u64 = 0x8000;
const VECTOR_VA: u64 = 0x8010;
const CHECK_SLOT_VA: u64 = 0x8020;
const FUNCTION_SIZE: usize = 0x80;

const TOGGLE: [u8; 19] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x53, 0x48, 0x83, 0xec, 0x38, 0x89, 0xd3, 0x49, 0x89,
    0xf7, 0x49, 0x89, 0xfe,
];
const SILENT_SET: [u8; 18] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x53, 0x48, 0x83, 0xec, 0x38, 0x89, 0xd5, 0x49, 0x89, 0xf6,
    0x48, 0x89, 0xfb,
];
const COLLAPSE_ALL: [u8; 35] = [
    0x53, 0x48, 0x83, 0xec, 0x40, 0x48, 0x89, 0xfb, 0x48, 0xc7, 0x44, 0x24, 0x08, 0x00, 0x00,
    0x00, 0x00, 0x48, 0xc7, 0x44, 0x24, 0x10, 0x08, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x44, 0x24,
    0x18, 0x00, 0x00, 0x00, 0x00,
];

fn disp(at: u64, code: &[u8], target: u64) -> [u8; 4] {
    let next = BASE_VA + at + code.len() as u64 + 4;
    ((target as i64 - next as i64) as i32).to_le_bytes()
}

fn function(at: u64, prologue: &[u8], id_va: u64, checks_key: bool) -> Vec<u8> {
    let mut code = prologue.to_vec();
    code.extend_from_slice(&[0x48, 0x8b, 0x05]);
    code.extend_from_slice(&disp(at, &code, id_va));
    code.extend_from_slice(&[0x48, 0x89, 0x44, 0x24, 0x30, 0x0f, 0x10, 0x05]);
    code.extend_from_slice(&disp(at, &code, VECTOR_VA));
    code.extend_from_slice(&[0x0f, 0x29, 0x44, 0x24, 0x20, 0x48, 0x8d, 0x7c, 0x24, 0x20]);
    if checks_key {
        code.extend_from_slice(&[0x4c, 0x89, 0xf6, 0xff, 0x15]);
        code.extend_from_slice(&disp(at, &code, CHECK_SLOT_VA));
        code.extend_from_slice(&[0x84, 0xc0]);
    } else {
        code.extend_from_slice(&[0x48, 0x8d, 0x54, 0x24, 0x08]);
    }
    code
}

fn image_code(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut code = Vec::new();
    for part in parts {
        let at = code.len();
        let padded = at.next_multiple_of(FUNCTION_SIZE);
        code.resize(padded, 0xcc);
        code.extend_from_slice(part);
    }
    code.resize(code.len().next_multiple_of(FUNCTION_SIZE), 0xcc);
    code
}

fn image(code: &[u8]) -> BinaryImage<'_> {
    BinaryImage {
        format: BinaryFormat::Elf,
        arch: Arch::X64,
        base_va: 0,
        slide: 0,
        text: Section {
            name: ".text".to_owned(),
            va: BASE_VA,
            bytes: code,
            executable: true,
        },
        rodata: Vec::new(),
        data: Vec::new(),
        function_starts: vec![BASE_VA],
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    }
}

fn slot(index: usize) -> u64 {
    (index * FUNCTION_SIZE) as u64
}

fn trio(id_va: u64) -> Vec<Vec<u8>> {
    vec![
        function(slot(0), &TOGGLE, id_va, true),
        function(slot(1), &SILENT_SET, id_va, true),
        function(slot(2), &COLLAPSE_ALL, id_va, false),
    ]
}

fn locate(code: &[u8]) -> Option<super::better_folders::BetterFolderSigs> {
    super::better_folders::locate_better_folders(&image(code))
}

#[test]
fn locates_the_toggle_the_silent_set_and_the_collapse_all() {
    let sigs = locate(&image_code(&trio(ID_VA))).unwrap();
    assert_eq!(sigs.toggle_rva, BASE_VA);
    assert_eq!(sigs.silent_set_rva, BASE_VA + FUNCTION_SIZE as u64);
    assert_eq!(sigs.collapse_all_rva, BASE_VA + 2 * FUNCTION_SIZE as u64);
}

#[test]
fn ignores_a_lookalike_toggle_that_reads_another_key() {
    let mut parts = vec![function(slot(0), &TOGGLE, ID_VA + 0x100, true)];
    parts.extend([
        function(slot(1), &TOGGLE, ID_VA, true),
        function(slot(2), &SILENT_SET, ID_VA, true),
        function(slot(3), &COLLAPSE_ALL, ID_VA, false),
    ]);
    let sigs = locate(&image_code(&parts)).unwrap();
    assert_eq!(sigs.toggle_rva, BASE_VA + FUNCTION_SIZE as u64);
}

#[test]
fn rejects_a_missing_collapse_all() {
    let parts = trio(ID_VA)[..2].to_vec();
    assert_eq!(locate(&image_code(&parts)), None);
}

#[test]
fn rejects_a_silent_set_on_another_key() {
    let mut parts = trio(ID_VA);
    parts[1] = function(slot(1), &SILENT_SET, ID_VA + 0x100, true);
    assert_eq!(locate(&image_code(&parts)), None);
}

#[test]
fn rejects_a_toggle_that_does_not_test_the_key_check() {
    let mut parts = trio(ID_VA);
    let mut broken = function(slot(0), &TOGGLE, ID_VA, true);
    let last = broken.len() - 2;
    broken[last] = 0x85;
    parts[0] = broken;
    assert_eq!(locate(&image_code(&parts)), None);
}

#[test]
fn rejects_an_ambiguous_match() {
    let mut parts = trio(ID_VA);
    parts.push(function(slot(3), &TOGGLE, ID_VA, true));
    assert_eq!(locate(&image_code(&parts)), None);
}

#[test]
fn rejects_non_elf_images() {
    let code = image_code(&trio(ID_VA));
    let mut img = image(&code);
    img.format = BinaryFormat::MachO;
    assert_eq!(super::better_folders::locate_better_folders(&img), None);
}
