//! x64 unit tests for the `mark_guilds_read` future layout proof (flat vs guard-wrapped).

use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};

use super::ops_layout::{guild_future_layout, FutureLayout};

const BASE: u64 = 0x1_4000_0000;
const TEXT_VA: u64 = BASE + 0x1000;

struct Fixture {
    text: Vec<u8>,
    starts: Vec<u64>,
}

impl Fixture {
    fn new() -> Self {
        Self { text: Vec::new(), starts: Vec::new() }
    }

    fn add(&mut self, body: &[u8], size: usize) -> u64 {
        let va = TEXT_VA + self.text.len() as u64;
        self.starts.push(va);
        self.text.extend_from_slice(body);
        self.text.resize(self.text.len() + size - body.len(), 0xcc);
        va
    }

    fn call(&self, at: u64, target: u64) -> Vec<u8> {
        let rel = (target as i64 - (at + 5) as i64) as i32;
        let mut code = vec![0xe8];
        code.extend_from_slice(&rel.to_le_bytes());
        code
    }

    fn image(&self) -> BinaryImage<'_> {
        BinaryImage {
            format: BinaryFormat::Pe,
            arch: Arch::X64,
            base_va: BASE,
            slide: 0,
            text: Section { name: ".text".to_owned(), va: TEXT_VA, bytes: &self.text, executable: true },
            rodata: Vec::new(),
            data: Vec::new(),
            function_starts: self.starts.clone(),
            pointer_mode: PointerMode::Direct,
            relocs: Vec::new(),
        }
    }
}

fn wrapper_body(f: &Fixture, guard: u64, at: u64, words: u8, state_disp: u32) -> Vec<u8> {
    let mut body = f.call(at, guard);
    body.extend_from_slice(&[0xb9, words, 0, 0, 0, 0xf3, 0x48, 0xa5, 0x41, 0xc6, 0x86]);
    body.extend_from_slice(&state_disp.to_le_bytes());
    body.extend_from_slice(&[0x00, 0xc3]);
    body
}

fn wrapped_caller(f: &mut Fixture, guard: u64, wrap_state: u32) -> (u64, u64) {
    let wrap_at = TEXT_VA + f.text.len() as u64;
    let wrap = f.add(&wrapper_body(f, guard, wrap_at, 0x10, wrap_state), 0x40);
    let spawn = f.add(&[0xc3], 0x20);
    let caller_at = TEXT_VA + f.text.len() as u64;
    let mut body = vec![0x48, 0x89, 0x4a, 0x18, 0x48, 0x89, 0x42, 0x08, 0x48, 0x89, 0x6a, 0x10];
    body.extend_from_slice(&[0xc6, 0x42, 0x78, 0x00]);
    body.extend_from_slice(&f.call(caller_at + body.len() as u64, wrap));
    body.extend_from_slice(&f.call(caller_at + body.len() as u64, spawn));
    body.push(0xc3);
    f.add(&body, 0x80);
    (wrap, spawn)
}

#[test]
fn wrapped_guild_future_resolves_wrapper_and_inner_size() {
    let mut f = Fixture::new();
    let guard = f.add(&[0xc3], 0x20);
    let (wrap, spawn) = wrapped_caller(&mut f, guard, 0x110);
    let img = f.image();
    assert_eq!(
        guild_future_layout(&img, spawn, 0x118),
        Some(FutureLayout::Wrapped { wrap_va: wrap, inner_size: 0x80 })
    );
}

#[test]
fn wrapped_guild_future_is_rejected_when_the_wrapper_does_not_match_the_outer_size() {
    let mut f = Fixture::new();
    let guard = f.add(&[0xc3], 0x20);
    let (_, spawn) = wrapped_caller(&mut f, guard, 0x108);
    let img = f.image();
    assert_eq!(guild_future_layout(&img, spawn, 0x118), None);
}

#[test]
fn flat_guild_future_is_recognised_when_the_state_byte_ends_the_future() {
    let mut f = Fixture::new();
    let spawn = f.add(&[0xc3], 0x20);
    let caller_at = TEXT_VA + f.text.len() as u64;
    let mut body = vec![0x49, 0x89, 0x48, 0x18, 0x49, 0x89, 0x40, 0x08, 0x4d, 0x89, 0x68, 0x10];
    body.extend_from_slice(&[0x41, 0xc6, 0x40, 0x40, 0x00]);
    body.extend_from_slice(&f.call(caller_at + body.len() as u64, spawn));
    body.push(0xc3);
    f.add(&body, 0x80);
    let img = f.image();
    assert_eq!(guild_future_layout(&img, spawn, 0x48), Some(FutureLayout::Flat));
    assert_eq!(guild_future_layout(&img, spawn, 0x118), None);
}
