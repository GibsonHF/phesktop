use super::*;
use crate::arch_x64::find_references;
use crate::image::{PointerMode, Section};

const TEXT: u64 = 0x1_4000_1000;
const RODATA: u64 = 0x1_4010_0000;
const GETTER: usize = 0x00;
const UPDATER: usize = 0x40;
const OVERLAY: usize = 0x80;
const PROGRESS: usize = 0xc0;
const TRAY: usize = 0x100;
const ICON_ARG: usize = OVERLAY + 13;
const UNREAD_FLAG: usize = TRAY + 2;

/// Machine code of the five functions, laid out like Discord's badge code.
struct Code(Vec<u8>);

impl Code {
    fn at(&mut self, off: usize, bytes: &[u8]) -> &mut Self {
        self.0[off..off + bytes.len()].copy_from_slice(bytes);
        self
    }

    fn rel32(&mut self, off: usize, opcode: &[u8], target_va: u64) -> &mut Self {
        let next = TEXT + (off + opcode.len() + 4) as u64;
        let disp = (target_va as i64 - next as i64) as i32;
        let mut insn = opcode.to_vec();
        insn.extend(disp.to_le_bytes());
        self.at(off, &insn)
    }
}

fn badge_code(overlay_slot: u8, flag_load: &[u8]) -> Vec<u8> {
    let mut c = Code(vec![0xcc; 0x140]);
    // `lea rcx, [CLSID_TaskbarList]; ret`
    c.rel32(GETTER, &[0x48, 0x8d, 0x0d], RODATA)
        .at(GETTER + 7, &[0xc3]);
    // `call getter; call progress wrapper; call overlay wrapper; ret`
    c.rel32(UPDATER, &[0xe8], TEXT + GETTER as u64)
        .rel32(UPDATER + 5, &[0xe8], TEXT + PROGRESS as u64)
        .rel32(UPDATER + 10, &[0xe8], TEXT + OVERLAY as u64)
        .at(UPDATER + 15, &[0xc3]);
    for (start, slot) in [(OVERLAY, overlay_slot), (PROGRESS, 0x50)] {
        c.at(start, &[0x48, 0x8b, 0x19]) // mov rbx, [rcx]
            .at(start + 3, &[0x48, 0x8b, 0x03]) // mov rax, [rbx]
            .at(start + 6, &[0x4c, 0x8b, 0xb0, slot, 0, 0, 0]) // mov r14, [rax + slot]
            .at(start + 13, &[0x4c, 0x8b, 0xc6]) // mov r8, rsi
            .at(start + 16, &[0x49, 0x8b, 0xc6]) // mov rax, r14
            .at(start + 19, &[0xff, 0x15, 0, 0, 0, 0, 0xc3]); // call [guard dispatch]; ret
    }
    // `test bl, bl; <flag load>; lea rcx, [tray names]; ret`
    c.at(TRAY, &[0x84, 0xdb]).at(UNREAD_FLAG, flag_load);
    let lea = UNREAD_FLAG + flag_load.len();
    c.rel32(lea, &[0x48, 0x8d, 0x0d], RODATA + 0x40)
        .at(lea + 7, &[0xc3]);
    c.0
}

fn rodata(clsid_copies: usize) -> Vec<u8> {
    let mut data = vec![0u8; 0x80];
    let names = b"tray.pngtray-unread.pngtray-connected.png";
    data[0x40..0x40 + names.len()].copy_from_slice(names);
    for i in 0..clsid_copies {
        data[i * 0x10..i * 0x10 + 16].copy_from_slice(&CLSID_TASKBAR_LIST);
    }
    data
}

fn image<'a>(format: BinaryFormat, code: &'a [u8], data: &'a [u8]) -> BinaryImage<'a> {
    BinaryImage {
        format,
        arch: Arch::X64,
        base_va: TEXT - 0x1000,
        slide: 0,
        text: Section {
            name: ".text".to_owned(),
            va: TEXT,
            bytes: code,
            executable: true,
        },
        rodata: vec![Section {
            name: ".rdata".to_owned(),
            va: RODATA,
            bytes: data,
            executable: false,
        }],
        data: Vec::new(),
        function_starts: [GETTER, UPDATER, OVERLAY, PROGRESS, TRAY]
            .map(|off| TEXT + off as u64)
            .to_vec(),
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    }
}

fn located(img: &BinaryImage<'_>) -> (Option<CodePatch>, Option<CodePatch>) {
    let refs = find_references(&img.text, &anchor_vas(img));
    (
        locate_taskbar_overlay_patch(img, &refs),
        locate_tray_unread_patch(img, &refs),
    )
}

fn rva(off: usize) -> u64 {
    (TEXT + off as u64) - (TEXT - 0x1000)
}

#[test]
fn overlay_call_gets_no_icon_and_tray_gets_the_plain_icon() {
    let code = badge_code(0x90, &[0x8a, 0x45, 0x52]);
    let data = rodata(1);
    let (overlay, tray) = located(&image(BinaryFormat::Pe, &code, &data));
    assert_eq!(
        overlay,
        Some(CodePatch {
            rva: rva(ICON_ARG),
            orig_bytes: vec![0x4c, 0x8b, 0xc6],
            patch_bytes: vec![0x45, 0x31, 0xc0],
        })
    );
    assert_eq!(
        tray,
        Some(CodePatch {
            rva: rva(UNREAD_FLAG),
            orig_bytes: vec![0x8a, 0x45, 0x52],
            patch_bytes: vec![0x31, 0xc0, 0x90],
        })
    );

    // A frame offset that needs four bytes keeps the length with NOPs.
    let code = badge_code(0x90, &[0x8a, 0x85, 0x52, 0x01, 0, 0]);
    let (_, tray) = located(&image(BinaryFormat::Pe, &code, &data));
    let tray = tray.unwrap();
    assert_eq!(tray.orig_bytes, [0x8a, 0x85, 0x52, 0x01, 0, 0]);
    assert_eq!(tray.patch_bytes, [0x31, 0xc0, 0x90, 0x90, 0x90, 0x90]);
}

