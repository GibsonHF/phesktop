use super::*;
use crate::image::{BinaryFormat, PointerMode, Section};

fn synthetic_x64_image<'a>(text: &'a [u8], starts: Vec<u64>) -> BinaryImage<'a> {
    BinaryImage {
        format: BinaryFormat::Pe,
        arch: Arch::X64,
        base_va: 0x1_4000_0000,
        slide: 0,
        text: Section {
            name: ".text".to_owned(),
            va: 0x1_4000_1000,
            bytes: text,
            executable: true,
        },
        rodata: Vec::new(),
        data: Vec::new(),
        function_starts: starts,
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    }
}

#[test]
fn x64_can_stream_core_recognizes_movzx_and_test_byte_loads() {
    // Real Win64 `can_stream_core` prologue:
    //   push rsi; push rdi; push rbp; push rbx
    //   movzx ebx, byte ptr [rcx + 0x4f]
    //   test byte ptr [rcx + 0x50], 1
    //   ret
    let code: [u8; 13] = [
        0x56, 0x57, 0x55, 0x53, 0x0f, 0xb6, 0x59, 0x4f, 0xf6, 0x41, 0x50, 0x01, 0xc3,
    ];
    let base = 0x1_4000_1000;
    let img = synthetic_x64_image(&code, vec![base, base + code.len() as u64]);
    assert!(looks_like_can_stream_core(&img, base));
    assert_eq!(detect_stream_t1_off(&img, base), Some(0x4f));

    let code_101686: [u8; 13] = [
        0x56, 0x57, 0x55, 0x53, 0x0f, 0xb6, 0x59, 0x50, 0xf6, 0x41, 0x51, 0x01, 0xc3,
    ];
    let img_101686 = synthetic_x64_image(&code_101686, vec![base, base + code_101686.len() as u64]);
    assert!(looks_like_can_stream_core(&img_101686, base));
    assert_eq!(detect_stream_t1_off(&img_101686, base), Some(0x50));
}

#[test]
fn x64_final_tail_jump_follows_win64_non_tail_forwarding_call() {
    // Wrapper at +0x00 calling helper at +0x30 then forwarding via non-tail `call` to +0x40:
    //   0x00: push rbx (1)
    //   0x01: sub rsp, 0x30 (4) -> 0x05
    //   0x05: call +0x30 (rel32 = 0x26) -> 0x0a
    //   0x0a: call +0x40 (rel32 = 0x31) -> 0x0f
    //   0x0f: nop (1) -> 0x10
    //   0x10: add rsp, 0x30 (4) -> 0x14
    //   0x14: pop rbx (1) -> 0x15
    //   0x15: ret (1) -> 0x16
    let mut code = vec![0x90u8; 0x50];
    let wrapper: [u8; 22] = [
        0x53, 0x48, 0x83, 0xec, 0x30, 0xe8, 0x26, 0x00, 0x00, 0x00, 0xe8, 0x31, 0x00, 0x00, 0x00,
        0x90, 0x48, 0x83, 0xc4, 0x30, 0x5b, 0xc3,
    ];
    code[..wrapper.len()].copy_from_slice(&wrapper);
    code[0x30] = 0xc3;
    code[0x40] = 0xc3;
    let base = 0x1_4000_1000;
    let img = synthetic_x64_image(&code, vec![base, base + 0x30, base + 0x40, base + 0x50]);
    assert_eq!(final_tail_jump(&img, base), Some(base + 0x40));
}

fn synthetic_arm64_image<'a>(text: &'a [u8], starts: Vec<u64>) -> BinaryImage<'a> {
    BinaryImage {
        format: BinaryFormat::MachO,
        arch: Arch::Arm64,
        base_va: 0x1_0000_0000,
        slide: 0,
        text: Section {
            name: "__text".to_owned(),
            va: 0x1_0000_1000,
            bytes: text,
            executable: true,
        },
        rodata: Vec::new(),
        data: Vec::new(),
        function_starts: starts,
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    }
}

