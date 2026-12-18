//! Unit tests for dynamic `GifPaste` (`gif_url_off`) and `SuperReactionTweaks`
//! (`picker_off`, `intention_off`, `burst_off`, `toggle_burst_takes_picker`) decoders.

use super::{decode_gif_url_off, resolve_toggle_burst};
use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};

const TEXT_VA: u64 = 0x10_0000;
const RODATA_VA: u64 = 0x20_0000;

fn archs() -> Vec<Arch> {
    if cfg!(any(target_arch = "x86_64", feature = "all-targets")) {
        vec![Arch::Arm64, Arch::X64]
    } else {
        vec![Arch::Arm64]
    }
}

fn words(ws: &[u32]) -> Vec<u8> {
    ws.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn arm64_adrp_add(pc: u64, target: u64, rd: u32) -> [u32; 2] {
    let pages = ((target >> 12) as i64 - (pc >> 12) as i64) as u32;
    [
        0x9000_0000 | ((pages & 3) << 29) | (((pages >> 2) & 0x7_ffff) << 5) | rd,
        0x9100_0000 | (((target & 0xfff) as u32) << 10) | (rd << 5) | rd,
    ]
}

fn arm64_bl(pc: u64, target: u64) -> u32 {
    0x9400_0000 | (((target as i64 - pc as i64) >> 2) as u32 & 0x03ff_ffff)
}

fn x64_lea_rip(pc: u64, target: u64, modrm_reg: u8) -> Vec<u8> {
    let disp = (target as i64 - (pc + 7) as i64) as i32;
    let mut out = vec![0x48, 0x8d, 0x05 | (modrm_reg << 3)];
    out.extend_from_slice(&disp.to_le_bytes());
    out
}

fn x64_call(pc: u64, target: u64) -> Vec<u8> {
    let disp = (target as i64 - (pc + 5) as i64) as i32;
    let mut out = vec![0xe8];
    out.extend_from_slice(&disp.to_le_bytes());
    out
}

fn make_img<'a>(
    arch: Arch,
    text: &'a [u8],
    rodata: &'a [u8],
    starts: Vec<u64>,
) -> BinaryImage<'a> {
    let format = match arch {
        Arch::Arm64 => BinaryFormat::MachO,
        Arch::X64 => BinaryFormat::Pe,
    };
    let sec = |name: &str, va: u64, bytes: &'a [u8], executable| Section {
        name: name.to_owned(),
        va,
        bytes,
        executable,
    };
    BinaryImage {
        format,
        arch,
        base_va: 0,
        slide: 0,
        text: sec("text", TEXT_VA, text, true),
        rodata: vec![sec("rodata", RODATA_VA, rodata, false)],
        data: Vec::new(),
        function_starts: starts,
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    }
}

#[test]
fn decodes_gif_url_off_for_101081_and_101686_on_arm64_and_x64() {
    let rodata = b"chat_input\0";
    for arch in archs() {
        for (next_off, ptr_off, want_url_off) in [(0x68u32, 0x40u32, 0x38usize), (0x70, 0x48, 0x40)]
        {
            let mut text = Vec::new();
            match arch {
                Arch::Arm64 => {
                    // mov x19, x0
                    text.extend(words(&[0xaa00_03f3]));
                    let pc = TEXT_VA + text.len() as u64;
                    text.extend(words(&arm64_adrp_add(pc, RODATA_VA, 9)));
                    // add x8, x19, #next_off; ldr x9, [x19, #next_off+8]; ldp x10, x11, [x19, #ptr_off]; ret
                    let imm7 = (ptr_off / 8) & 0x7f;
                    text.extend(words(&[
                        0x9100_0268 | (next_off << 10),
                        0xf940_0269 | (((next_off + 8) / 8) << 10),
                        0xa940_2e6a | (imm7 << 15),
                        0xd65f_03c0,
                    ]));
                }
                Arch::X64 => {
                    // mov rsi, rdx (rdx = arg1 = fut on Win64 sret)
                    text.extend_from_slice(&[0x48, 0x89, 0xd6]);
                    let pc = TEXT_VA + text.len() as u64;
                    text.extend(x64_lea_rip(pc, RODATA_VA, 1));
                    // lea r14, [rsi + next_off]; mov r12, [rsi + ptr_off]; mov r13, [rsi + ptr_off + 8]; ret
                    text.extend_from_slice(&[0x4c, 0x8d, 0x76, next_off as u8]);
                    text.extend_from_slice(&[0x4c, 0x8b, 0x66, ptr_off as u8]);
                    text.extend_from_slice(&[0x4c, 0x8b, 0x6e, (ptr_off + 8) as u8]);
                    text.push(0xc3);
                }
            }
            let img = make_img(arch, &text, rodata, vec![TEXT_VA]);
            assert_eq!(
                decode_gif_url_off(&img, TEXT_VA),
                Some(want_url_off),
                "{arch:?} next={next_off:#x}"
            );
        }
    }
}

