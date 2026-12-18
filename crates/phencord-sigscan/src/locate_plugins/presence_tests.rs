//! Presence loop locator on small hand-assembled images (Win64 and macOS arm64 calling conventions).

use std::collections::BTreeSet;

use super::presence::{locate_presence_loop, PresenceLoopSigs};
use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};

const TEXT: u64 = 0x1000;
const DATA: u64 = 0x3000;
const FN_SIZE: u64 = 0x40;
const NOTE: u64 = TEXT;
const IDLE_POLL: u64 = TEXT + FN_SIZE;
const PUBLISH: u64 = TEXT + 2 * FN_SIZE;
const DEFERRED_POLL: u64 = TEXT + 3 * FN_SIZE;
const EXTRA: u64 = TEXT + 4 * FN_SIZE;
const IDLE_VTABLE: u64 = DATA;
const DEFERRED_VTABLE: u64 = DATA + 0x20;

#[derive(Clone, Copy, PartialEq)]
enum Break {
    Nothing,
    SecondIdleSpawn,
    SecondPublisher,
    NoteDropsClient,
    NoteDropsResultPointer,
    PublishDropsForce,
    PublishDropsFlag,
    DeferredDoesNotPublish,
    IdleWithoutSelect,
    NoThreshold,
    SecondThreshold,
    ThresholdOutOfRange,
}

const STOCK_MS: u64 = 600_000;

/// What one fake function does, in order.
#[derive(Clone, Copy)]
enum Do {
    SaveResultPtr,
    SaveNoteClient,
    SavePublishOut,
    SavePublishClient,
    StoreForce,
    StoreFlag,
    SpawnWith(u64),
    Call(u64),
    SetThreshold(u64),
}

fn x64(ops: &[Do], mut va: u64) -> Vec<u8> {
    let mut out = Vec::new();
    for op in ops {
        let rel = |target: u64, len: u64| (target.wrapping_sub(va + len) as u32).to_le_bytes();
        let insn: Vec<u8> = match *op {
            Do::SaveResultPtr | Do::SavePublishOut => vec![0x48, 0x89, 0xce], // mov rsi, rcx
            Do::SaveNoteClient | Do::SavePublishClient => vec![0x48, 0x89, 0xd7], // mov rdi, rdx
            Do::StoreForce => vec![0x44, 0x88, 0x45, 0x4d],                   // mov [rbp+0x4d], r8b
            Do::StoreFlag => vec![0x44, 0x88, 0x4d, 0x4e],                    // mov [rbp+0x4e], r9b
            Do::SpawnWith(vtable) => [&[0x48, 0x8d, 0x05][..], &rel(vtable, 7)].concat(), // lea rax
            Do::Call(target) => [&[0xe8][..], &rel(target, 5)].concat(),
            // mov qword ptr [rbp-0x30], imm32
            Do::SetThreshold(ms) => {
                [&[0x48, 0xc7, 0x45, 0xd0][..], &(ms as u32).to_le_bytes()].concat()
            }
        };
        va += insn.len() as u64;
        out.extend(insn);
    }
    out.push(0xc3);
    out
}

fn arm64(ops: &[Do], mut va: u64) -> Vec<u8> {
    let mut out = Vec::new();
    for op in ops {
        let words: Vec<u32> = match *op {
            Do::SaveResultPtr => vec![0xaa08_03f3],     // mov x19, x8
            Do::SaveNoteClient => vec![0xaa00_03f4],    // mov x20, x0
            Do::SavePublishOut => vec![0xaa00_03f3],    // mov x19, x0
            Do::SavePublishClient => vec![0xaa01_03f4], // mov x20, x1
            Do::StoreForce => vec![0x3900_1be2],        // strb w2, [sp, #6]
            Do::StoreFlag => vec![0x3900_1fe3],         // strb w3, [sp, #7]
            Do::SpawnWith(vtable) => {
                let pages = ((vtable >> 12) - (va >> 12)) as u32;
                vec![
                    0x9000_0001 | (pages & 3) << 29 | (pages >> 2) << 5, // adrp x1, vtable
                    0x9100_0021 | ((vtable & 0xfff) as u32) << 10,       // add x1, x1, #off
                ]
            }
            Do::Call(target) => {
                vec![0x9400_0000 | ((target.wrapping_sub(va) >> 2) as u32 & 0x03ff_ffff)]
            }
            Do::SetThreshold(ms) => vec![
                0x5280_0009 | ((ms & 0xffff) as u32) << 5, // movz w9, #lo
                0x72a0_0009 | (((ms >> 16) & 0xffff) as u32) << 5, // movk w9, #hi, lsl #16
                0xf900_1fe9,                               // str x9, [sp, #0x38]
            ],
        };
        va += words.len() as u64 * 4;
        out.extend(words.iter().flat_map(|w| w.to_le_bytes()));
    }
    out.extend(0xd65f_03c0u32.to_le_bytes());
    out
}