/// Win64 sticker check body: the sticker's `type` / `available` bytes and the context's
/// "stickers everywhere" / external-sticker permission bytes, as in Discord Phoenix 2.0.101081.
const X64_STICKER_CHECK: [u8; 27] = [
    0x44, 0x0f, 0xb6, 0x82, 0x19, 0x01, 0x00, 0x00, // movzx r8d, byte ptr [rdx + 0x119]
    0x80, 0xb9, 0x18, 0x01, 0x00, 0x00, 0x01, // cmp byte ptr [rcx + 0x118], 1
    0x0f, 0xb6, 0x48, 0x31, // movzx ecx, byte ptr [rax + 0x31]
    0x0f, 0xb6, 0x40, 0x30, // movzx eax, byte ptr [rax + 0x30]
    0xc3, 0x90, 0x90, 0x90, // ret
];

#[test]
fn x64_sticker_send_reason_needs_all_four_byte_reads() {
    let base = 0x1_4000_1000;
    let img = synthetic_x64_image(&X64_STICKER_CHECK, vec![base, base + 0x1b]);
    assert!(stickers::looks_like_sticker_send_reason(&img, base));

    // Without the `+0x30` read ("stickers everywhere") it is some other sticker helper.
    let mut code = X64_STICKER_CHECK;
    code[22] = 0x2f;
    let img = synthetic_x64_image(&code, vec![base, base + 0x1b]);
    assert!(!stickers::looks_like_sticker_send_reason(&img, base));
}

#[test]
fn arm64_sticker_send_reason_matches_macos_ldrb_reads() {
    let words: [u32; 5] = [
        0x3944_6428, // ldrb w8, [x1, #0x119]
        0x3944_6009, // ldrb w9, [x0, #0x118]
        0x3940_c00a, // ldrb w10, [x0, #0x30]
        0x3940_c40b, // ldrb w11, [x0, #0x31]
        0xd65f_03c0, // ret
    ];
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let base = 0x1_0000_1000;
    let img = synthetic_arm64_image(&code, vec![base, base + code.len() as u64]);
    assert!(stickers::looks_like_sticker_send_reason(&img, base));
}

#[test]
fn x64_sticker_send_reason_is_found_through_the_caps_wrapper_and_fails_closed() {
    // 0x00 wrapper: call caps (+0x40); call check (+0x60); ret
    // 0x40 build_user_caps: ret     0x60 check     0x80 second check (only called in the 2nd image)
    let mut code = vec![0x90u8; 0xa0];
    code[0x00] = 0xe8;
    code[0x01..0x05].copy_from_slice(&(0x40i32 - 0x05).to_le_bytes());
    code[0x05] = 0xe8;
    code[0x06..0x0a].copy_from_slice(&(0x60i32 - 0x0a).to_le_bytes());
    code[0x0a] = 0xc3;
    code[0x40] = 0xc3;
    code[0x60..0x60 + X64_STICKER_CHECK.len()].copy_from_slice(&X64_STICKER_CHECK);
    code[0x80..0x80 + X64_STICKER_CHECK.len()].copy_from_slice(&X64_STICKER_CHECK);
    let base = 0x1_4000_1000;
    let starts = vec![base, base + 0x20, base + 0x40, base + 0x60, base + 0x80, base + 0xa0];
    let caps = base + 0x40;
    let hits = vec![(base, caps)];

    let img = synthetic_x64_image(&code, starts.clone());
    let mut sigs = FakeNitroSigs::default();
    stickers::locate_sticker_send_reason(&img, Some(caps), &hits, &mut sigs);
    assert_eq!(sigs.sticker_send_reason_rva, Some(img.va_to_rva(base + 0x60)));

    // A second wrapper reaching another matching function: ambiguous, so nothing is hooked.
    code[0x20] = 0xe8;
    code[0x21..0x25].copy_from_slice(&(0x40i32 - 0x25).to_le_bytes());
    code[0x25] = 0xe8;
    code[0x26..0x2a].copy_from_slice(&(0x80i32 - 0x2a).to_le_bytes());
    code[0x2a] = 0xc3;
    let img = synthetic_x64_image(&code, starts);
    let mut sigs = FakeNitroSigs::default();
    let hits = vec![(base, caps), (base + 0x20, caps)];
    stickers::locate_sticker_send_reason(&img, Some(caps), &hits, &mut sigs);
    assert_eq!(sigs.sticker_send_reason_rva, None);
}

