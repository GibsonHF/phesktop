use super::*;
use crate::patcher::{
    macho::{LC_SEGMENT_64, MH_MAGIC_64},
    rd_u32, wr_u32, wr_u64,
};

fn synthetic_arm64_media_core(include_host_check: bool) -> Vec<u8> {
    let mut buf = vec![0u8; 0x3000];
    wr_u32(&mut buf, 0, MH_MAGIC_64);
    wr_u32(&mut buf, 4, 0x0100_000c); // CPU_TYPE_ARM64
    wr_u32(&mut buf, 12, 6); // MH_DYLIB
    wr_u32(&mut buf, 16, 1); // ncmds = 1
    wr_u32(&mut buf, 20, 72 + 2 * 80); // sizeofcmds = 232

    let seg = 32usize;
    wr_u32(&mut buf, seg, LC_SEGMENT_64);
    wr_u32(&mut buf, seg + 4, 72 + 2 * 80);
    buf[seg + 8..seg + 14].copy_from_slice(b"__TEXT");
    wr_u64(&mut buf, seg + 24, 0);
    wr_u64(&mut buf, seg + 32, 0x3000);
    wr_u64(&mut buf, seg + 40, 0);
    wr_u64(&mut buf, seg + 48, 0x3000);
    wr_u32(&mut buf, seg + 56, 5);
    wr_u32(&mut buf, seg + 60, 5);
    wr_u32(&mut buf, seg + 64, 2);

    let s0 = seg + 72;
    buf[s0..s0 + 6].copy_from_slice(b"__text");
    buf[s0 + 16..s0 + 22].copy_from_slice(b"__TEXT");
    wr_u64(&mut buf, s0 + 32, 0x1000);
    wr_u64(&mut buf, s0 + 40, 0x200);
    wr_u32(&mut buf, s0 + 48, 0x1000);
    wr_u32(&mut buf, s0 + 64, 0x8000_0400);

    let s1 = s0 + 80;
    buf[s1..s1 + 7].copy_from_slice(b"__const");
    buf[s1 + 16..s1 + 22].copy_from_slice(b"__TEXT");
    wr_u64(&mut buf, s1 + 32, 0x2000);
    wr_u64(&mut buf, s1 + 40, 0x200);
    wr_u32(&mut buf, s1 + 48, 0x2000);

    if include_host_check {
        let not_ver_off = 0x2010usize;
        let signed_off = 0x2080usize;
        buf[not_ver_off..not_ver_off + KRISP_HOST_NOT_VERIFIED_STR.len()]
            .copy_from_slice(KRISP_HOST_NOT_VERIFIED_STR);
        buf[signed_off..signed_off + KRISP_HOST_SIGNED_STR.len()]
            .copy_from_slice(KRISP_HOST_SIGNED_STR);

        let insns: [u32; 12] = [
            0xb000_0009, // adrp x9, #0x1000 (-> page 0x2000)
            0x9100_4129, // add  x9, x9, #0x10
            0x5280_0049, // mov  w9, #2 (decoy)
            0xd503_201f, // nop
            0x5280_0080, // mov  w0, #4 (verdict)
            0x1400_0006, // b    0x102c
            0xb000_0009, // adrp x9, #0x1000
            0x9102_0129, // add  x9, x9, #0x80
            0x5280_0040, // mov  w0, #2 (signed arm)
            0xd503_201f, // nop
            0xd503_201f, // nop
            0xd65f_03c0, // ret
        ];
        for (idx, word) in insns.iter().enumerate() {
            wr_u32(&mut buf, 0x1000 + idx * 4, *word);
        }
    } else {
        wr_u32(&mut buf, 0x1000, 0xd65f_03c0); // ret
    }
    buf
}

