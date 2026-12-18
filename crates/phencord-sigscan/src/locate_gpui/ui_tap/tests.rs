//! Synthetic x64 and arm64 code for the `Interactivity` offsets of the UI tap: the accessors they
//! are read from (`Div::id`, `Div::style`) and the `Interactivity::default` that has to confirm
//! them. The shapes follow Discord 2.0.101081 (`0x390` and `0x410` on both platforms).

use super::*;
use crate::image::{BinaryFormat, PointerMode, Section};

const TEXT_VA: u64 = 0x1_0000_1000;
/// `__rust_alloc` and any other callee. Both lie outside the text, a call there resolves to itself.
const ALLOC: u64 = 0x1_0100_0000;
const OTHER: u64 = 0x1_0100_1000;

/// Functions laid out one after the other in a synthetic text section.
#[derive(Default)]
struct Text {
    bytes: Vec<u8>,
    starts: Vec<u64>,
}

impl Text {
    fn va(&self) -> u64 {
        TEXT_VA + self.bytes.len() as u64
    }

    /// Starts the next function here.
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

    #[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
    fn x64_call(&mut self, target: u64) -> &mut Self {
        let rel = target.wrapping_sub(self.va() + 5) as i32;
        self.x64(&[0xe8]).x64(&rel.to_le_bytes())
    }

    fn arm64(&mut self, words: &[u32]) -> &mut Self {
        for w in words {
            self.bytes.extend_from_slice(&w.to_le_bytes());
        }
        self
    }

    fn arm64_bl(&mut self, target: u64) -> &mut Self {
        let imm26 = (target.wrapping_sub(self.va()) >> 2) as u32 & 0x03ff_ffff;
        self.arm64(&[0x9400_0000 | imm26])
    }

