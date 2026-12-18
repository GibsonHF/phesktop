//! Synthetic x64 and arm64 tests for the listener vector and propagation flag locators.

use super::listeners::{extract_app_propagate_off, extract_listener_offsets, ListenerOffsets};
use crate::func_decode;
use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};

const TEXT_VA: u64 = 0x1_0000_1000;

#[derive(Default)]
struct Text {
    bytes: Vec<u8>,
    starts: Vec<u64>,
}

impl Text {
    fn va(&self) -> u64 {
        TEXT_VA + self.bytes.len() as u64
    }

    fn func(&mut self) -> u64 {
        let va = self.va();
        self.starts.push(va);
        va
    }

    #[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
    fn x64(&mut self, code: &[u8]) -> &mut Self {
        self.bytes.extend_from_slice(code);
        self
    }

    fn arm64(&mut self, words: &[u32]) -> &mut Self {
        for w in words {
            self.bytes.extend_from_slice(&w.to_le_bytes());
        }
        self
    }

    fn image(&self, arch: Arch, format: BinaryFormat) -> BinaryImage<'_> {
        BinaryImage {
            format,
            arch,
            base_va: 0x1_0000_0000,
            slide: 0,
            text: Section {
                name: "__text".to_owned(),
                va: TEXT_VA,
                bytes: &self.bytes,
                executable: true,
            },
            rodata: Vec::new(),
            data: Vec::new(),
            function_starts: self.starts.clone(),
            pointer_mode: PointerMode::Direct,
            relocs: Vec::new(),
        }
    }
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
mod x64 {
    use std::collections::HashSet;

    use super::super::listeners::{locate_app_propagate_off, locate_listener_offsets};
    use super::*;
    use crate::image::CodeRef;

    const LOC_SLOT: u64 = 0x1_0200_0000;

    /// Emits `lea r14, [rbx + disp32]`.
    fn lea_r14_rbx(t: &mut Text, disp: u32) {
        t.x64(&[0x4c, 0x8d, 0xb3]).x64(&disp.to_le_bytes());
    }

    /// Emits `mov qword ptr [rbx + disp32], imm32`.
    fn mov_rbx_imm(t: &mut Text, disp: u32, imm: u32) {
        t.x64(&[0x48, 0xc7, 0x83])
            .x64(&disp.to_le_bytes())
            .x64(&imm.to_le_bytes());
    }

    fn paint_mouse_listeners(
        t: &mut Text,
        md: u32,
        drain_count: u32,
        style_off: u32,
        drop_off: u32,
        take_count: u32,
    ) -> u64 {
        let va = t.func();
        for k in 0..drain_count {
            lea_r14_rbx(t, md + k * 0x18);
        }
        // mov rax, [rbx + style_off]
        t.x64(&[0x48, 0x8b, 0x83]).x64(&style_off.to_le_bytes());
        for k in 0..take_count {
            let y = drop_off + k * 0x18;
            mov_rbx_imm(t, y, 0);
            mov_rbx_imm(t, y + 8, 8);
            mov_rbx_imm(t, y + 0x10, 0);
        }
        t.x64(&[0xc3]);
        va
    }

    fn dispatch_mouse_event(t: &mut Text, prop_off: u32, checks: usize, spill: bool) -> u64 {
        let va = t.func();
        // Win64: arg3 is r9; move to rdi (callee-saved).
        t.x64(&[0x4c, 0x89, 0xcf]); // mov rdi, r9
        if spill {
            t.x64(&[0x48, 0x89, 0xbd, 0x88, 0x00, 0x00, 0x00]); // mov [rbp + 0x88], rdi
            t.x64(&[0x48, 0x31, 0xff]); // xor rdi, rdi (clobber temporarily)
        }
        // Decoy byte test at lower offset (0x288 < 0x400) tested twice.
        for _ in 0..2 {
            if spill {
                t.x64(&[0x48, 0x8b, 0xbd, 0x88, 0x00, 0x00, 0x00]);
            }
            t.x64(&[0x80, 0xbf, 0x88, 0x02, 0x00, 0x00, 0xfe]); // cmp byte ptr [rdi + 0x288], 0xfe
            t.x64(&[0x74, 0x00]); // je +0
        }
        for _ in 0..checks {
            if spill {
                t.x64(&[0x48, 0x8b, 0xbd, 0x88, 0x00, 0x00, 0x00]); // reload rdi from [rbp + 0x88]
            }
            t.x64(&[0x80, 0xbf]).x64(&prop_off.to_le_bytes()).x64(&[0]); // cmp byte ptr [rdi + prop_off], 0
            t.x64(&[0x75, 0x00]); // jne +0
        }
        t.x64(&[0xc3]);
        va
    }

