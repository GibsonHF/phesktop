#[test]
fn arm64_loading_quote_b_hi_to_b_al_preserves_target() {
    // Real instruction from macOS Discord Phoenix `LoadingView::render`: `b.hi +0xeb4`
    let orig: u32 = 0x5400_75a8;
    assert_eq!(orig & 0xff00_001f, 0x5400_0008);
    let patched = (orig & !0xf) | 0xe;
    assert_eq!(patched, 0x5400_75ae); // `b.al +0xeb4`
    // Branch offset imm19 (bits 5..24) must remain unchanged.
    assert_eq!(patched & 0x00ff_ffe0, orig & 0x00ff_ffe0);
}

#[test]
fn x64_loading_quote_ja_to_nop_jmp_preserves_rel32() {
    // Real instruction from Windows Discord Phoenix `LoadingView::render`: `ja +0x1f80`
    let orig = [0x0fu8, 0x87, 0x80, 0x1f, 0x00, 0x00];
    let mut patched = orig;
    patched[0] = 0x90; // `nop`
    patched[1] = 0xe9; // `jmp rel32`
    assert_eq!(patched, [0x90, 0xe9, 0x80, 0x1f, 0x00, 0x00]);
    assert_eq!(&patched[2..6], &orig[2..6]);
}

#[test]
fn typing_dots_call_skip_patches_zero_return_register() {
    // ARM64 `mov w0, #0`
    assert_eq!(0x5280_0000u32.to_le_bytes(), [0x00, 0x00, 0x80, 0x52]);
    // x86_64 `xor eax, eax; nop; nop; nop` (exact 5-byte replacement for `call rel32`)
    let x64_patch = [0x31u8, 0xc0, 0x90, 0x90, 0x90];
    assert_eq!(x64_patch.len(), 5);
}

#[test]
fn find_location_slots_by_suffix_resolves_elf64_rela_relocs() {
    use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, RelativeReloc, Section};

    let base = 0x0u64;
    let path_str = b"crates/voice/src/user_volume.rs";
    let mut rel_ro = [0u8; 24];
    // Raw pointer bytes are zero in offline ELF64 RELA; pointer comes from `relocs`.
    rel_ro[8..16].copy_from_slice(&(path_str.len() as u64).to_le_bytes());
    rel_ro[16..20].copy_from_slice(&42u32.to_le_bytes()); // line
    rel_ro[20..24].copy_from_slice(&7u32.to_le_bytes()); // col

    let img = BinaryImage {
        format: BinaryFormat::Elf,
        arch: Arch::X64,
        base_va: base,
        slide: 0,
        text: Section {
            name: ".text".to_owned(),
            va: 0x1000,
            bytes: &[0xc3],
            executable: true,
        },
        rodata: vec![Section {
            name: ".rodata".to_owned(),
            va: 0x2000,
            bytes: path_str,
            executable: false,
        }],
        data: vec![Section {
            name: ".data.rel.ro".to_owned(),
            va: 0x3000,
            bytes: &rel_ro,
            executable: false,
        }],
        function_starts: vec![0x1000],
        pointer_mode: PointerMode::Direct,
        relocs: vec![RelativeReloc {
            va: 0x3000,
            target_va: 0x2000,
        }],
    };

    let slots = super::find_location_slots_by_suffix(&img, b"user_volume.rs");
    assert!(slots.contains(&0x3000), "expected ELF64 RELA Location slot 0x3000");
    assert!(super::find_location_slots_by_suffix(&img, b"other.rs").is_empty());
}

const GHOST_ALIVE_PROLOGUE: [u8; 14] = [
    0x55, 0x53, 0x48, 0x83, 0xec, 0x18, 0x48, 0x8d, 0x44, 0x24, 0x08, 0x48, 0x89, 0x30,
];

fn ghost_alive_code(prologue: &[u8; 14]) -> (Vec<u8>, Vec<u8>) {
    let mut alive = prologue.to_vec();
    alive.extend_from_slice(&[0xff, 0x15]);
    alive.extend_from_slice(&(0x2000_i32 - (0x1000 + 14 + 6)).to_le_bytes());
    alive.push(0xc3);
    let mut duration = vec![0x81, 0xc7, 0x80, 0xf0, 0xfa, 0x02, 0xb9, 0x80, 0xfe, 0x21, 0x0a, 0xc3];
    duration.resize(0x20, 0xcc);
    (alive, duration)
}

