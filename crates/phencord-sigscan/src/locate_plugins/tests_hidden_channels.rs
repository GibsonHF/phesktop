use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, RelativeReloc, Section};

const BASE_VA: u64 = 0x1000;
const GATE_OFFSET: usize = 0x40;
const SLOT_OFFSET: u64 = 0x100;
const CAN_VIEW_VA: u64 = 0x9000;

fn entry_gate(ja_target: i32, gate_test: [u8; 2]) -> Vec<u8> {
    let mut code = vec![0x49, 0x89, 0xc5, 0x0f, 0xb7, 0x80, 0xbc, 0x00, 0x00, 0x00];
    code.extend_from_slice(&[0x83, 0xf8, 0x12, 0x0f, 0x87]);
    code.extend_from_slice(&(ja_target - 19).to_le_bytes());
    code.extend_from_slice(&[0xb9, 0x0a, 0x00, 0x04, 0x00, 0x0f, 0xa3, 0xc1, 0x0f, 0x83]);
    code.extend_from_slice(&(GATE_OFFSET as i32 - 33).to_le_bytes());
    code.resize(GATE_OFFSET, 0xcc);
    code.extend_from_slice(&[0x4c, 0x89, 0xe7, 0x4c, 0x89, 0xfe, 0xff, 0x15]);
    code.extend_from_slice(&(SLOT_OFFSET as i32 - GATE_OFFSET as i32 - 12).to_le_bytes());
    code.extend_from_slice(&gate_test);
    code.extend_from_slice(&[0x0f, 0x85, 0x00, 0x00, 0x00, 0x00]);
    code.resize(0x80, 0xcc);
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
        relocs: vec![RelativeReloc {
            va: BASE_VA + SLOT_OFFSET,
            target_va: CAN_VIEW_VA,
        }],
    }
}

fn locate(code: &[u8]) -> Option<super::hidden_channels::HiddenChannelSigs> {
    super::hidden_channels::locate_hidden_channels(&image(code))
}

#[test]
fn locates_the_kind_load_and_the_view_permission_function() {
    let sigs = locate(&entry_gate(GATE_OFFSET as i32, [0x84, 0xc0])).unwrap();
    assert_eq!(sigs.entry_gate_rva, BASE_VA + 3);
    assert_eq!(sigs.can_view_rva, CAN_VIEW_VA);
}

#[test]
fn rejects_a_gate_that_does_not_test_the_result() {
    assert_eq!(locate(&entry_gate(GATE_OFFSET as i32, [0x85, 0xc0])), None);
}

#[test]
fn rejects_branches_that_do_not_meet_at_the_gate() {
    assert_eq!(locate(&entry_gate(GATE_OFFSET as i32 + 2, [0x84, 0xc0])), None);
}

#[test]
fn rejects_an_ambiguous_match() {
    let mut code = entry_gate(GATE_OFFSET as i32, [0x84, 0xc0]);
    let second = code.clone();
    code.extend_from_slice(&second);
    let mut img = image(&code);
    img.relocs.push(RelativeReloc {
        va: BASE_VA + 0x80 + SLOT_OFFSET,
        target_va: CAN_VIEW_VA,
    });
    assert_eq!(super::hidden_channels::locate_hidden_channels(&img), None);
}

#[test]
fn rejects_a_gate_whose_slot_has_no_pointer() {
    let code = entry_gate(GATE_OFFSET as i32, [0x84, 0xc0]);
    let mut img = image(&code);
    img.relocs.clear();
    assert_eq!(super::hidden_channels::locate_hidden_channels(&img), None);
}

#[test]
fn rejects_non_elf_images() {
    let code = entry_gate(GATE_OFFSET as i32, [0x84, 0xc0]);
    let mut img = image(&code);
    img.format = BinaryFormat::MachO;
    assert_eq!(super::hidden_channels::locate_hidden_channels(&img), None);
}
