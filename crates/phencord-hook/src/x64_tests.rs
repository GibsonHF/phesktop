use super::*;

#[test]
fn relocates_rip_relative_lea_and_jcc_in_prologue() {
    // Matches `page_name` prologue on Windows Discord Phoenix:
    //   56                   push rsi
    //   48 83 ec 50          sub rsp, 0x50
    //   48 89 ce             mov rsi, rcx
    //   0f b6 c2             movzx eax, dl
    //   48 8d 0d 5f 24 a4 0c lea rcx, [rip + 0xca4245f]
    let base = 0x1_4823_b19cu64;
    let probe: [u8; 32] = [
        0x56, 0x48, 0x83, 0xec, 0x50, 0x48, 0x89, 0xce, 0x0f, 0xb6, 0xc2, 0x48, 0x8d, 0x0d, 0x5f,
        0x24, 0xa4, 0x0c, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        0x90, 0x90,
    ];
    let (stolen, tramp) = relocate_prologue(base, &probe).expect("relocate lea");
    assert_eq!(stolen, 18);
    // Should contain `movabs rcx, 0x154c7d60d` (0x48 0xb9 + abs64)
    let expected_abs = (base + 18).wrapping_add(0x0ca4_245f);
    let mut needle = vec![0x48u8, 0xb9];
    needle.extend_from_slice(&expected_abs.to_le_bytes());
    assert!(
        tramp.windows(needle.len()).any(|w| w == needle.as_slice()),
        "missing movabs rcx in relocated trampoline"
    );

    // Conditional short jump jumping past stolen window:
    //   48 83 ec 28   sub rsp, 0x28
    //   84 c9         test cl, cl
    //   74 20         je +0x20
    //   48 89 c8      mov rax, rcx
    //   48 83 c4 28   add rsp, 0x28
    //   c3            ret
    let jcc_probe: [u8; 32] = [
        0x48, 0x83, 0xec, 0x28, 0x84, 0xc9, 0x74, 0x20, 0x48, 0x89, 0xc8, 0x48, 0x83, 0xc4, 0x28,
        0xc3, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        0x90, 0x90,
    ];
    let (stolen2, tramp2) = relocate_prologue(0x1000, &jcc_probe).expect("relocate jcc");
    assert_eq!(stolen2, 15);
    assert!(tramp2.windows(4).any(|w| w == [0x74, 0x02, 0xeb, 0x0e]));
}