fn ghost_alive_image<'a>(
    code: &'a [u8],
    got: &'a [u8],
    function_starts: Vec<u64>,
    duration_va: u64,
) -> crate::image::BinaryImage<'a> {
    use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, RelativeReloc, Section};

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
        rodata: Vec::new(),
        data: vec![Section {
            name: ".got".to_owned(),
            va: 0x2000,
            bytes: got,
            executable: false,
        }],
        function_starts,
        pointer_mode: PointerMode::Direct,
        relocs: vec![RelativeReloc {
            va: 0x2000,
            target_va: duration_va,
        }],
    }
}

#[test]
fn ghost_alive_is_the_small_caller_of_the_duration_function() {
    let (alive, duration) = ghost_alive_code(&GHOST_ALIVE_PROLOGUE);
    let mut code = alive.clone();
    let duration_va = 0x1000 + code.len().next_multiple_of(0x10) as u64;
    code.resize(code.len().next_multiple_of(0x10), 0xcc);
    code.extend_from_slice(&duration);
    let got = [0u8; 8];
    let img = ghost_alive_image(&code, &got, vec![0x1000, duration_va], duration_va);

    assert_eq!(super::ghost_alive::locate_ghost_alive(&img), Some(0x1000));
}

#[test]
fn ghost_alive_rejects_other_prologues_and_missing_constants() {
    let mut other = GHOST_ALIVE_PROLOGUE;
    other[5] = 0x28;
    let (alive, duration) = ghost_alive_code(&other);
    let mut code = alive;
    let duration_va = 0x1000 + code.len().next_multiple_of(0x10) as u64;
    code.resize(code.len().next_multiple_of(0x10), 0xcc);
    code.extend_from_slice(&duration);
    let got = [0u8; 8];
    let img = ghost_alive_image(&code, &got, vec![0x1000, duration_va], duration_va);
    assert_eq!(super::ghost_alive::locate_ghost_alive(&img), None);

    let (alive, _) = ghost_alive_code(&GHOST_ALIVE_PROLOGUE);
    let mut code = alive;
    let duration_va = 0x1000 + code.len().next_multiple_of(0x10) as u64;
    code.resize(code.len().next_multiple_of(0x10) + 0x20, 0xcc);
    let img = ghost_alive_image(&code, &got, vec![0x1000, duration_va], duration_va);
    assert_eq!(super::ghost_alive::locate_ghost_alive(&img), None);
}

#[test]
fn ghost_animate_gate_is_the_compare_in_the_alive_caller() {
    let gate = [
        0x80, 0xfb, 0x01, 0x4c, 0x89, 0x74, 0x24, 0x50, 0x4c, 0x89, 0xa4, 0x24, 0xd0, 0x00, 0x00,
        0x00, 0x75, 0x11, 0x48, 0x8b, 0x48, 0x60, 0x48, 0xc1, 0xe1, 0x04, 0x4c, 0x8d,
    ];
    let mut code = vec![0xc3; 0x20];
    let gate_at = code.len();
    code.extend_from_slice(&gate);
    let call_at = code.len();
    code.push(0xe8);
    let rel = 0x1000i32 - (0x1000 + call_at as i32 + 5);
    code.extend_from_slice(&rel.to_le_bytes());
    code.push(0xc3);
    let got = [0u8; 8];
    let img = ghost_alive_image(&code, &got, vec![0x1000, 0x1000 + 0x20], 0);

    assert_eq!(
        super::ghost_alive::locate_ghost_animate_gate(&img, 0x1000),
        Some(0x1000 + gate_at as u64)
    );
    assert_eq!(super::ghost_alive::locate_ghost_animate_gate(&img, 0x1010), None);
}

const GUARD_PROLOGUE: [u8; 8] = [0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x53];
const GUARD_KEEPS_ARGS: [u8; 11] = [
    0x48, 0x89, 0xcb, 0x89, 0xd5, 0x49, 0x89, 0xf6, 0x49, 0x89, 0xff,
];
const CALL_NEXT: [u8; 5] = [0xe8, 0, 0, 0, 0];

fn guard_code(keeps_args: bool, calls: usize) -> Vec<u8> {
    let mut code = GUARD_PROLOGUE.to_vec();
    if keeps_args {
        code.extend_from_slice(&GUARD_KEEPS_ARGS);
    } else {
        code.extend_from_slice(&[0x8b, 0x6f, 0x08]);
    }
    code.extend_from_slice(&[0x84, 0xc0, 0x74, 0x00]);
    for _ in 0..calls {
        code.extend_from_slice(&CALL_NEXT);
    }
    code.push(0xc3);
    code
}

#[test]
fn voice_join_guard_keeps_all_four_arguments_and_has_a_few_calls() {
    let guard = |keeps_args, calls| {
        let code = guard_code(keeps_args, calls);
        let img = ghost_alive_image(&code, &[0u8; 8], vec![0x1000], 0);
        super::audio_voice::looks_like_voice_join_guard(&img, 0x1000, 0x1000 + code.len() as u64)
    };
    assert!(guard(true, 3));
    assert!(guard(true, 6));
    assert!(!guard(true, 9));
    assert!(!guard(true, 1));
    assert!(!guard(false, 3));
}

