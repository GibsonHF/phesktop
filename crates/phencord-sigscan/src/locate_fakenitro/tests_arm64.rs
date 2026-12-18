//! Synthetic arm64 code for the `EditMessage` locator (`edit_message_poll_rva`,
//! `json_str_to_value_rva`), shaped like the macOS client's machine-outlined code.

use super::*;
use crate::image::{BinaryFormat, PointerMode, Section};

const TEXT: u64 = 0x1_0000_1000;
const RODATA: u64 = 0x1_0010_0000;
const URL: u64 = RODATA;
const MENTIONS: u64 = RODATA + 0x40;
const CONTENT: u64 = RODATA + 0x80;

const RET: u32 = 0xd65f_03c0;
const NOP: u32 = 0xd503_201f;

fn adrp(rd: u32, pc: u64, target: u64) -> u32 {
    let pages = ((target & !0xfff) as i64 - (pc & !0xfff) as i64) >> 12;
    let imm = (pages as u32) & 0x1f_ffff;
    0x9000_0000 | ((imm & 3) << 29) | ((imm >> 2) << 5) | rd
}

fn add_lo12(rd: u32, rn: u32, target: u64) -> u32 {
    0x9100_0000 | (((target & 0xfff) as u32) << 10) | (rn << 5) | rd
}

fn branch(op: u32, pc: u64, target: u64) -> u32 {
    op | ((((target as i64 - pc as i64) >> 2) as u32) & 0x03ff_ffff)
}

fn bl(pc: u64, target: u64) -> u32 {
    branch(0x9400_0000, pc, target)
}

fn b(pc: u64, target: u64) -> u32 {
    branch(0x1400_0000, pc, target)
}

/// `.text` filled with `nop`, plus the function starts (and ends) of every placed function.
struct Code {
    text: Vec<u8>,
    starts: Vec<u64>,
}

impl Code {
    fn new() -> Self {
        Self {
            text: NOP.to_le_bytes().repeat(0x100),
            starts: Vec::new(),
        }
    }

    fn put(&mut self, off: u64, words: &[u32]) {
        self.starts.push(TEXT + off);
        self.starts.push(TEXT + off + 4 * words.len() as u64);
        for (i, w) in words.iter().enumerate() {
            let at = off as usize + i * 4;
            self.text[at..at + 4].copy_from_slice(&w.to_le_bytes());
        }
    }

    /// `adrp rd, target; add rd, rd, #lo12(target)` placed at `TEXT + off`.
    fn load(off: u64, rd: u32, target: u64) -> [u32; 2] {
        [adrp(rd, TEXT + off, target), add_lo12(rd, rd, target)]
    }
}

fn rodata() -> Vec<u8> {
    let mut data = vec![0u8; 0x100];
    let url = b"\n/channels/\xc0\n/messages/\xc0\x00";
    data[..url.len()].copy_from_slice(url);
    data[0x40..0x50].copy_from_slice(b"allowed_mentions");
    data[0x80..0x87].copy_from_slice(b"content");
    data
}

fn image<'a>(
    arch: Arch,
    text: &'a [u8],
    rodata: &'a [u8],
    mut starts: Vec<u64>,
) -> BinaryImage<'a> {
    starts.sort_unstable();
    starts.dedup();
    BinaryImage {
        format: BinaryFormat::MachO,
        arch,
        base_va: 0x1_0000_0000,
        slide: 0,
        text: Section {
            name: "__text".to_owned(),
            va: TEXT,
            bytes: text,
            executable: true,
        },
        rodata: vec![Section {
            name: "__cstring".to_owned(),
            va: RODATA,
            bytes: rodata,
            executable: false,
        }],
        data: Vec::new(),
        function_starts: starts,
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    }
}

fn scan(img: &BinaryImage<'_>) -> FakeNitroSigs {
    let url: HashSet<u64> = img
        .find_bytes_in_rodata(b"\n/channels/\xc0\n/messages/\xc0\x00")
        .into_iter()
        .collect();
    let mentions: HashSet<u64> = img
        .find_bytes_in_rodata(b"allowed_mentions")
        .into_iter()
        .collect();
    let targets: HashSet<u64> = url.union(&mentions).copied().collect();
    let refs = crate::locate::find_code_refs(img, &targets);
    let none = HashSet::new();
    let no_fields = MessageFieldAnchors::default();
    locate_fakenitro_from_refs(
        img, &none, &none, &none, &none, &none, &none, &url, &mentions, &none, &no_fields, &none,
        &none, &refs,
    )
    .expect("edit targets located")
}

/// `ldp x9, x1, [x0]; mov x0, x9; b target` (`&String` -> `(ptr, len)` thunk).
fn thunk(code: &mut Code, off: u64, target: u64) {
    code.put(off, &[0xa940_0409, 0xaa09_03e0, b(TEXT + off + 8, target)]);
}

/// `json_str_to_value`: copies into `sret + 8`, then writes the `Value::String` tag at `sret`.
fn json_str_to_value(code: &mut Code, off: u64) {
    code.put(
        off,
        &[
            0xa9be_4ff4,
            0xaa08_03f3,
            0xb241_0be8,
            0xf900_0268,
            0xa8c2_4ff4,
            RET,
            NOP,
            NOP,
        ],
    );
}