#[test]
fn relocates_got_indirect_call_and_jmp_both_near_and_far() {
    // Real Linux 2.0.101686 PIC ELF `active_theme` (`0x14e442c0`):
    //   41 57                push r15
    //   41 56                push r14
    //   53                   push rbx
    //   48 83 ec 60          sub rsp, 0x60
    //   48 89 fb             mov rbx, rdi
    //   ff 15 d6 96 08 06    call qword ptr [rip + 0x60896d6]  ; GOT slot 0x1aecd9a8
    let target = 0x5555_14e4_42c0u64;
    let expected_slot = (target + 18).wrapping_add(0x0608_96d6);
    let probe: [u8; 32] = [
        0x41, 0x57, 0x41, 0x56, 0x53, 0x48, 0x83, 0xec, 0x60, 0x48, 0x89, 0xfb, 0xff, 0x15, 0xd6,
        0x96, 0x08, 0x06, 0x48, 0x85, 0xc0, 0x74, 0x24, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        0x90, 0x90,
    ];

    // 1. Near trampoline (within ±2 GiB): re-encodes `ff 15 <new_disp32>` pointing at `expected_slot`.
    let near_base = target - 0x0200_0000;
    let (stolen_near, tramp_near) =
        relocate_prologue_at(target, &probe, Some(near_base)).expect("near ff 15");
    assert_eq!(stolen_near, 18);
    let mut dec = Decoder::with_ip(64, &tramp_near, near_base, DecoderOptions::NONE);
    let insns: Vec<_> = dec.iter().collect();
    let got_call = insns
        .iter()
        .find(|i| i.mnemonic() == Mnemonic::Call && i.is_ip_rel_memory_operand())
        .expect("near trampoline must re-encode RIP-relative call");
    assert_eq!(got_call.ip_rel_memory_address(), expected_slot);

    // 2. Far trampoline (>2 GiB away): emits 26-byte register/flag/stack-preserving call thunk.
    let far_base = target + 0x2_0000_0000;
    let (stolen_far, tramp_far) =
        relocate_prologue_at(target, &probe, Some(far_base)).expect("far ff 15");
    assert_eq!(stolen_far, 18);
    // Strip the trailing 8-byte `.quad` data word after the final `ff 25 00 00 00 00` jump.
    let mut dec_far = Decoder::with_ip(
        64,
        &tramp_far[..tramp_far.len() - 8],
        far_base,
        DecoderOptions::NONE,
    );
    let far_insns: Vec<_> = dec_far.iter().collect();
    assert!(far_insns.iter().all(|i| !i.is_invalid()));
    // Verify `call +2; jmp short +0x13; push rax; movabs rax, expected_slot; mov rax, [rax]; xchg [rsp], rax; ret`
    let call_i = far_insns
        .iter()
        .position(|i| i.mnemonic() == Mnemonic::Call)
        .expect("far call");
    assert_eq!(
        far_insns[call_i].near_branch64(),
        far_insns[call_i + 2].ip()
    );
    assert_eq!(far_insns[call_i + 1].mnemonic(), Mnemonic::Jmp);
    assert_eq!(
        far_insns[call_i + 1].near_branch64(),
        far_insns[call_i + 7].ip()
    );
    assert_eq!(far_insns[call_i + 2].mnemonic(), Mnemonic::Push);
    assert_eq!(far_insns[call_i + 3].immediate64(), expected_slot);
    assert_eq!(far_insns[call_i + 4].mnemonic(), Mnemonic::Mov);
    assert_eq!(far_insns[call_i + 5].mnemonic(), Mnemonic::Xchg);
    assert_eq!(far_insns[call_i + 6].mnemonic(), Mnemonic::Ret);

    // 3. Real Linux `parse_json_value` (`0x1a0e7d10`) also relocates cleanly.
    let pj_probe: [u8; 32] = [
        0x53, 0x48, 0x83, 0xec, 0x40, 0x48, 0x89, 0xfb, 0x48, 0x89, 0xe7, 0xff, 0x15, 0xef, 0xd3,
        0xbd, 0x00, 0x83, 0x3c, 0x24, 0x01, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        0x90, 0x90,
    ];
    let (stolen_pj, _) = relocate_prologue_at(0x5555_1a0e_7d10, &pj_probe, Some(0x5555_1900_0000))
        .expect("parse_json_value ff 15");
    assert_eq!(stolen_pj, 17);

    // 4. Indirect tail-jump `jmp qword ptr [rip+disp32]` (`ff 25`) relocates both near and far.
    let jmp_probe: [u8; 32] = [
        0x48, 0x83, 0xec, 0x28, 0x48, 0x89, 0xf8, 0x48, 0x83, 0xc4, 0x28, 0xff, 0x25, 0x10, 0x20,
        0x00, 0x00, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        0x90, 0x90,
    ];
    let (_, jmp_near) =
        relocate_prologue_at(0x1_0000_0000, &jmp_probe, Some(0x1_0010_0000)).expect("near ff 25");
    assert!(jmp_near.windows(2).any(|w| w == [0xff, 0x25]));
    let (_, jmp_far) = relocate_prologue_at(0x1_0000_0000, &jmp_probe, None).expect("far ff 25");
    assert!(jmp_far.windows(4).any(|w| w == [0x48, 0x87, 0x04, 0x24]));
}

#[test]
fn live_executes_relocated_got_indirect_call_near_and_far() {
    extern "sysv64" fn helper(a: u64, b: u64) -> u64 {
        a.wrapping_mul(3).wrapping_add(b)
    }
    static HELPER_SLOT: AtomicUsize = AtomicUsize::new(0);
    HELPER_SLOT.store(helper as *const () as usize, Ordering::Release);
    let slot_addr = &raw const HELPER_SLOT as u64;

    // Synthetic executable target page containing a prologue with `call qword ptr [rip + disp32]`:
    //   push rbx; sub rsp, 0x20; mov rbx, rdi; call [rip + disp32]; add rax, rbx; add rsp, 0x20; pop rbx; ret
    let synth = TrampolinePage::from_builder_near(slot_addr as usize, 128, |page_va| {
        let mut code = vec![
            0x53, // push rbx
            0x48, 0x83, 0xec, 0x20, // sub rsp, 0x20
            0x48, 0x89,
            0xfb, // mov rbx, rdi (9 bytes so far -> ff 15 straddles 14-byte boundary!)
            0x90, 0x90, 0x90, // pad to +11 bytes
        ];
        let next_rip = (page_va as i128) + (code.len() as i128) + 6;
        let disp = i32::try_from((slot_addr as i128) - next_rip).expect("slot near synth");
        code.extend_from_slice(&[0xff, 0x15]);
        code.extend_from_slice(&disp.to_le_bytes()); // +11..+17 (stolen=17)
        code.extend_from_slice(&[
            0x48, 0x01, 0xd8, // add rax, rbx
            0x48, 0x83, 0xc4, 0x20, // add rsp, 0x20
            0x5b, // pop rbx
            0xc3, // ret
        ]);
        Ok(code)
    })
    .expect("build synthetic ff 15 target");

    let target_addr = synth.as_ptr() as u64;
    // SAFETY: `synth` is a valid mapped executable page of >= 32 bytes.
    let probe = unsafe { std::slice::from_raw_parts(synth.as_ptr(), 32) };

    // Test BOTH near (re-encoded `ff 15`) and far (>2 GiB `call +2; jmp +0x13; ...`) trampolines live!
    for force_far in [false, true] {
        let tramp = TrampolinePage::from_builder_near(target_addr as usize, 256, |va| {
            let base = if force_far { None } else { Some(va as u64) };
            let (_, code) = relocate_prologue_at(target_addr, probe, base)?;
            Ok(code)
        })
        .expect("build trampoline");
        // SAFETY: `tramp` is sealed RX code with the exact SysV/Win64 `extern "C" fn(u64, u64) -> u64` ABI
        // (using `rdi` -> `rbx` on SysV; on Windows `a` is in `rcx`, so pass `rdi` via `sysv64`).
        let f: unsafe extern "sysv64" fn(u64, u64) -> u64 =
            unsafe { std::mem::transmute(tramp.as_ptr()) };
        // helper(10, 5) + 10 = (10*3 + 5) + 10 = 45.
        assert_eq!(unsafe { f(10, 5) }, 45, "force_far={force_far}");
    }
}

