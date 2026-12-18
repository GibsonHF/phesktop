use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, RelativeReloc, Section};

const NAME_VA: u64 = 0x3000;
const GOT_VA: u64 = 0x2000;

fn predicate() -> Vec<u8> {
    let mut code = vec![0x41, 0x56, 0x53, 0x50, 0x48, 0x89, 0xcb, 0x49, 0x89, 0xd6];
    let lea_at = 0x1000 + code.len() as u64;
    code.extend_from_slice(&[0x48, 0x8d, 0x15]);
    code.extend_from_slice(&((NAME_VA as i64 - (lea_at as i64 + 7)) as i32).to_le_bytes());
    code.extend_from_slice(&[0xb9, 0x10, 0x00, 0x00, 0x00, 0xc3]);
    code.resize(0x20, 0xcc);
    code
}

fn caller(after_call: &[u8]) -> Vec<u8> {
    let mut code = vec![0x53, 0x48, 0x89, 0xfb];
    let call_at = 0x1020 + code.len() as u64;
    code.extend_from_slice(&[0xff, 0x15]);
    code.extend_from_slice(&((GOT_VA as i64 - (call_at as i64 + 6)) as i32).to_le_bytes());
    code.extend_from_slice(after_call);
    code
}

const AFTER_CALL: [u8; 16] = [
    0x89, 0xc3, 0x48, 0x8b, 0x74, 0x24, 0x50, 0x48, 0x83, 0xc6, 0x10, 0x40, 0x8a, 0x6c, 0x24, 0x74,
];

fn image<'a>(code: &'a [u8], name: &'a [u8], got: &'a [u8], starts: Vec<u64>) -> BinaryImage<'a> {
    BinaryImage {
        format: BinaryFormat::Elf,
        arch: Arch::X64,
        base_va: 0,
        slide: 0,
        text: Section {
            name: ".text".to_owned(),
            va: 0x1000,
            bytes: code,
            executable: true,
        },
        rodata: vec![Section {
            name: ".rodata".to_owned(),
            va: NAME_VA,
            bytes: name,
            executable: false,
        }],
        data: vec![Section {
            name: ".got".to_owned(),
            va: GOT_VA,
            bytes: got,
            executable: false,
        }],
        function_starts: starts,
        pointer_mode: PointerMode::Direct,
        relocs: vec![RelativeReloc {
            va: GOT_VA,
            target_va: 0x1000,
        }],
    }
}

fn build(after_call: &[u8]) -> Vec<u8> {
    let mut code = predicate();
    code.extend_from_slice(&caller(after_call));
    code
}

#[test]
fn invites_paused_site_is_the_permission_read_after_the_predicate_call() {
    let code = build(&AFTER_CALL);
    let img = image(&code, b"INVITES_DISABLED", &[0u8; 8], vec![0x1000, 0x1020]);
    let call_len = 4 + 6;
    let expected = 0x1020 + call_len as u64 + 11;
    assert_eq!(super::invites_paused::locate_invites_paused(&img), Some(expected));
}

#[test]
fn invites_paused_rejects_callers_without_the_expected_shape() {
    let mut no_move = AFTER_CALL;
    no_move[0] = 0x89;
    no_move[1] = 0xc1;
    let code = build(&no_move);
    let img = image(&code, b"INVITES_DISABLED", &[0u8; 8], vec![0x1000, 0x1020]);
    assert_eq!(super::invites_paused::locate_invites_paused(&img), None);

    let mut no_read = AFTER_CALL;
    no_read[11] = 0x90;
    let code = build(&no_read);
    let img = image(&code, b"INVITES_DISABLED", &[0u8; 8], vec![0x1000, 0x1020]);
    assert_eq!(super::invites_paused::locate_invites_paused(&img), None);
}

#[test]
fn invites_paused_needs_the_feature_name_and_a_small_predicate() {
    let code = build(&AFTER_CALL);
    let img = image(&code, b"INVITES_DISABLEX", &[0u8; 8], vec![0x1000, 0x1020]);
    assert_eq!(super::invites_paused::locate_invites_paused(&img), None);

    let mut padded = code.clone();
    padded.resize(0x200, 0xcc);
    let img = image(&padded, b"INVITES_DISABLED", &[0u8; 8], vec![0x1000]);
    assert_eq!(super::invites_paused::locate_invites_paused(&img), None);
}