    #[test]
    fn extracts_x64_listener_offsets_and_rejects_decoys() {
        let mut t = Text::default();
        let good = paint_mouse_listeners(&mut t, 0x198, 9, 0x410, 0x2d0, 3);
        let too_few_drains = paint_mouse_listeners(&mut t, 0x198, 8, 0x410, 0x2d0, 3);
        let too_few_takes = paint_mouse_listeners(&mut t, 0x198, 9, 0x410, 0x2d0, 2);
        let past_element_id = paint_mouse_listeners(&mut t, 0x198, 9, 0x410, 0x360, 3);
        let shifted = paint_mouse_listeners(&mut t, 0x1b0, 9, 0x430, 0x2e8, 3);
        let img = t.image(Arch::X64, BinaryFormat::Pe);

        let run = |va, style, el_id, known| {
            let steps = func_decode::decode_func_at(&img, va);
            extract_listener_offsets(Arch::X64, &steps, style, el_id, known)
        };
        let expected = ListenerOffsets {
            mouse_down: 0x198,
            mouse_up: 0x1b0,
            click: 0x2e8,
            aux_click: 0x300,
        };
        assert_eq!(run(good, 0x410, 0x390, Some(0x198)), Some(expected));
        assert_eq!(run(good, 0x410, 0x390, None), Some(expected));
        assert_eq!(run(good, 0x410, 0x390, Some(0x1b0)), None);
        assert_eq!(run(too_few_drains, 0x410, 0x390, None), None);
        assert_eq!(run(too_few_takes, 0x410, 0x390, None), None);
        assert_eq!(run(past_element_id, 0x410, 0x390, None), None);
        assert_eq!(
            run(shifted, 0x430, 0x3a8, Some(0x1b0)),
            Some(ListenerOffsets {
                mouse_down: 0x1b0,
                mouse_up: 0x1c8,
                click: 0x300,
                aux_click: 0x318,
            })
        );

        let slots: HashSet<u64> = [LOC_SLOT].into_iter().collect();
        let refs = vec![CodeRef {
            insn_va: good,
            target_va: LOC_SLOT,
        }];
        assert_eq!(
            locate_listener_offsets(&img, &slots, &refs, 0x410, 0x390, Some(0x198)),
            Some(expected)
        );

        // Split-register variant (Linux `2.0.101686`): drain 0 via `r12`, drains 1..9 via `r15`,
        // then `style_off` load & 3 `mem::take` resets via `r12`.
        let mut t2 = Text::default();
        let split = t2.func();
        // leaq 0x198(%r12), %rbx
        t2.x64(&[0x49, 0x8d, 0x9c, 0x24]).x64(&0x198u32.to_le_bytes());
        for k in 1..9u32 {
            let off = 0x198 + k * 0x18;
            // leaq off(%r15), %rbx
            t2.x64(&[0x49, 0x8d, 0x9f]).x64(&off.to_le_bytes());
        }
        // movq 0x448(%r12), %rax
        t2.x64(&[0x49, 0x8b, 0x84, 0x24]).x64(&0x448u32.to_le_bytes());
        for k in 0..3u32 {
            let y = 0x2d0 + k * 0x18;
            for (d, val) in [(y, 0u32), (y + 8, 8u32), (y + 0x10, 0u32)] {
                // movq $val, d(%r12)
                t2.x64(&[0x49, 0xc7, 0x84, 0x24])
                    .x64(&d.to_le_bytes())
                    .x64(&val.to_le_bytes());
            }
        }
        t2.x64(&[0xc3]);
        let img2 = t2.image(Arch::X64, BinaryFormat::Elf);
        let steps2 = func_decode::decode_func_at(&img2, split);
        assert_eq!(
            extract_listener_offsets(Arch::X64, &steps2, 0x448, 0x3c0, Some(0x198)),
            Some(expected)
        );
    }