fn ghost_row_id_site(disp: u32) -> Vec<u8> {
    let mut code = vec![0x49, 0x8b, 0x44, 0x1e, 0x10, 0x48, 0x8b, 0x80];
    code.extend_from_slice(&disp.to_le_bytes());
    code.extend_from_slice(&[0xc6, 0x44, 0x24, 0x18, 0x18, 0x48, 0x8d, 0x0d, 0, 0, 0, 0, 0xc3]);
    code
}

#[test]
fn ghost_row_id_offset_is_the_displacement_before_the_message_delete_label() {
    for disp in [0x7f0, 0x808] {
        let code = ghost_row_id_site(disp);
        let img = ghost_alive_image(&code, &[0u8; 8], vec![0x1000], 0);
        assert_eq!(super::ghost_alive::locate_ghost_row_id_off(&img), Some(disp));
    }
}

#[test]
fn ghost_row_id_offset_rejects_missing_duplicate_and_conflicting_sites() {
    let img = ghost_alive_image(&[0x90, 0xc3], &[0u8; 8], vec![0x1000], 0);
    assert_eq!(super::ghost_alive::locate_ghost_row_id_off(&img), None);

    let mut twice = ghost_row_id_site(0x808);
    twice.extend_from_slice(&ghost_row_id_site(0x7f0));
    let img = ghost_alive_image(&twice, &[0u8; 8], vec![0x1000], 0);
    assert_eq!(super::ghost_alive::locate_ghost_row_id_off(&img), None);

    let mut altered = ghost_row_id_site(0x808);
    altered[12] = 0xc7;
    let img = ghost_alive_image(&altered, &[0u8; 8], vec![0x1000], 0);
    assert_eq!(super::ghost_alive::locate_ghost_row_id_off(&img), None);
}

const FRIEND_ROW_FETCH: [u8; 24] = [
    0x48, 0x6b, 0xc3, 0x70, 0x49, 0x03, 0x86, 0x78, 0x03, 0x00, 0x00, 0x31, 0xf6, 0x49, 0x3b,
    0x9e, 0x80, 0x03, 0x00, 0x00, 0x48, 0x0f, 0x42, 0xf0,
];

#[test]
fn friend_rows_site_is_the_single_row_fetch_sequence() {
    let mut code = vec![0x90; 0x10];
    code.extend_from_slice(&FRIEND_ROW_FETCH);
    code.push(0xc3);
    let img = ghost_alive_image(&code, &[0u8; 8], vec![0x1000], 0);
    assert_eq!(
        super::friend_rows::locate_friend_rows_site(&img),
        Some((0x1000 + 0x10, 0x378))
    );

    let mut moved = FRIEND_ROW_FETCH;
    moved[7..9].copy_from_slice(&[0xe8, 0x03]);
    moved[16..18].copy_from_slice(&[0xf0, 0x03]);
    let img = ghost_alive_image(&moved, &[0u8; 8], vec![0x1000], 0);
    assert_eq!(
        super::friend_rows::locate_friend_rows_site(&img),
        Some((0x1000, 0x3e8))
    );
}

#[test]
fn friend_rows_site_rejects_missing_duplicate_and_altered_sequences() {
    let mut code = vec![0x90; 0x10];
    code.push(0xc3);
    let img = ghost_alive_image(&code, &[0u8; 8], vec![0x1000], 0);
    assert_eq!(super::friend_rows::locate_friend_rows_site(&img), None);

    let mut twice = FRIEND_ROW_FETCH.to_vec();
    twice.extend_from_slice(&FRIEND_ROW_FETCH);
    let img = ghost_alive_image(&twice, &[0u8; 8], vec![0x1000], 0);
    assert_eq!(super::friend_rows::locate_friend_rows_site(&img), None);

    let mut altered = FRIEND_ROW_FETCH;
    altered[8] = 0x04;
    let img = ghost_alive_image(&altered, &[0u8; 8], vec![0x1000], 0);
    assert_eq!(super::friend_rows::locate_friend_rows_site(&img), None);

    let mut split_vec = FRIEND_ROW_FETCH;
    split_vec[16] = 0x90;
    let img = ghost_alive_image(&split_vec, &[0u8; 8], vec![0x1000], 0);
    assert_eq!(super::friend_rows::locate_friend_rows_site(&img), None);
}