#[test]
fn krisp_arm64_verdict_fallback_is_idempotent_and_bit_exact_reversible() {
    let orig = synthetic_arm64_media_core(true);
    let mut buf = orig.clone();

    let plan = locate_krisp_patch_plan(&buf).unwrap().expect("plan found");
    assert_eq!(plan.state, KrispVerdictState::StockUnsigned);
    assert_eq!(plan.edits.len(), 1);
    assert_eq!(plan.edits[0].insn_va, 0x1010);
    assert_eq!(plan.edits[0].file_offset, 0x1010);
    assert_eq!(plan.edits[0].len, 4);

    assert_eq!(
        media_core_patch_krisp_bytes(&mut buf).unwrap(),
        KrispPatchOutcome::Modified
    );
    assert_eq!(rd_u32(&buf, 0x1010), Some(0x5280_0040));
    assert_eq!(rd_u32(&buf, 0x1008), Some(0x5280_0049));

    let patched = buf.clone();
    assert_eq!(
        media_core_patch_krisp_bytes(&mut buf).unwrap(),
        KrispPatchOutcome::AlreadyInState
    );
    assert_eq!(buf, patched);

    assert_eq!(
        media_core_unpatch_krisp_bytes(&mut buf).unwrap(),
        KrispPatchOutcome::Modified
    );
    assert_eq!(buf, orig);
    assert_eq!(
        media_core_unpatch_krisp_bytes(&mut buf).unwrap(),
        KrispPatchOutcome::AlreadyInState
    );

    let mut no_check = synthetic_arm64_media_core(false);
    let no_check_orig = no_check.clone();
    assert!(locate_krisp_patch_plan(&no_check).unwrap().is_none());
    assert_eq!(
        media_core_patch_krisp_bytes(&mut no_check).unwrap(),
        KrispPatchOutcome::NotApplicable
    );
    assert_eq!(no_check, no_check_orig);
}