    #[test]
    fn extracts_x64_app_propagate_off_with_spills_and_rejects_ambiguous() {
        let mut t = Text::default();
        let good = dispatch_mouse_event(&mut t, 0x5f0, 2, true);
        let single_check = dispatch_mouse_event(&mut t, 0x5f0, 1, true);
        let shifted = dispatch_mouse_event(&mut t, 0x608, 2, false);
        let img = t.image(Arch::X64, BinaryFormat::Pe);

        assert_eq!(
            extract_app_propagate_off(&img, &func_decode::decode_func_at(&img, good)),
            Some(0x5f0)
        );
        assert_eq!(
            extract_app_propagate_off(&img, &func_decode::decode_func_at(&img, single_check)),
            None
        );
        assert_eq!(
            extract_app_propagate_off(&img, &func_decode::decode_func_at(&img, shifted)),
            Some(0x608)
        );

        let slots: HashSet<u64> = [LOC_SLOT].into_iter().collect();
        let refs_unique = vec![CodeRef {
            insn_va: good,
            target_va: LOC_SLOT,
        }];
        assert_eq!(locate_app_propagate_off(&img, &slots, &refs_unique), Some(0x5f0));

        // Two disagreeing candidate functions must be rejected.
        let refs_conflict = vec![
            CodeRef {
                insn_va: good,
                target_va: LOC_SLOT,
            },
            CodeRef {
                insn_va: shifted,
                target_va: LOC_SLOT,
            },
        ];
        assert_eq!(locate_app_propagate_off(&img, &slots, &refs_conflict), None);
    }
}

mod arm64 {
    use super::*;

    const RET: u32 = 0xd65f_03c0;

    fn add_x20_x21(imm: u32) -> u32 {
        0x9100_02b4 | (imm << 10)
    }

    fn ldr_x8_x21(off: u32) -> u32 {
        0xf940_02a8 | ((off / 8) << 10)
    }

    fn str_xzr_x21(off: u32) -> u32 {
        0xf900_02bf | ((off / 8) << 10)
    }

    fn str_x8_x21(off: u32) -> u32 {
        0xf900_02a8 | ((off / 8) << 10)
    }

    fn str_q0_x21(off: u32) -> u32 {
        0x3d80_02a0 | ((off / 16) << 10)
    }

    #[test]
    fn extracts_arm64_listener_offsets_scalar_and_simd() {
        let mut t = Text::default();

        // Scalar variant (3x8-byte stores per take).
        let scalar = t.func();
        for k in 0..9u32 {
            t.arm64(&[add_x20_x21(0x198 + k * 0x18)]);
        }
        t.arm64(&[
            0x5280_0108,        // mov w8, #8
            ldr_x8_x21(0x410),  // ldr x8, [x21, #0x410] (clobbers x8; re-load w9=#8)
            0x5280_0109,        // mov w9, #8
        ]);
        for k in 0..3u32 {
            let y = 0x2d0 + k * 0x18;
            t.arm64(&[
                str_xzr_x21(y),
                0xf900_02a9 | (((y + 8) / 8) << 10), // str x9, [x21, #y+8]
                str_xzr_x21(y + 0x10),
            ]);
        }
        t.arm64(&[RET]);

        // SIMD variant matching Apple clang (`str q0` for 16B-aligned 0x2d0 and 0x300, scalar for 0x2e8).
        let simd = t.func();
        for k in 0..9u32 {
            t.arm64(&[add_x20_x21(0x198 + k * 0x18)]);
        }
        t.arm64(&[
            ldr_x8_x21(0x410),
            0x5280_0108, // mov w8, #8
            str_q0_x21(0x2d0),
            str_xzr_x21(0x2e0),
            str_xzr_x21(0x2e8),
            str_x8_x21(0x2f0),
            str_xzr_x21(0x2f8),
            str_q0_x21(0x300),
            str_xzr_x21(0x310),
            RET,
        ]);

        // Apple clang unaligned-SIMD variant (`add x9, x21, #0x2f8; str q0, [x9]` for 0x2f8..0x308).
        let simd_derived = t.func();
        for k in 0..9u32 {
            t.arm64(&[add_x20_x21(0x198 + k * 0x18)]);
        }
        t.arm64(&[
            ldr_x8_x21(0x410),
            str_xzr_x21(0x2d0),
            0x5280_0108, // mov w8, #8
            str_x8_x21(0x2d8),
            str_q0_x21(0x2e0), // str q0, [x21, #0x2e0] -> 0x2e0, 0x2e8
            str_x8_x21(0x2f0),
            0x910b_e2a9, // add x9, x21, #0x2f8
            0x3d80_0120, // str q0, [x9] -> 0x2f8, 0x300
            str_x8_x21(0x308),
            str_xzr_x21(0x310),
            RET,
        ]);

        let img = t.image(Arch::Arm64, BinaryFormat::MachO);
        let expected = ListenerOffsets {
            mouse_down: 0x198,
            mouse_up: 0x1b0,
            click: 0x2e8,
            aux_click: 0x300,
        };
        assert_eq!(
            extract_listener_offsets(
                Arch::Arm64,
                &func_decode::decode_func_at(&img, scalar),
                0x410,
                0x390,
                Some(0x198),
            ),
            Some(expected)
        );
        assert_eq!(
            extract_listener_offsets(
                Arch::Arm64,
                &func_decode::decode_func_at(&img, simd),
                0x410,
                0x390,
                Some(0x198),
            ),
            Some(expected)
        );
        assert_eq!(
            extract_listener_offsets(
                Arch::Arm64,
                &func_decode::decode_func_at(&img, simd_derived),
                0x410,
                0x390,
                Some(0x198),
            ),
            Some(expected)
        );
    }