fn locate(arch: Arch, broken: Break) -> PresenceLoopSigs {
    let keep = |op: Do, dropped_by: Break| (broken != dropped_by).then_some(op);
    let threshold = match broken {
        Break::ThresholdOutOfRange => 30_000,
        _ => STOCK_MS,
    };
    let note: Vec<Do> = [
        keep(Do::SaveNoteClient, Break::NoteDropsClient),
        keep(Do::SaveResultPtr, Break::NoteDropsResultPointer),
        Some(Do::Call(EXTRA)),
        keep(Do::SetThreshold(threshold), Break::NoThreshold),
        (broken == Break::SecondThreshold).then_some(Do::SetThreshold(STOCK_MS * 2)),
        Some(Do::SpawnWith(IDLE_VTABLE)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let publish: Vec<Do> = [
        Some(Do::SavePublishClient),
        Some(Do::SavePublishOut),
        keep(Do::StoreForce, Break::PublishDropsForce),
        keep(Do::StoreFlag, Break::PublishDropsFlag),
        Some(Do::Call(EXTRA)),
        Some(Do::SpawnWith(DEFERRED_VTABLE)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let deferred = match broken {
        Break::DeferredDoesNotPublish => vec![Do::Call(EXTRA)],
        Break::SecondPublisher => vec![Do::Call(PUBLISH), Do::Call(EXTRA)],
        _ => vec![Do::Call(PUBLISH)],
    };
    let extra = match broken {
        Break::SecondIdleSpawn => vec![Do::SpawnWith(IDLE_VTABLE)],
        Break::SecondPublisher => vec![Do::SpawnWith(DEFERRED_VTABLE)],
        _ => Vec::new(),
    };

    let mut text = Vec::new();
    for (ops, start) in [
        (note, NOTE),
        (Vec::new(), IDLE_POLL),
        (publish, PUBLISH),
        (deferred, DEFERRED_POLL),
        (extra, EXTRA),
    ] {
        let code = match arch {
            Arch::X64 => x64(&ops, start),
            Arch::Arm64 => arm64(&ops, start),
        };
        assert!(code.len() as u64 <= FN_SIZE);
        text.extend(&code);
        text.resize((start + FN_SIZE - TEXT) as usize, 0);
    }
    let data: Vec<u8> = [0, 0x28, 8, IDLE_POLL, 0, 0x98, 8, DEFERRED_POLL]
        .iter()
        .flat_map(|v: &u64| v.to_le_bytes())
        .collect();
    let section = |name: &str, va, bytes, executable| Section {
        name: name.to_owned(),
        va,
        bytes,
        executable,
    };
    let starts = [NOTE, IDLE_POLL, PUBLISH, DEFERRED_POLL, EXTRA];
    let img = BinaryImage {
        format: match arch {
            Arch::X64 => BinaryFormat::Pe,
            Arch::Arm64 => BinaryFormat::MachO,
        },
        arch,
        base_va: TEXT,
        slide: 0,
        text: section(".text", TEXT, &text, true),
        rodata: Vec::new(),
        data: vec![section(".rdata", DATA, &data, false)],
        function_starts: starts.to_vec(),
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    };
    let presence: BTreeSet<(u64, u64)> = starts.iter().map(|&s| (s, s + FN_SIZE)).collect();
    let select = match broken {
        Break::IdleWithoutSelect => BTreeSet::new(),
        _ => BTreeSet::from([(IDLE_POLL, IDLE_POLL + FN_SIZE)]),
    };
    locate_presence_loop(&img, &presence, &select)
}

fn check(arch: Arch) {
    let (idle, note, publish) = (
        Some(IDLE_POLL - TEXT),
        Some(NOTE - TEXT),
        Some(PUBLISH - TEXT),
    );
    let found = |idle_task_poll_rva, note_activity_rva: Option<u64>, presence_publish_rva| {
        PresenceLoopSigs {
            idle_task_poll_rva,
            idle_threshold_ms: note_activity_rva.map(|_| STOCK_MS),
            note_activity_rva,
            presence_publish_rva,
        }
    };
    let without_threshold = PresenceLoopSigs {
        idle_threshold_ms: None,
        ..found(idle, note, publish)
    };
    for (broken, expected) in [
        (Break::Nothing, found(idle, note, publish)),
        (Break::SecondIdleSpawn, found(idle, None, publish)),
        (Break::SecondPublisher, found(idle, note, None)),
        (Break::NoteDropsClient, found(idle, None, publish)),
        (Break::NoteDropsResultPointer, found(idle, None, publish)),
        (Break::PublishDropsForce, found(idle, note, None)),
        (Break::PublishDropsFlag, found(idle, note, None)),
        (Break::DeferredDoesNotPublish, found(idle, note, None)),
        (Break::IdleWithoutSelect, found(None, None, publish)),
        (Break::NoThreshold, without_threshold.clone()),
        (Break::SecondThreshold, without_threshold.clone()),
        (Break::ThresholdOutOfRange, without_threshold.clone()),
    ] {
        assert_eq!(locate(arch, broken), expected, "variant {}", broken as u8);
    }
}

#[test]
fn arm64_presence_loop_is_found_once_or_not_at_all() {
    check(Arch::Arm64);
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
#[test]
fn x64_presence_loop_is_found_once_or_not_at_all() {
    check(Arch::X64);
}