    fn image(&self, arch: Arch) -> BinaryImage<'_> {
        BinaryImage {
            format: match arch {
                Arch::X64 => BinaryFormat::Pe,
                Arch::Arm64 => BinaryFormat::MachO,
            },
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
    use super::*;

    /// `Div::id`: frame setup, a constant too large and one too small for a field, then
    /// `&interactivity.element_id` and the address of a later field.
    fn div_id(t: &mut Text, element_id: u32) -> u64 {
        let va = t.func();
        t.x64(&[0x48, 0x81, 0xec, 0x68, 0x01, 0x00, 0x00]) // sub rsp, 0x168
            .x64(&[0x48, 0x8d, 0xac, 0x24, 0x60, 0x01, 0x00, 0x00]) // lea rbp, [rsp + 0x160]
            .x64(&[0x48, 0x81, 0xc2, 0x00, 0x10, 0x00, 0x00]) // add rdx, 0x1000
            .x64_call(OTHER) // Div::interactivity
            .x64(&[0x48, 0x83, 0xc0, 0x20]) // add rax, 0x20
            .x64(&[0x48, 0x05]) // add rax, element_id
            .x64(&element_id.to_le_bytes())
            .x64(&[0x48, 0x8d, 0x88, 0xa0, 0x03, 0x00, 0x00]) // lea rcx, [rax + 0x3a0]
            .x64(&[0xc3]); // ret
        va
    }

    /// `Div::style`: the `Box` of the base style is read between loads that are not it.
    fn div_style(t: &mut Text, style: u32) -> u64 {
        let va = t.func();
        t.x64(&[0x48, 0x8b, 0x01]) // mov rax, [rcx]
            .x64(&[0x48, 0x8b, 0x81, 0x08, 0x01, 0x00, 0x00]) // mov rax, [rcx + 0x108]
            .x64(&[0x48, 0x8b, 0x80]) // mov rax, [rax + style]
            .x64(&style.to_le_bytes())
            .x64(&[0x48, 0x8b, 0x50, 0x08]) // mov rdx, [rax + 0x8]
            .x64(&[0x0f, 0xb6, 0x88, 0x18, 0x04, 0x00, 0x00]) // movzx ecx, byte ptr [rax + 0x418]
            .x64(&[0x48, 0x8b, 0x94, 0x24, 0x30, 0x04, 0x00, 0x00]) // mov rdx, [rsp + 0x430]
            .x64(&[0x4c, 0x8b, 0x81, 0x00, 0x09, 0x00, 0x00]) // mov r8, [rcx + 0x900]
            .x64(&[0xc3]) // ret
            .x64(&[0x48, 0x8b, 0x81, 0x00, 0x05, 0x00, 0x00]) // mov rax, [rcx + 0x500]
            .x64(&[0xc3]); // ret
        va
    }

    /// `Interactivity::default` as the Windows build has it: `rsi` is the new `Interactivity`,
    /// `rax` the `Box` of its base style until `rax` is reused.
    fn interactivity_default(t: &mut Text) -> u64 {
        let va = t.func();
        t.x64(&[0x56]) // push rsi
            .x64(&[0x48, 0x81, 0xec, 0x88, 0x00, 0x00, 0x00]) // sub rsp, 0x88
            .x64(&[0x48, 0x89, 0xce]) // mov rsi, rcx
            .x64_call(OTHER)
            .x64(&[0xb9, 0x80, 0x02, 0x00, 0x00]) // mov ecx, 0x280
            .x64(&[0xba, 0x08, 0x00, 0x00, 0x00]) // mov edx, 8
            .x64_call(ALLOC)
            .x64(&[0x48, 0x85, 0xc0]); // test rax, rax
        let je = t.bytes.len();
        t.x64(&[0x74, 0x00]) // je fail
            .x64(&[0x48, 0x89, 0x44, 0x24, 0x28]) // mov [rsp + 0x28], rax
            .x64(&[0xc6, 0x40, 0x60, 0xff]) // mov byte ptr [rax + 0x60], 0xff
            .x64(&[0xc6, 0x86, 0x90, 0x03, 0x00, 0x00, 0xff]) // mov byte ptr [rsi + 0x390], 0xff
            .x64(&[0xc6, 0x86, 0x98, 0x03, 0x00, 0x00, 0x02]) // mov byte ptr [rsi + 0x398], 2
            .x64(&[0x48, 0x89, 0x86, 0x10, 0x04, 0x00, 0x00]) // mov [rsi + 0x410], rax
            .x64(&[0x48, 0xb8, 0, 0, 0, 0, 0, 0x02, 0x02, 0]) // movabs rax, 0x2020000000000
            .x64(&[0x48, 0x89, 0x86, 0xd8, 0x04, 0x00, 0x00]) // mov [rsi + 0x4d8], rax
            .x64(&[0x48, 0x81, 0xc4, 0x88, 0x00, 0x00, 0x00]) // add rsp, 0x88
            .x64(&[0x5e, 0xc3]); // pop rsi; ret
        t.bytes[je + 1] = (t.bytes.len() - je - 2) as u8;
        t.x64_call(OTHER); // fail: handle_alloc_error
        va
    }

    /// The `Box` goes to `[rsi + 0x410]`, then `end`, then `rax` goes to `[rsi + 0x420]`.
    fn boxed_then(t: &mut Text, end: &[u8]) -> u64 {
        let va = t.func();
        t.x64(&[0x48, 0x89, 0xce]) // mov rsi, rcx
            .x64(&[0xb9, 0x80, 0x02, 0x00, 0x00]) // mov ecx, 0x280
            .x64(&[0xba, 0x08, 0x00, 0x00, 0x00]) // mov edx, 8
            .x64_call(ALLOC)
            .x64(&[0x48, 0x89, 0x86, 0x10, 0x04, 0x00, 0x00]) // mov [rsi + 0x410], rax
            .x64(end)
            .x64(&[0x48, 0x89, 0x86, 0x20, 0x04, 0x00, 0x00]) // mov [rsi + 0x420], rax
            .x64(&[0xc3]); // ret
        va
    }

    #[test]
    fn element_id_is_the_first_field_address_div_id_forms() {
        let mut t = Text::default();
        let id = div_id(&mut t, 0x390);
        assert_eq!(element_id_off(&t.image(Arch::X64), id), Some(0x390));
    }

    #[test]
    fn style_is_the_last_field_load_before_ret() {
        let mut t = Text::default();
        let style = div_style(&mut t, 0x410);
        assert_eq!(last_load_offset(&t.image(Arch::X64), style), Some(0x410));
    }

    #[test]
    fn interactivity_default_confirms_both_offsets() {
        let mut t = Text::default();
        let (id, style) = (div_id(&mut t, 0x390), div_style(&mut t, 0x410));
        let default = interactivity_default(&mut t);
        let img = t.image(Arch::X64);
        let steps = func_decode::decode_func_at(&img, default);
        assert_eq!(
            interactivity_offsets(&img, &steps, ALLOC, id, style),
            Some((0x390, 0x410))
        );
    }

    #[test]
    fn offsets_interactivity_default_does_not_confirm_are_rejected() {
        let mut t = Text::default();
        let (id, moved_id) = (div_id(&mut t, 0x390), div_id(&mut t, 0x398));
        let (style, moved_style) = (div_style(&mut t, 0x410), div_style(&mut t, 0x418));
        let default = interactivity_default(&mut t);
        let img = t.image(Arch::X64);
        let steps = func_decode::decode_func_at(&img, default);
        let confirmed = |offsets| confirmed_by_default(&img, &steps, ALLOC, offsets);
        assert!(confirmed((0x390, 0x410)));
        assert!(!confirmed((0x3a0, 0x410)), "element_id is never written");
        assert!(!confirmed((0x398, 0x410)), "element_id is not None");
        assert!(!confirmed((0x60, 0x410)), "a None in the boxed style");
        assert!(!confirmed((0x390, 0x418)), "base_style is not the Box");
        assert!(!confirmed((0x390, 0x4d8)), "rax is no longer the Box");
        assert_eq!(
            interactivity_offsets(&img, &steps, ALLOC, moved_id, style),
            None
        );
        assert_eq!(
            interactivity_offsets(&img, &steps, ALLOC, id, moved_style),
            None
        );
    }

    #[test]
    fn the_box_is_followed_until_rax_is_replaced_or_the_path_ends() {
        let ends: [(&str, &[u8]); 5] = [
            ("movabs rax, 2", &[0x48, 0xb8, 2, 0, 0, 0, 0, 0, 0, 0]),
            ("mov rax, [rsi + 0x8]", &[0x48, 0x8b, 0x46, 0x08]),
            ("call +0", &[0xe8, 0, 0, 0, 0]),
            ("ret", &[0xc3]),
            ("jmp +0", &[0xeb, 0x00]),
        ];
        let mut t = Text::default();
        let vas: Vec<u64> = ends
            .iter()
            .map(|(_, end)| boxed_then(&mut t, end))
            .collect();
        let twice = boxed_then(&mut t, &[]);
        let img = t.image(Arch::X64);
        let boxed = |va| boxed_field(&img, &func_decode::decode_func_at(&img, va), ALLOC);
        for ((end, _), va) in ends.iter().zip(vas) {
            assert_eq!(boxed(va), Some((6, 0x410)), "{end}");
        }
        assert_eq!(boxed(twice), None, "stored into two fields");
    }
}

mod arm64 {
    use super::*;