    #[test]
    fn extracts_arm64_app_propagate_off() {
        let mut t = Text::default();
        let va = t.func();
        t.arm64(&[
            0xaa03_03f4,                           // mov x20, x3 (arg3 = &mut App)
            0x3940_028a | (0x5e8u32 << 10),        // ldrb w10, [x20, #0x5e8]
            0x3400_004a,                           // cbz w10, +8
            0x3940_028a | (0x5e8u32 << 10),        // ldrb w10, [x20, #0x5e8]
            0x3500_004a,                           // cbnz w10, +8
            RET,
        ]);
        let img = t.image(Arch::Arm64, BinaryFormat::MachO);
        assert_eq!(
            extract_app_propagate_off(&img, &func_decode::decode_func_at(&img, va)),
            Some(0x5e8)
        );
    }

    #[test]
    fn extracts_window_id_stack_off_x64_and_arm64_and_rejects_decoys() {
        use super::super::id_stack::find_window_id_stack_in_steps;

        #[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
        {
            // x64 positive (shifted base 0x3920 -> +0x3928, +0x3e20)
            let mut x64 = Text::default();
            let va_x64 = x64.func();
            let emit_mov_rbx = |t: &mut Text, reg: u8, disp: i32| {
                t.x64(&[0x48, 0x8b, 0x83 | (reg << 3)]);
                t.x64(&disp.to_le_bytes());
            };
            emit_mov_rbx(&mut x64, 1, 0x3e20); // mov rcx, [rbx + 0x3e20]
            emit_mov_rbx(&mut x64, 0, 0x3920); // mov rax, [rbx + 0x3920]
            emit_mov_rbx(&mut x64, 2, 0x3928); // mov rdx, [rbx + 0x3928]
            x64.x64(&[0xc3]);
            // Decoy missing +0x500 cap load
            let va_decoy = x64.func();
            emit_mov_rbx(&mut x64, 0, 0x3920);
            emit_mov_rbx(&mut x64, 2, 0x3928);
            x64.x64(&[0xc3]);
            let img_x64 = x64.image(Arch::X64, BinaryFormat::Pe);
            assert_eq!(
                find_window_id_stack_in_steps(
                    Arch::X64,
                    &func_decode::decode_func_at(&img_x64, va_x64),
                ),
                Some(0x3920)
            );
            assert_eq!(
                find_window_id_stack_in_steps(
                    Arch::X64,
                    &func_decode::decode_func_at(&img_x64, va_decoy),
                ),
                None
            );
        }

        // arm64 positive (base 0x38e0 -> +0x38e8, +0x3de0 via scaled LDR Xd, [x20, #imm])
        let mut arm = Text::default();
        let va_arm = arm.func();
        let ldr_x20 = |rd: u32, off: u32| -> u32 { 0xf940_0280 | ((off / 8) << 10) | rd };
        arm.arm64(&[
            ldr_x20(8, 0x3de0),
            ldr_x20(9, 0x38e0),
            ldr_x20(10, 0x38e8),
            RET,
        ]);
        // Decoy missing +0x500 cap load
        let va_arm_decoy = arm.func();
        arm.arm64(&[ldr_x20(9, 0x38e0), ldr_x20(10, 0x38e8), RET]);
        let img_arm = arm.image(Arch::Arm64, BinaryFormat::MachO);
        assert_eq!(
            find_window_id_stack_in_steps(
                Arch::Arm64,
                &func_decode::decode_func_at(&img_arm, va_arm),
            ),
            Some(0x38e0)
        );
        assert_eq!(
            find_window_id_stack_in_steps(
                Arch::Arm64,
                &func_decode::decode_func_at(&img_arm, va_arm_decoy),
            ),
            None
        );
    }
}