#[test]
fn krisp_arm64_cas_start_gate_is_idempotent_and_bit_exact_reversible() {
    let mut orig = synthetic_arm64_media_core(false);
    let thread_off = 0x2020usize;
    let decoy_off = 0x2060usize;
    orig[thread_off..thread_off + KRISP_HOST_CHECK_THREAD_STR.len()]
        .copy_from_slice(KRISP_HOST_CHECK_THREAD_STR);
    orig[decoy_off..decoy_off + b"discord-krisp-host-check-".len()]
        .copy_from_slice(b"discord-krisp-host-check-");

    let insns: [u32; 9] = [
        0x5280_0008, // mov    w8, #0
        0x5280_0029, // mov    w9, #1 -> patched to #2 (0x5280_0049)
        0x08e8_fc09, // casalb w8, w9, [x0]
        0x3500_00a8, // cbnz   w8, 0x1020 -> patched to b 0x1020 (0x1400_0005)
        0xb000_0000, // adrp   x0, 0x2000
        0x9100_8000, // add    x0, x0, #0x20 ("krisp-host-check")
        0xd503_201f, // nop
        0xd65f_03c0, // ret
        0xd65f_03c0, // ret (already-started fast path)
    ];
    for (idx, word) in insns.iter().enumerate() {
        wr_u32(&mut orig, 0x1000 + idx * 4, *word);
    }

    let mut buf = orig.clone();
    let plan = locate_krisp_patch_plan(&buf).unwrap().expect("CAS plan found");
    assert_eq!(plan.state, KrispVerdictState::StockUnsigned);
    assert_eq!(plan.edits.len(), 2);
    assert_eq!(plan.edits[0].insn_va, 0x1004);
    assert_eq!(plan.edits[1].insn_va, 0x100c);

    assert_eq!(
        media_core_patch_krisp_bytes(&mut buf).unwrap(),
        KrispPatchOutcome::Modified
    );
    assert_eq!(rd_u32(&buf, 0x1004), Some(0x5280_0049));
    assert_eq!(rd_u32(&buf, 0x100c), Some(0x1400_0005));

    let patched = buf.clone();
    assert_eq!(
        media_core_patch_krisp_bytes(&mut buf).unwrap(),
        KrispPatchOutcome::AlreadyInState
    );
    assert_eq!(buf, patched);

    assert_eq!(
        media_core_unpatch_krisp_bytes(&mut buf).unwrap(),
        KrispPatchOutcome::Modified
    );
    assert_eq!(buf, orig);
    assert_eq!(
        media_core_unpatch_krisp_bytes(&mut buf).unwrap(),
        KrispPatchOutcome::AlreadyInState
    );
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn synthetic_pe64_x64_stub() -> Vec<u8> {
    use crate::patcher::wr_u16;

    let mut buf = vec![0u8; 0xA00];
    buf[0..2].copy_from_slice(b"MZ");
    let pe_off = 0x80usize;
    wr_u32(&mut buf, 0x3c, pe_off as u32);
    buf[pe_off..pe_off + 4].copy_from_slice(b"PE\0\0");

    let coff = pe_off + 4;
    wr_u16(&mut buf, coff, 0x8664); // AMD64
    wr_u16(&mut buf, coff + 2, 2);
    wr_u16(&mut buf, coff + 16, 240);

    let opt = coff + 20;
    wr_u16(&mut buf, opt, 0x20b); // PE32+
    wr_u64(&mut buf, opt + 24, 0x1_8000_0000);
    wr_u32(&mut buf, opt + 32, 0x1000);
    wr_u32(&mut buf, opt + 36, 0x200);
    wr_u32(&mut buf, opt + 56, 0x3000);
    wr_u32(&mut buf, opt + 60, 0x400);
    wr_u32(&mut buf, opt + 108, 16);

    let sect_off = opt + 240;
    buf[sect_off..sect_off + 5].copy_from_slice(b".text");
    wr_u32(&mut buf, sect_off + 8, 0x200);
    wr_u32(&mut buf, sect_off + 12, 0x1000);
    wr_u32(&mut buf, sect_off + 16, 0x200);
    wr_u32(&mut buf, sect_off + 20, 0x400);
    wr_u32(&mut buf, sect_off + 36, 0x6000_0020);

    let s1 = sect_off + 40;
    buf[s1..s1 + 6].copy_from_slice(b".rdata");
    wr_u32(&mut buf, s1 + 8, 0x400);
    wr_u32(&mut buf, s1 + 12, 0x2000);
    wr_u32(&mut buf, s1 + 16, 0x400);
    wr_u32(&mut buf, s1 + 20, 0x600);
    wr_u32(&mut buf, s1 + 36, 0x4000_0040);
    buf
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
#[test]
fn krisp_x64_cas_start_gate_is_idempotent_and_bit_exact_reversible() {
    for short_jmp in [false, true] {
        let mut orig = synthetic_pe64_x64_stub();
        let thread_file = 0x760usize;
        let decoy_file = 0x780usize;
        let thread_rva: i32 = 0x2160;
        orig[thread_file..thread_file + KRISP_HOST_CHECK_THREAD_STR.len()]
            .copy_from_slice(KRISP_HOST_CHECK_THREAD_STR);
        orig[decoy_file..decoy_file + b"discord-krisp-host-check-".len()]
            .copy_from_slice(b"discord-krisp-host-check-");

        let mut code: Vec<u8> = Vec::new();
        let mov_imm_off = 0x400 + code.len() + 1;
        code.extend_from_slice(&[0xb1, 0x01]); // mov cl, 1
        code.extend_from_slice(&[0x31, 0xc0]); // xor eax, eax
        code.extend_from_slice(&[0xf0, 0x0f, 0xb0, 0x0b]); // lock cmpxchg byte ptr [rbx], cl
        let br_off = 0x400 + code.len();
        if !short_jmp {
            code.extend_from_slice(&[0x0f, 0x85, 0x08, 0x00, 0x00, 0x00]); // jne +8
        } else {
            code.extend_from_slice(&[0x75, 0x08]); // jne short +8
        }
        let next_rip = 0x1000 + code.len() as i32 + 7;
        let disp = thread_rva - next_rip;
        code.extend_from_slice(&[0x48, 0x8d, 0x15]);
        code.extend_from_slice(&disp.to_le_bytes());
        code.push(0x90);
        code.push(0xc3);

        orig[0x400..0x400 + code.len()].copy_from_slice(&code);

        let mut buf = orig.clone();
        let plan = locate_krisp_patch_plan(&buf)
            .unwrap()
            .expect("x64 CAS plan found");
        assert_eq!(plan.state, KrispVerdictState::StockUnsigned);
        assert_eq!(plan.edits.len(), 2);
        assert_eq!(plan.edits[0].file_offset, mov_imm_off);
        assert_eq!(plan.edits[1].file_offset, br_off);

        assert_eq!(
            media_core_patch_krisp_bytes(&mut buf).unwrap(),
            KrispPatchOutcome::Modified
        );
        assert_eq!(buf[mov_imm_off], KRISP_STATE_SIGNED);
        if !short_jmp {
            assert_eq!(&buf[br_off..br_off + 2], &[0x90, 0xe9]);
        } else {
            assert_eq!(buf[br_off], 0xeb);
        }

        let patched = buf.clone();
        assert_eq!(
            media_core_patch_krisp_bytes(&mut buf).unwrap(),
            KrispPatchOutcome::AlreadyInState
        );
        assert_eq!(buf, patched);

        assert_eq!(
            media_core_unpatch_krisp_bytes(&mut buf).unwrap(),
            KrispPatchOutcome::Modified
        );
        assert_eq!(buf, orig);
    }
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
#[test]
fn krisp_x64_verdict_fallback_is_idempotent_and_bit_exact_reversible() {
    for use_imm32 in [false, true] {
        let mut orig = synthetic_pe64_x64_stub();
        let not_ver_file = 0x760usize;
        let signed_file = 0x7a0usize;
        let not_ver_rva: i32 = 0x2160;
        let signed_rva: i32 = 0x21a0;
        orig[not_ver_file..not_ver_file + KRISP_HOST_NOT_VERIFIED_STR.len()]
            .copy_from_slice(KRISP_HOST_NOT_VERIFIED_STR);
        orig[signed_file..signed_file + KRISP_HOST_SIGNED_STR.len()]
            .copy_from_slice(KRISP_HOST_SIGNED_STR);

        let mut code: Vec<u8> = Vec::new();
        let disp_not_ver = not_ver_rva - 0x1007;
        code.extend_from_slice(&[0x48, 0x8d, 0x15]);
        code.extend_from_slice(&disp_not_ver.to_le_bytes());
        code.extend_from_slice(&[0x48, 0xc7, 0x42, 0x10, 0x02, 0x00, 0x00, 0x00]); // decoy
        let expected_imm_off = if !use_imm32 {
            let imm_off = 0x400 + code.len() + 1;
            code.extend_from_slice(&[0xb3, 0x04]); // mov bl, 4
            code.extend_from_slice(&[0xeb, 0x0b]); // jmp short +11
            imm_off
        } else {
            let imm_off = 0x400 + code.len() + 1;
            code.extend_from_slice(&[0xb8, 0x04, 0x00, 0x00, 0x00]); // mov eax, 4
            code.push(0xc3);
            imm_off
        };
        let next_rip_signed = 0x1000 + code.len() as i32 + 7;
        let disp_signed = signed_rva - next_rip_signed;
        code.extend_from_slice(&[0x48, 0x8d, 0x15]);
        code.extend_from_slice(&disp_signed.to_le_bytes());
        code.extend_from_slice(&[0xb3, 0x02]);
        code.extend_from_slice(&[0x89, 0xd8, 0xc3]);

        orig[0x400..0x400 + code.len()].copy_from_slice(&code);

        let mut buf = orig.clone();
        let plan = locate_krisp_patch_plan(&buf)
            .unwrap()
            .expect("x64 plan found");
        assert_eq!(plan.state, KrispVerdictState::StockUnsigned);
        assert_eq!(plan.edits.len(), 1);
        assert_eq!(plan.edits[0].file_offset, expected_imm_off);

        assert_eq!(
            media_core_patch_krisp_bytes(&mut buf).unwrap(),
            KrispPatchOutcome::Modified
        );
        assert_eq!(buf[expected_imm_off], KRISP_STATE_SIGNED);

        let patched = buf.clone();
        assert_eq!(
            media_core_patch_krisp_bytes(&mut buf).unwrap(),
            KrispPatchOutcome::AlreadyInState
        );
        assert_eq!(buf, patched);

        assert_eq!(
            media_core_unpatch_krisp_bytes(&mut buf).unwrap(),
            KrispPatchOutcome::Modified
        );
        assert_eq!(buf, orig);
    }
}