#[test]
fn resolves_toggle_burst_101081_and_101686_layouts_and_rejects_mismatch() {
    for arch in archs() {
        // 1. 2.0.101081 standalone `toggle_burst(pane, window, cx)`: picker=0x878, burst=0xe40.
        let mut text = Vec::new();
        let inner_va = TEXT_VA;
        match arch {
            Arch::Arm64 => text.extend(words(&[0xd65f_03c0])),
            Arch::X64 => text.push(0xc3),
        }
        let fn_va = TEXT_VA + text.len() as u64;
        match arch {
            Arch::Arm64 => {
                // mov x19, x0; add x0, x0, #0x878; bl inner; ldrb w8, [x0, #0x2a2]; ldrb w8, [x19, #0xe40]; ret
                text.extend(words(&[0xaa00_03f3, 0x9121_e000]));
                let bl_pc = TEXT_VA + text.len() as u64;
                text.extend(words(&[
                    arm64_bl(bl_pc, inner_va),
                    0x394a_8808,
                    0x3979_0268,
                    0xd65f_03c0,
                ]));
            }
            Arch::X64 => {
                // mov rsi, rcx; lea rdi, [rcx + 0x878]; mov rcx, rdi; call inner; cmp byte ptr [rax+0x2a2], 0;
                // cmp byte ptr [rsi+0xe40], 0; ret
                text.extend_from_slice(&[0x48, 0x89, 0xce]);
                text.extend_from_slice(&[0x48, 0x8d, 0xb9, 0x78, 0x08, 0x00, 0x00]);
                text.extend_from_slice(&[0x48, 0x89, 0xf9]);
                let call_pc = TEXT_VA + text.len() as u64;
                text.extend(x64_call(call_pc, inner_va));
                text.extend_from_slice(&[0x80, 0xb8, 0xa2, 0x02, 0x00, 0x00, 0x00]);
                text.extend_from_slice(&[0x80, 0xbe, 0x40, 0x0e, 0x00, 0x00, 0x00]);
                text.push(0xc3);
            }
        }
        let fn_end = TEXT_VA + text.len() as u64;
        let img = make_img(arch, &text, b"", vec![inner_va, fn_va]);
        let info = resolve_toggle_burst(&img, vec![(fn_va, fn_end)]);
        assert_eq!(info.toggle_fn, Some((fn_va, fn_end)), "{arch:?}");
        assert_eq!(info.picker_off, Some(0x878), "{arch:?}");
        assert_eq!(info.intention_off, Some(0x8f0), "{arch:?}");
        assert_eq!(info.burst_off, Some(0xe40), "{arch:?}");
        assert!(!info.toggle_burst_takes_picker, "{arch:?}");

        // 2. 2.0.101686 split: 4-arg closure (`0x9c8`, `0x1020`) + 3-arg picker helper (`+0x78`, `+0x658`).
        for (burst_delta, expect_ok) in [(0x658u32, true), (0x660u32, false)] {
            let mut t2 = Vec::new();
            let inner2 = TEXT_VA;
            match arch {
                Arch::Arm64 => t2.extend(words(&[0xd65f_03c0])),
                Arch::X64 => t2.push(0xc3),
            }
            let closure_va = TEXT_VA + t2.len() as u64;
            match arch {
                Arch::Arm64 => {
                    // mov x21, x3 (reads arg3!); mov x20, x1; mov w21, #0x1020; ldrb w8, [x20, x21];
                    // add x0, x20, #0x9c8; bl inner2; ldrb w8, [x0, #0x2fb]; ret
                    t2.extend(words(&[
                        0xaa03_03f5,
                        0xaa01_03f4,
                        0x5282_0415,
                        0x3875_6a88,
                        0x9127_2280,
                    ]));
                    let bl_pc = TEXT_VA + t2.len() as u64;
                    t2.extend(words(&[arm64_bl(bl_pc, inner2), 0x394b_ec08, 0xd65f_03c0]));
                }
                Arch::X64 => {
                    // mov r14, r9 (reads arg3 on Win64!); mov rdi, rdx; lea r14, [rdi+0x9c8];
                    // mov rcx, r14; call inner2; cmp byte ptr [rax+0x2fb], 0; cmp byte ptr [rdi+0x1020], 0; ret
                    t2.extend_from_slice(&[0x4d, 0x89, 0xce, 0x48, 0x89, 0xd7]);
                    t2.extend_from_slice(&[0x4c, 0x8d, 0xb7, 0xc8, 0x09, 0x00, 0x00]);
                    t2.extend_from_slice(&[0x4c, 0x89, 0xf1]);
                    let call_pc = TEXT_VA + t2.len() as u64;
                    t2.extend(x64_call(call_pc, inner2));
                    t2.extend_from_slice(&[0x80, 0xb8, 0xfb, 0x02, 0x00, 0x00, 0x00]);
                    t2.extend_from_slice(&[0x80, 0xbf, 0x20, 0x10, 0x00, 0x00, 0x00]);
                    t2.push(0xc3);
                }
            }
            let closure_end = TEXT_VA + t2.len() as u64;
            let helper_va = closure_end;
            match arch {
                Arch::Arm64 => {
                    // mov x20, x0; ldr x8, [x20, #0x78]; cmp x8, #1; b.eq +8;
                    // ldrb w8, [x20, #burst_delta]; cbz w8, +4; ret
                    t2.extend(words(&[
                        0xaa00_03f4,
                        0xf940_3e88,
                        0xf100_051f,
                        0x5400_0040,
                        0x3940_0288 | (burst_delta << 10),
                        0x3400_0028,
                        0xd65f_03c0,
                    ]));
                }
                Arch::X64 => {
                    // mov rdi, rcx; mov rax, [rdi + 0x78]; cmp rax, 1; je +2;
                    // cmp byte ptr [rdi + burst_delta], 0; je +1; ret
                    t2.extend_from_slice(&[0x48, 0x89, 0xcf]);
                    t2.extend_from_slice(&[0x48, 0x8b, 0x47, 0x78]);
                    t2.extend_from_slice(&[0x48, 0x83, 0xf8, 0x01, 0x74, 0x02]);
                    t2.extend_from_slice(&[0x80, 0xbf]);
                    t2.extend_from_slice(&burst_delta.to_le_bytes());
                    t2.extend_from_slice(&[0x00, 0x74, 0x01, 0xc3]);
                }
            }
            let helper_end = TEXT_VA + t2.len() as u64;
            let img2 = make_img(arch, &t2, b"", vec![inner2, closure_va, helper_va]);
            let info2 =
                resolve_toggle_burst(&img2, vec![(closure_va, closure_end), (helper_va, helper_end)]);
            assert_eq!(info2.toggle_fn, Some((helper_va, helper_end)), "{arch:?}");
            assert!(info2.toggle_burst_takes_picker, "{arch:?}");
            if expect_ok {
                assert_eq!(info2.picker_off, Some(0x9c8), "{arch:?}");
                assert_eq!(info2.intention_off, Some(0xa40), "{arch:?}");
                assert_eq!(info2.burst_off, Some(0x1020), "{arch:?}");
            } else {
                assert_eq!(info2.picker_off, None, "{arch:?}");
                assert_eq!(info2.intention_off, None, "{arch:?}");
                assert_eq!(info2.burst_off, None, "{arch:?}");
            }
        }
    }
}