#[test]
fn x64_sticker_send_reason_is_found_through_split_ctx_builder_wrapper() {
    // 0x00 parent wrapper (<= 0x100): call ctx_builder (+0x20); call check (+0x60); ret
    // 0x20 ctx_builder (<= 0x180):    call caps (+0x40); ret
    // 0x40 build_user_caps: ret       0x60 check
    let mut code = vec![0x90u8; 0xa0];
    code[0x00] = 0xe8;
    code[0x01..0x05].copy_from_slice(&(0x20i32 - 0x05).to_le_bytes());
    code[0x05] = 0xe8;
    code[0x06..0x0a].copy_from_slice(&(0x60i32 - 0x0a).to_le_bytes());
    code[0x0a] = 0xc3;
    code[0x20] = 0xe8;
    code[0x21..0x25].copy_from_slice(&(0x40i32 - 0x25).to_le_bytes());
    code[0x25] = 0xc3;
    code[0x40] = 0xc3;
    code[0x60..0x60 + X64_STICKER_CHECK.len()].copy_from_slice(&X64_STICKER_CHECK);

    let base = 0x1_4000_1000;
    let starts = vec![base, base + 0x20, base + 0x40, base + 0x60, base + 0xa0];
    let caps = base + 0x40;
    let hits = vec![(base + 0x20, caps)];

    let img = synthetic_x64_image(&code, starts);
    let mut sigs = FakeNitroSigs::default();
    stickers::locate_sticker_send_reason(&img, Some(caps), &hits, &mut sigs);
    assert_eq!(sigs.sticker_send_reason_rva, Some(img.va_to_rva(base + 0x60)));
}