/// Replay-like function at `TEXT + 0x1c0` that references both anchors itself and serializes
/// `"content"` (`mov w9, #0x6f63`) through `thunk` at `+0x1e0` -> `json_str_to_value` at `+0x200`.
fn replay(code: &mut Code) {
    let [m0, m1] = Code::load(0x1c0, 1, MENTIONS);
    let [u0, u1] = Code::load(0x1c8, 0, URL);
    code.put(
        0x1c0,
        &[
            m0,
            m1,
            u0,
            u1,
            0x528d_ec69,
            bl(TEXT + 0x1d4, TEXT + 0x1e0),
            RET,
            NOP,
        ],
    );
    thunk(code, 0x1e0, TEXT + 0x200);
    json_str_to_value(code, 0x200);
}

#[test]
fn arm64_edit_url_loaded_by_outlined_snippet_counts_for_the_caller() {
    let mut code = Code::new();
    // Ordinary edit poll at +0x000: loads "allowed_mentions" itself, the route through the
    // outlined snippet at +0x040, then "content" -> `String::from` (+0x060) -> thunk (+0x0a0).
    let [m0, m1] = Code::load(0x00, 1, MENTIONS);
    let [c0, c1] = Code::load(0x0c, 0, CONTENT);
    code.put(
        0x00,
        &[
            m0,
            m1,
            bl(TEXT + 0x08, TEXT + 0x40),
            c0,
            c1,
            bl(TEXT + 0x14, TEXT + 0x60),
            bl(TEXT + 0x18, TEXT + 0xa0),
            RET,
        ],
    );
    let [s0, s1] = Code::load(0x40, 0, URL);
    code.put(0x40, &[s0, s1, RET]);
    // `String::from(&str)`: 0x20 bytes, no `Value` tag.
    code.put(
        0x60,
        &[
            0xa9bf_7bfd,
            0x9100_03fd,
            NOP,
            NOP,
            NOP,
            0xa8c1_7bfd,
            RET,
            NOP,
        ],
    );
    thunk(&mut code, 0xa0, TEXT + 0xc0);
    json_str_to_value(&mut code, 0xc0);
    replay(&mut code);

    let ro = rodata();
    let img = image(Arch::Arm64, &code.text, &ro, code.starts.clone());
    let sigs = scan(&img);
    assert_eq!(sigs.edit_message_poll_rva, Some(0x1000));
    assert_eq!(sigs.json_str_to_value_rva, Some(0x10c0));
}

#[test]
fn arm64_edit_url_outside_a_called_address_snippet_stays_with_its_function() {
    let mut code = Code::new();
    // +0x000 `bl` to a helper that also stores the address (not a pure address snippet).
    let [m0, m1] = Code::load(0x00, 1, MENTIONS);
    code.put(0x00, &[m0, m1, bl(TEXT + 0x08, TEXT + 0x80), RET]);
    // +0x020 tail-jumps (`b`, like a branch island) to a pure address snippet.
    let [m0, m1] = Code::load(0x20, 1, MENTIONS);
    code.put(0x20, &[m0, m1, b(TEXT + 0x28, TEXT + 0xa0)]);
    // +0x040 `bl` to a constant-only helper longer than 0x20 bytes.
    let [m0, m1] = Code::load(0x40, 1, MENTIONS);
    code.put(0x40, &[m0, m1, bl(TEXT + 0x48, TEXT + 0xc0), RET]);

    let [s0, s1] = Code::load(0x80, 0, URL);
    code.put(0x80, &[s0, s1, 0xf900_0020, RET]); // str x0, [x1]
    let [s0, s1] = Code::load(0xa0, 0, URL);
    code.put(0xa0, &[s0, s1, RET]);
    let [s0, s1] = Code::load(0xc0, 0, URL);
    let movz_w1 = 0x5280_0001;
    code.put(
        0xc0,
        &[
            s0, s1, movz_w1, movz_w1, movz_w1, movz_w1, movz_w1, movz_w1, RET,
        ],
    );
    replay(&mut code);

    let ro = rodata();
    let img = image(Arch::Arm64, &code.text, &ro, code.starts.clone());
    let sigs = scan(&img);
    assert_eq!(sigs.edit_message_poll_rva, Some(0x11c0));
    assert_eq!(sigs.json_str_to_value_rva, Some(0x1200));
}

#[test]
fn address_snippet_is_arm64_code_that_only_loads_an_address_and_returns() {
    let ro = rodata();
    let snippet = |words: &[u32], arch: Arch| {
        let mut code = Code::new();
        code.put(0x00, words);
        let img = image(arch, &code.text, &ro, code.starts.clone());
        messages::is_addr_snippet(&img, &(TEXT..TEXT + 4 * words.len() as u64))
    };
    let [s0, s1] = Code::load(0x00, 0, URL);
    assert!(snippet(&[s0, s1, RET], Arch::Arm64));
    assert!(!snippet(&[s0, s1, RET], Arch::X64));
    assert!(!snippet(&[0x5280_0001, RET], Arch::Arm64));
    assert!(!snippet(
        &[s0, s1, b(TEXT + 0x08, TEXT + 0x40)],
        Arch::Arm64
    ));
}