#[test]
fn anything_unexpected_yields_no_patch() {
    let good = badge_code(0x90, &[0x8a, 0x45, 0x52]);
    let data = rodata(1);
    assert_eq!(
        located(&image(BinaryFormat::MachO, &good, &data)),
        (None, None)
    );
    assert_eq!(
        located(&image(BinaryFormat::Elf, &good, &data)),
        (None, None)
    );

    // Two copies of the class id: the getter is not known for sure.
    let twice = rodata(2);
    assert_eq!(located(&image(BinaryFormat::Pe, &good, &twice)).0, None);

    // No wrapper reads the `SetOverlayIcon` slot.
    let no_overlay = badge_code(0x58, &[0x8a, 0x45, 0x52]);
    assert_eq!(
        located(&image(BinaryFormat::Pe, &no_overlay, &data)).0,
        None
    );

    // Both wrappers read it: no single patch.
    let both = badge_code(0x90, &[0x8a, 0x45, 0x52]);
    let mut both = Code(both);
    both.at(PROGRESS + 6, &[0x4c, 0x8b, 0xb0, 0x90, 0, 0, 0]);
    assert_eq!(located(&image(BinaryFormat::Pe, &both.0, &data)).0, None);

    // The icon index comes from a constant or from another register.
    let constant = badge_code(0x90, &[0xb0, 0x01]);
    assert_eq!(located(&image(BinaryFormat::Pe, &constant, &data)).1, None);
    let other_reg = badge_code(0x90, &[0x8a, 0x4d, 0x52]);
    assert_eq!(located(&image(BinaryFormat::Pe, &other_reg, &data)).1, None);
}

#[test]
fn tray_stack_table_entry_redirects_unread_entry_to_plain_tray_icon() {
    // 2.0.101321 / 2.0.101686 tray icon name table builder:
    //   lea rax, [rip -> tray.png]; mov [rbp+0x40], rax; mov qword ptr [rbp+0x48], 8
    //   lea rax, [rip -> tray-unread.png]; mov [rbp+0x50], rax; mov qword ptr [rbp+0x58], 15
    //   ret
    let mut c = Code(vec![0xcc; 0x60]);
    c.rel32(0x00, &[0x48, 0x8d, 0x05], RODATA + 0x40)
        .at(0x07, &[0x48, 0x89, 0x45, 0x40])
        .at(0x0b, &[0x48, 0xc7, 0x45, 0x48, 0x08, 0x00, 0x00, 0x00])
        .rel32(0x13, &[0x48, 0x8d, 0x05], RODATA + 0x48)
        .at(0x1a, &[0x48, 0x89, 0x45, 0x50])
        .at(0x1e, &[0x48, 0xc7, 0x45, 0x58, 0x0f, 0x00, 0x00, 0x00])
        .at(0x26, &[0xc3]);

    let data = rodata(1);
    let img = BinaryImage {
        format: BinaryFormat::Pe,
        arch: Arch::X64,
        base_va: TEXT - 0x1000,
        slide: 0,
        text: Section {
            name: ".text".to_owned(),
            va: TEXT,
            bytes: &c.0,
            executable: true,
        },
        rodata: vec![Section {
            name: ".rdata".to_owned(),
            va: RODATA,
            bytes: &data,
            executable: false,
        }],
        data: Vec::new(),
        function_starts: vec![TEXT, TEXT + 0x60],
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    };
    let refs = find_references(&img.text, &anchor_vas(&img));
    let patch = locate_tray_unread_patch(&img, &refs).expect("tray table patch");
    assert_eq!(patch.rva, rva(0x13));
    assert_eq!(patch.orig_bytes, &c.0[0x13..0x26]);

    // Patched `lea` displacement points 8 bytes earlier (`tray.png`), and length becomes `8`.
    let orig_disp = i32::from_le_bytes(patch.orig_bytes[3..7].try_into().unwrap());
    let new_disp = i32::from_le_bytes(patch.patch_bytes[3..7].try_into().unwrap());
    assert_eq!(new_disp, orig_disp - 8);
    assert_eq!(&patch.patch_bytes[7..15], &patch.orig_bytes[7..15]);
    assert_eq!(&patch.patch_bytes[15..19], &8i32.to_le_bytes());

    // Wrong length or mismatched slot offset fails closed.
    let mut bad = Code(c.0);
    bad.at(0x1e, &[0x48, 0xc7, 0x45, 0x58, 0x10, 0x00, 0x00, 0x00]);
    let img_bad = BinaryImage {
        format: BinaryFormat::Pe,
        arch: Arch::X64,
        base_va: TEXT - 0x1000,
        slide: 0,
        text: Section {
            name: ".text".to_owned(),
            va: TEXT,
            bytes: &bad.0,
            executable: true,
        },
        rodata: vec![Section {
            name: ".rdata".to_owned(),
            va: RODATA,
            bytes: &data,
            executable: false,
        }],
        data: Vec::new(),
        function_starts: vec![TEXT, TEXT + 0x60],
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    };
    let refs_bad = find_references(&img_bad.text, &anchor_vas(&img_bad));
    assert_eq!(locate_tray_unread_patch(&img_bad, &refs_bad), None);
}