#[test]
fn x64_emoji_disabled_reason_skips_guild_lookup_helper_in_wrap() {
    // 0x000 entry (`PREMIUM_LOCKED` ref_va at 0x000): call mid (+0x020); ret
    // 0x020 mid: call wrap (+0x040); ret
    // 0x040 wrap (<= 0x80): call ctx_builder (+0x080); call guild_lookup (+0x0c0); call reason (+0x120); ret
    // 0x080 ctx_builder: mov byte ptr [rcx + 0x18/0x19/0x1a/0x1c], 0; ret
    // 0x0c0 guild_lookup (>= 0x40 bytes, only reads [rcx + 0x10]): mov rax, [rcx + 0x10]; ...; ret
    // 0x120 emoji_disabled_reason (>= 0x40 bytes, reads +0x18/+0x1a/+0x1b/+0x1c and +0x4a): ret
    let mut code = vec![0x90u8; 0x180];
    let put_call = |buf: &mut [u8], at: usize, dst: usize| {
        buf[at] = 0xe8;
        let rel = (dst as i32) - ((at + 5) as i32);
        buf[at + 1..at + 5].copy_from_slice(&rel.to_le_bytes());
    };
    put_call(&mut code, 0x002, 0x020);
    code[0x007] = 0xc3;
    put_call(&mut code, 0x020, 0x040);
    code[0x025] = 0xc3;
    put_call(&mut code, 0x040, 0x080);
    put_call(&mut code, 0x045, 0x0c0);
    put_call(&mut code, 0x04a, 0x120);
    code[0x04f] = 0xc3;

    let ctx_body: [u8; 17] = [
        0xc6, 0x41, 0x18, 0x00, // mov byte ptr [rcx + 0x18], 0
        0xc6, 0x41, 0x19, 0x00, // mov byte ptr [rcx + 0x19], 0
        0xc6, 0x41, 0x1a, 0x00, // mov byte ptr [rcx + 0x1a], 0
        0xc6, 0x41, 0x1c, 0x00, // mov byte ptr [rcx + 0x1c], 0
        0xc3,
    ];
    code[0x080..0x080 + ctx_body.len()].copy_from_slice(&ctx_body);

    let lookup_body: [u8; 5] = [0x48, 0x8b, 0x41, 0x10, 0xc3]; // mov rax, [rcx + 0x10]; ret
    code[0x0c0..0x0c0 + 4].copy_from_slice(&lookup_body[..4]);
    code[0x108] = 0xc3;

    let reason_body: [u8; 17] = [
        0x8a, 0x46, 0x18, // mov al, [rsi + 0x18]
        0x8a, 0x4e, 0x1a, // mov cl, [rsi + 0x1a]
        0x8a, 0x56, 0x1b, // mov dl, [rsi + 0x1b]
        0x8a, 0x5e, 0x1c, // mov bl, [rsi + 0x1c]
        0x80, 0x7b, 0x4a, 0x00, // cmp byte ptr [rbx + 0x4a], 0
        0xc3,
    ];
    code[0x120..0x120 + reason_body.len() - 1].copy_from_slice(&reason_body[..reason_body.len() - 1]);
    code[0x170] = 0xc3;

    let base = 0x1_4000_1000;
    let starts = vec![
        base,
        base + 0x020,
        base + 0x040,
        base + 0x080,
        base + 0x0c0,
        base + 0x120,
        base + 0x180,
    ];
    let img = synthetic_x64_image(&code, starts);
    assert!(looks_like_emoji_ctx_builder(&img, base + 0x080));
    assert!(!looks_like_emoji_disabled_reason(&img, base + 0x0c0));
    assert!(looks_like_emoji_disabled_reason(&img, base + 0x120));

    let mut sigs = FakeNitroSigs::default();
    let (ctx_va, reason_va) =
        premium::locate_emoji_and_premium_feature(&img, None, &[(base, base)], &mut sigs);
    assert_eq!(ctx_va, Some(base + 0x080));
    assert_eq!(reason_va, Some(base + 0x120));
    assert_eq!(sigs.emoji_disabled_reason_rva, Some(img.va_to_rva(base + 0x120)));
}

#[test]
fn arm64_emoji_disabled_reason_matches_ldrb_and_rejects_guild_lookup() {
    let nop = 0xd503_201fu32;
    let ret = 0xd65f_03c0u32;
    let mut words = [nop; 0x30];
    // 0x00: guild lookup helper (reads ldr x8, [x0, #0x10])
    words[0] = 0xf940_0808; // ldr x8, [x0, #0x10]
    words[1] = ret;
    // 0x40 (word index 0x10): real emoji_disabled_reason reading +0x18, +0x1a, +0x1b, +0x1c, +0x4a
    words[0x10] = 0x3940_626c; // ldrb w12, [x19, #0x18]
    words[0x11] = 0x3940_6a6a; // ldrb w10, [x19, #0x1a]
    words[0x12] = 0x3940_6e68; // ldrb w8, [x19, #0x1b]
    words[0x13] = 0x3940_7269; // ldrb w9, [x19, #0x1c]
    words[0x14] = 0x3941_2afb; // ldrb w27, [x23, #0x4a]
    words[0x15] = ret;
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let base = 0x1_0000_1000;
    let img = synthetic_arm64_image(&code, vec![base, base + 0x40, base + code.len() as u64]);
    assert!(!looks_like_emoji_disabled_reason(&img, base));
    assert!(looks_like_emoji_disabled_reason(&img, base + 0x40));
}