const PROFILE_WRAPPER_HEAD: [u8; 21] = [
    0x41, 0x56, 0x53, 0x48, 0x81, 0xec, 0x08, 0x01, 0x00, 0x00, 0x48, 0x89, 0xfb, 0x49, 0x89,
    0xe6, 0x4c, 0x89, 0xf7, 0xff, 0x15,
];
const PROFILE_WRAPPER_MIDDLE: [u8; 32] = [
    0x41, 0x83, 0x3e, 0x02, 0x75, 0x12, 0x48, 0x8b, 0x44, 0x24, 0x08, 0x48, 0x89, 0x43, 0x08,
    0x48, 0xc7, 0x03, 0x02, 0x00, 0x00, 0x00, 0xeb, 0x0c, 0x48, 0x89, 0xe6, 0x48, 0x89, 0xdf,
    0xff, 0x15,
];
const PROFILE_WRAPPER_RETURN: [u8; 14] = [
    0x48, 0x89, 0xd8, 0x48, 0x81, 0xc4, 0x08, 0x01, 0x00, 0x00, 0x5b, 0x41, 0x5e, 0xc3,
];

fn profile_wrapper_code(visitor_names_field: bool) -> Vec<u8> {
    let mut code = PROFILE_WRAPPER_HEAD.to_vec();
    code.extend_from_slice(&(0x2000_i32 - (0x1000 + 25)).to_le_bytes());
    code.extend_from_slice(&PROFILE_WRAPPER_MIDDLE);
    code.extend_from_slice(&(0x2008_i32 - (0x1000 + 61)).to_le_bytes());
    code.extend_from_slice(&PROFILE_WRAPPER_RETURN);
    code.resize(0x100, 0xcc);
    if visitor_names_field {
        code.extend_from_slice(&[0x48, 0x8d, 0x3d]);
        code.extend_from_slice(&(0x3000_i32 - (0x1100 + 7)).to_le_bytes());
    }
    code.resize(0x120, 0xcc);
    code
}

fn profile_wrapper_image<'a>(
    code: &'a [u8],
    got: &'a [u8],
    rodata: &'a [u8],
) -> crate::image::BinaryImage<'a> {
    use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, RelativeReloc, Section};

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
            va: 0x3000,
            bytes: rodata,
            executable: false,
        }],
        data: vec![Section {
            name: ".got".to_owned(),
            va: 0x2000,
            bytes: got,
            executable: false,
        }],
        function_starts: vec![0x1000, 0x1100],
        pointer_mode: PointerMode::Direct,
        relocs: vec![RelativeReloc {
            va: 0x2000,
            target_va: 0x1100,
        }],
    }
}

#[test]
fn profile_body_return_is_the_wrapper_tail_over_the_theme_colors_visitor() {
    let code = profile_wrapper_code(true);
    let img = profile_wrapper_image(&code, &[0u8; 16], b"theme_colors");
    assert_eq!(super::profile_body::locate_profile_body_return(&img), Some(0x1000 + 61));
}

#[test]
fn profile_body_return_needs_the_visitor_to_name_theme_colors() {
    let code = profile_wrapper_code(false);
    let img = profile_wrapper_image(&code, &[0u8; 16], b"theme_colors");
    assert_eq!(super::profile_body::locate_profile_body_return(&img), None);

    let code = profile_wrapper_code(true);
    let img = profile_wrapper_image(&code, &[0u8; 16], b"other_fields");
    assert_eq!(super::profile_body::locate_profile_body_return(&img), None);
}

#[test]
fn profile_body_return_rejects_other_stack_sizes() {
    let mut code = profile_wrapper_code(true);
    code[8] = 0x09;
    let img = profile_wrapper_image(&code, &[0u8; 16], b"theme_colors");
    assert_eq!(super::profile_body::locate_profile_body_return(&img), None);
}

#[test]
fn presence_update_must_open_the_fourteen_letter_four_field_struct() {
    let opens = |code: &[u8]| {
        let img = ghost_alive_image(code, &[0u8; 8], vec![0x1000], 0);
        super::presence_update::opens_value_struct(&img, 0x1000, 0x1000 + code.len() as u64)
    };
    let mut good = vec![0x49, 0x89, 0xf6, 0x48, 0x89, 0xfb];
    good.extend_from_slice(&[0xba, 0x0e, 0, 0, 0, 0xb9, 0x04, 0, 0, 0, 0xc3]);
    assert!(opens(&good));
    let mut wrong_name = good.clone();
    wrong_name[7] = 0x06;
    assert!(!opens(&wrong_name));
    let mut wrong_count = good.clone();
    wrong_count[12] = 0x03;
    assert!(!opens(&wrong_count));
    assert!(!opens(&[0x4c, 0x89, 0xf7, 0xc3]));
}