    const RET: u32 = 0xd65f_03c0;

    /// `Div::id`: frame setup, a constant too large and one too small for a field, then
    /// `&interactivity.element_id` and the address of a later field.
    fn div_id(t: &mut Text, element_id: u32) -> u64 {
        let va = t.func();
        t.arm64(&[0x9105_43fd, 0x9140_0449]) // add x29, sp, #0x150; add x9, x2, #0x1, lsl #12
            .arm64_bl(OTHER) // Div::interactivity
            .arm64(&[
                0x9100_8009,                      // add x9, x0, #0x20
                0x9100_0015 | (element_id << 10), // add x21, x0, #element_id
                0x910e_8016,                      // add x22, x0, #0x3a0
                RET,
            ]);
        va
    }

    /// `Div::style`: the `Box` of the base style is read between loads that are not it.
    fn div_style(t: &mut Text, style: u32) -> u64 {
        let va = t.func();
        t.arm64(&[
            0xf940_0008,                       // ldr x8, [x0]
            0xf940_8408,                       // ldr x8, [x0, #0x108]
            0xf940_0100 | ((style / 8) << 10), // ldr x0, [x8, #style]
            0xf940_0509,                       // ldr x9, [x8, #0x8]
            0x3950_6109,                       // ldrb w9, [x8, #0x418]
            0xf942_1bea,                       // ldr x10, [sp, #0x430]
            0xf944_810b,                       // ldr x11, [x8, #0x900]
            RET,
            0xf942_8100, // ldr x0, [x8, #0x500]
            RET,
        ]);
        va
    }