static MID_RCX_BUMP: AtomicUsize = AtomicUsize::new(0);
static MID_SEEN_RSP_ALIGN: AtomicUsize = AtomicUsize::new(usize::MAX);

extern "sysv64" fn mid_handler(ctx: &mut MidContext) {
    let wipe = std::hint::black_box(1.5f64) * std::hint::black_box(2.5f64);
    std::hint::black_box(wipe);
    MID_SEEN_RSP_ALIGN.store((ctx.rsp() % 16) as usize, Ordering::Release);
    assert_eq!(ctx.rdi, ctx.rax);
    ctx.rcx += MID_RCX_BUMP.load(Ordering::Acquire) as u64;
}

fn mid_test_function() -> Vec<u8> {
    vec![
        0x66, 0x48, 0x0f, 0x6e, 0xc7, 0x48, 0x89, 0xf8, 0x48, 0x89, 0xf1, 0x48, 0x39, 0xf7, 0x48,
        0x11, 0xc8, 0x48, 0x8d, 0x14, 0x00, 0x48, 0x6b, 0xc0, 0x03, 0x48, 0x01, 0xd0, 0x66, 0x48,
        0x0f, 0x7e, 0xc1, 0x48, 0x01, 0xc8, 0xc3,
    ]
}

#[test]
fn mid_hook_edits_registers_and_preserves_flags_and_sse_state() {
    let _serial = crate::memory::test_lock();
    let page = TrampolinePage::from_code(&mid_test_function()).expect("target page");
    let target = page.as_ptr() as usize;
    let func: extern "sysv64" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(target) };

    assert_eq!(func(3, 4), 5 * (3 + 4 + 1) + 3);
    assert_eq!(func(9, 4), 5 * (9 + 4) + 9);

    let slot = AtomicUsize::new(0);
    MID_RCX_BUMP.store(10, Ordering::Release);
    let mut hook =
        unsafe { attach_mid_with_slot(target + 14, mid_handler, Some(&slot)).expect("attach mid") };
    assert_ne!(slot.load(Ordering::Acquire), 0);

    assert_eq!(func(3, 4), 5 * (3 + 14 + 1) + 3);
    assert_eq!(func(9, 4), 5 * (9 + 14) + 9);
    assert_eq!(MID_SEEN_RSP_ALIGN.load(Ordering::Acquire), 8);

    unsafe { hook.detach().expect("detach") };
    assert_eq!(func(9, 4), 5 * (9 + 4) + 9);
}

#[test]
fn mid_stub_pushes_in_context_order_and_balances_the_stack() {
    let mut stub = Vec::new();
    emit_mid_stub(&mut stub, 0x1122_3344_5566_7788);
    let mut decoder = Decoder::with_ip(64, &stub, 0x1000, DecoderOptions::NONE);
    let insns: Vec<_> = decoder.iter().collect();
    assert!(insns.iter().all(|i| !i.is_invalid()));
    let pushed: Vec<_> = insns
        .iter()
        .filter(|i| i.mnemonic() == Mnemonic::Push)
        .map(|i| i.op0_register())
        .collect();
    let popped: Vec<_> = insns
        .iter()
        .filter(|i| i.mnemonic() == Mnemonic::Pop)
        .map(|i| i.op0_register())
        .collect();
    assert_eq!(pushed.len(), 15);
    assert_eq!(pushed.iter().rev().copied().collect::<Vec<_>>(), popped);
    assert_eq!(popped[..3], [Register::R15, Register::R14, Register::R13]);
    assert_eq!(popped.last(), Some(&Register::RAX));
    assert_eq!(
        size_of::<MidContext>(),
        (pushed.len() + 1) * size_of::<u64>()
    );
}