    /// `Interactivity::default` as the macOS build has it: `x19` is the new `Interactivity`, `x0`
    /// the `Box` of its base style until `x0` is reused, `w20` keeps `0xff` across calls.
    fn interactivity_default(t: &mut Text) -> u64 {
        let va = t.func();
        t.arm64(&[
            0xaa00_03f3, // mov x19, x0
            0x5280_1ff4, // mov w20, #0xff
            0x5280_1fe8, // mov w8, #0xff
        ])
        .arm64_bl(OTHER)
        .arm64(&[0x5280_5000, 0x5280_0101]) // mov w0, #0x280; mov w1, #0x8
        .arm64_bl(ALLOC)
        .arm64(&[
            0xb400_0100, // cbz x0, fail
            0x3901_8014, // strb w20, [x0, #0x60]
            0x390e_4274, // strb w20, [x19, #0x390]
            0x390e_6268, // strb w8, [x19, #0x398]
            0xf902_0a60, // str x0, [x19, #0x410]
            0xd280_0040, // mov x0, #0x2
            0xf902_6e60, // str x0, [x19, #0x4d8]
            RET,
        ])
        .arm64_bl(OTHER); // fail: handle_alloc_error
        va
    }

    #[test]
    fn element_id_is_the_first_field_address_div_id_forms() {
        let mut t = Text::default();
        let id = div_id(&mut t, 0x390);
        assert_eq!(element_id_off(&t.image(Arch::Arm64), id), Some(0x390));
    }

    #[test]
    fn style_is_the_last_field_load_before_ret() {
        let mut t = Text::default();
        let style = div_style(&mut t, 0x410);
        assert_eq!(last_load_offset(&t.image(Arch::Arm64), style), Some(0x410));
    }

    #[test]
    fn interactivity_default_confirms_both_offsets() {
        let mut t = Text::default();
        let (id, style) = (div_id(&mut t, 0x390), div_style(&mut t, 0x410));
        let default = interactivity_default(&mut t);
        let img = t.image(Arch::Arm64);
        let steps = func_decode::decode_func_at(&img, default);
        assert_eq!(
            interactivity_offsets(&img, &steps, ALLOC, id, style),
            Some((0x390, 0x410))
        );
    }

    #[test]
    fn offsets_interactivity_default_does_not_confirm_are_rejected() {
        let mut t = Text::default();
        let (id, moved_id) = (div_id(&mut t, 0x390), div_id(&mut t, 0x398));
        let (style, moved_style) = (div_style(&mut t, 0x410), div_style(&mut t, 0x418));
        let default = interactivity_default(&mut t);
        let img = t.image(Arch::Arm64);
        let steps = func_decode::decode_func_at(&img, default);
        let confirmed = |offsets| confirmed_by_default(&img, &steps, ALLOC, offsets);
        assert!(confirmed((0x390, 0x410)));
        assert!(!confirmed((0x398, 0x410)), "w8 is unknown after the calls");
        assert!(!confirmed((0x60, 0x410)), "a None in the boxed style");
        assert!(!confirmed((0x390, 0x4d8)), "x0 is no longer the Box");
        assert_eq!(
            interactivity_offsets(&img, &steps, ALLOC, moved_id, style),
            None
        );
        assert_eq!(
            interactivity_offsets(&img, &steps, ALLOC, id, moved_style),
            None
        );
    }
}

mod text_model {
    use super::*;

    fn stored(offsets: &'static [i64]) -> impl Fn(i64, u8) -> bool {
        move |offset, _| offsets.contains(&offset)
    }

    #[test]
    fn runs_pointer_follows_the_capacity_of_either_layout() {
        let before = stored(&[0xd0, 0xd8, 0xe0, 0xf8, 0x100]);
        let after = stored(&[0xc8, 0xd0, 0xd8, 0xf0, 0xf8, 0x100]);
        assert_eq!(runs_ptr_off(before), Some(0xd8));
        assert_eq!(runs_ptr_off(after), Some(0xd0));
    }

    #[test]
    fn runs_pointer_needs_the_whole_model_layout() {
        assert_eq!(runs_ptr_off(stored(&[0xd0, 0xd8, 0xe0])), None);
        assert_eq!(runs_ptr_off(stored(&[0xd0, 0xd8, 0xf8])), None);
        assert_eq!(runs_ptr_off(stored(&[])), None);
    }

    #[test]
    fn runs_pointer_is_rejected_when_two_layouts_fit() {
        let both = stored(&[0xc8, 0xd0, 0xd8, 0xe0, 0xf0, 0xf8]);
        assert_eq!(runs_ptr_off(both), None);
    }
}
