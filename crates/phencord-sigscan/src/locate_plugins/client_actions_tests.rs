//! Synthetic AArch64 and x86-64 programs shaped like the client functions of `client_actions`.

use std::collections::HashSet;

use super::client_actions::{takes_only_app, ClientActionAnchors, ClientActionSigs};
use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};
use crate::locate::find_code_refs;

const TEXT_VA: u64 = 0x10_0000;
const RODATA_VA: u64 = 0x20_0000;
const DATA_VA: u64 = 0x30_0000;

#[derive(Clone, Copy)]
enum Op {
    Call(&'static str),
    /// Takes the address of a string.
    Text(&'static str),
    /// Takes the address of a panic `Location` in a source file.
    Source(&'static str),
    /// `field: f32` at `+0x28` of a structure.
    StoreF32,
    /// The same store into the stack frame of the function.
    StoreF32OnStack,
    /// 64-bit discriminant at `+0` of a structure.
    StoreTag,
    Pad(usize),
}

type Program = Vec<(&'static str, Vec<Op>)>;

fn archs() -> Vec<Arch> {
    if cfg!(any(target_arch = "x86_64", feature = "all-targets")) {
        vec![Arch::Arm64, Arch::X64]
    } else {
        vec![Arch::Arm64]
    }
}

fn encode(arch: Arch, op: Op, pc: u64, target: u64) -> Vec<u8> {
    let words = |w: &[u32]| w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
    let rel32 = |len: u64| ((target as i64 - (pc + len) as i64) as i32).to_le_bytes();
    match (arch, op) {
        (Arch::Arm64, Op::Call(_)) => {
            words(&[0x9400_0000 | (((target as i64 - pc as i64) >> 2) as u32 & 0x03ff_ffff)])
        }
        (Arch::Arm64, Op::Text(_) | Op::Source(_)) => {
            let pages = ((target >> 12) as i64 - (pc >> 12) as i64) as u32;
            words(&[
                0x9000_0000 | ((pages & 3) << 29) | (((pages >> 2) & 0x7_ffff) << 5),
                0x9100_0000 | (((target & 0xfff) as u32) << 10),
            ])
        }
        (Arch::Arm64, Op::StoreF32) => words(&[0xbd00_2a60]), // str s0, [x19, #0x28]
        (Arch::Arm64, Op::StoreF32OnStack) => words(&[0xbd00_2be0]), // str s0, [sp, #0x28]
        (Arch::Arm64, Op::StoreTag) => words(&[0xf900_0268]), // str x8, [x19]
        (Arch::Arm64, Op::Pad(n)) => words(&vec![0xd503_201f; n / 4]),
        (Arch::X64, Op::Call(_)) => [&[0xe8][..], &rel32(5)].concat(),
        (Arch::X64, Op::Text(_) | Op::Source(_)) => [&[0x48, 0x8d, 0x0d][..], &rel32(7)].concat(),
        (Arch::X64, Op::StoreF32) => vec![0xf3, 0x0f, 0x11, 0x46, 0x28], // movss [rsi+0x28], xmm0
        (Arch::X64, Op::StoreF32OnStack) => vec![0xf3, 0x0f, 0x11, 0x44, 0x24, 0x28],
        (Arch::X64, Op::StoreTag) => vec![0x48, 0x89, 0x06], // mov [rsi], rax
        (Arch::X64, Op::Pad(n)) => vec![0x90; n],
    }
}

fn ret(arch: Arch) -> &'static [u8] {
    match arch {
        Arch::Arm64 => &[0xc0, 0x03, 0x5f, 0xd6],
        Arch::X64 => &[0xc3],
    }
}

/// Assembles `program`, runs the locators and returns them with a name lookup for the results.
fn scan(arch: Arch, program: &Program) -> (ClientActionSigs, impl Fn(&str) -> Option<u64>) {
    let format = match arch {
        Arch::Arm64 => BinaryFormat::MachO,
        Arch::X64 => BinaryFormat::Pe,
    };
    scan_as(format, arch, program)
}

fn scan_as(
    format: BinaryFormat,
    arch: Arch,
    program: &Program,
) -> (ClientActionSigs, impl Fn(&str) -> Option<u64>) {
    let mut starts = Vec::new();
    let mut va = TEXT_VA;
    for (_, ops) in program {
        starts.push(va);
        va += ops
            .iter()
            .map(|op| encode(arch, *op, va, va).len() as u64)
            .sum::<u64>();
        va += ret(arch).len() as u64;
    }
    let names: Vec<&'static str> = program.iter().map(|(name, _)| *name).collect();
    let lookup_starts = starts.clone();
    let lookup = move |name: &str| {
        let idx = names.iter().position(|n| *n == name)?;
        Some(lookup_starts[idx])
    };

    let separator = if format == BinaryFormat::Pe {
        "\\"
    } else {
        "/"
    };
    let (mut text, mut rodata, mut data) = (Vec::new(), Vec::new(), Vec::new());
    for (_, ops) in program {
        for op in ops {
            let pc = TEXT_VA + text.len() as u64;
            let target = match op {
                Op::Call(name) => lookup(name).expect("unknown callee"),
                Op::Text(s) => {
                    let va = RODATA_VA + rodata.len() as u64;
                    rodata.extend_from_slice(s.as_bytes());
                    rodata.push(b'|');
                    va
                }
                Op::Source(path) => {
                    let path = path.replace('/', separator);
                    let slot = DATA_VA + data.len() as u64;
                    data.extend_from_slice(&(RODATA_VA + rodata.len() as u64).to_le_bytes());
                    data.extend_from_slice(&(path.len() as u64).to_le_bytes());
                    data.extend_from_slice(&[7, 0, 0, 0, 9, 0, 0, 0]); // line 7, column 9
                    rodata.extend_from_slice(path.as_bytes());
                    slot
                }
                _ => pc,
            };
            text.extend(encode(arch, *op, pc, target));
        }
        text.extend_from_slice(ret(arch));
    }
    let section = |name: &str, va: u64, bytes, executable| Section {
        name: name.to_owned(),
        va,
        bytes,
        executable,
    };
    let img = BinaryImage {
        format,
        arch,
        base_va: 0,
        slide: 0,
        text: section("text", TEXT_VA, &text, true),
        rodata: vec![section("rodata", RODATA_VA, &rodata, false)],
        data: vec![section("data", DATA_VA, &data, false)],
        function_starts: starts,
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    };
    let anchors = ClientActionAnchors::collect(&img);
    let mut targets = HashSet::new();
    anchors.extend_targets(&mut targets);
    let refs = find_code_refs(&img, &targets);
    (anchors.locate(&img, &refs), lookup)
}

/// The call relations of the real client, reduced to what the locators look at.
fn client() -> Program {
    use Op::*;
    let source = "crates/client/src/ops/notifications.rs";
    let nav = "desktop/app/src/nav/nav_core.rs";
    vec![
        ("helper", vec![Pad(0x40)]),
        (
            "sound_picker",
            vec![Text("message1"), Text("message3"), Pad(0x100)],
        ),
        (
            "sound_settings",
            vec![Text("message1"), Text("message3"), Pad(0x500)],
        ),
        ("sound_wrapper", vec![Pad(0x20), Call("sound_picker")]),
        (
            "message_alert",
            vec![Source(source), Pad(0x40), Call("sound_wrapper")],
        ),
        ("other_notification", vec![Source(source), Call("helper")]),
        ("afk_move", vec![Text("afk move"), Call("helper")]),
        (
            "afk_disconnect",
            vec![Text("afk disconnect"), Call("helper")],
        ),
        ("remote_volume", vec![Pad(0x20), StoreF32, StoreTag]),
        ("remote_mute", vec![Pad(0x20), StoreTag]),
        ("stack_float", vec![Pad(0x20), StoreF32OnStack, StoreTag]),
        (
            "remote_media",
            vec![
                Text("voice engine: remote user media sent"),
                Call("remote_mute"),
                Call("stack_float"),
                Call("remote_volume"),
            ],
        ),
        ("show_channel", vec![Source(nav), Pad(0x20)]),
        ("join_channel", vec![Source(nav), Pad(0x20)]),
        (
            "select_channel",
            vec![Source(nav), Call("show_channel"), Call("join_channel")],
        ),
        ("nav_row", vec![Source(nav), Call("select_channel")]),
        ("voice_tick", vec![Text("voice sounds: check")]),
        ("streamer_event", vec![Text("streamer_mode_toggle")]),
        ("streamer_track", vec![Pad(0x10), Call("streamer_event")]),
        ("streamer_prefs", vec![Pad(0x10)]),
        (
            "streamer_set_account",
            vec![Pad(0x40), Call("streamer_prefs"), Call("streamer_track")],
        ),
        ("streamer_get", vec![Pad(0x40), Call("streamer_prefs")]),
        (
            "streamer_set",
            vec![
                Call("streamer_set_account"),
                Call("streamer_prefs"),
                Call("streamer_get"),
                Call("streamer_track"),
            ],
        ),
        (
            "streamer_toggle",
            vec![
                Call("streamer_prefs"),
                Call("streamer_set_account"),
                Call("streamer_get"),
                Call("streamer_set"),
            ],
        ),
    ]
}

#[test]
fn every_action_resolves_on_both_architectures() {
    for arch in archs() {
        let (sigs, at) = scan(arch, &client());
        assert_eq!(sigs.message_alert_rva, at("message_alert"), "{arch:?}");
        assert_eq!(sigs.afk_move_rva, at("afk_move"), "{arch:?}");
        assert_eq!(sigs.afk_disconnect_rva, at("afk_disconnect"), "{arch:?}");
        assert_eq!(sigs.remote_volume_rva, at("remote_volume"), "{arch:?}");
        assert_eq!(sigs.select_channel_rva, at("select_channel"), "{arch:?}");
        assert_eq!(sigs.voice_tick_rva, at("voice_tick"), "{arch:?}");
        assert_eq!(sigs.streamer_set_rva, at("streamer_set"), "{arch:?}");
        assert_eq!(sigs.streamer_get_rva, at("streamer_get"), "{arch:?}");
    }
}

#[test]
fn a_second_candidate_leaves_the_field_empty() {
    use Op::*;
    for arch in archs() {
        let mut program = client();
        program.extend([
            (
                "second_alert",
                vec![
                    Source("crates/client/src/ops/notifications.rs"),
                    Call("sound_picker"),
                ],
            ),
            ("second_move", vec![Text("afk move")]),
            ("second_disconnect", vec![Text("afk disconnect")]),
            ("second_tick", vec![Text("voice sounds: check")]),
            ("second_event", vec![Text("streamer_mode_toggle")]),
            (
                "second_select",
                vec![
                    Source("desktop/app/src/nav/nav_core.rs"),
                    Call("show_channel"),
                    Call("join_channel"),
                ],
            ),
        ]);
        let media = program
            .iter_mut()
            .find(|(n, _)| *n == "remote_media")
            .unwrap();
        media.1.push(Call("second_volume"));
        program.push(("second_volume", vec![Pad(0x20), StoreF32, StoreTag]));

        let (sigs, _) = scan(arch, &program);
        assert_eq!(sigs, ClientActionSigs::default(), "{arch:?}");
    }
}

#[test]
fn an_empty_client_resolves_nothing() {
    for arch in archs() {
        let (sigs, _) = scan(arch, &vec![("only", vec![Op::Pad(0x40)])]);
        assert_eq!(sigs, ClientActionSigs::default(), "{arch:?}");
    }
}

#[test]
fn streamer_setter_is_told_apart_by_its_calls_and_not_by_its_position() {
    for arch in archs() {
        let mut program = client();
        let account = program
            .iter()
            .position(|(n, _)| *n == "streamer_set_account")
            .unwrap();
        let general = program
            .iter()
            .position(|(n, _)| *n == "streamer_set")
            .unwrap();
        program.swap(account, general);
        let (sigs, at) = scan(arch, &program);
        assert_eq!(sigs.streamer_set_rva, at("streamer_set"), "{arch:?}");
        assert_eq!(sigs.streamer_get_rva, at("streamer_get"), "{arch:?}");

        // Setters that call each other give no safe choice.
        let account = program
            .iter_mut()
            .find(|(n, _)| *n == "streamer_set_account")
            .unwrap();
        account.1.push(Op::Call("streamer_set"));
        let (sigs, _) = scan(arch, &program);
        assert_eq!(
            (sigs.streamer_set_rva, sigs.streamer_get_rva),
            (None, None),
            "{arch:?}"
        );
    }
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
#[test]
fn elf_voice_tick_must_take_the_app_alone() {
    let takes_app = |code: &[u8]| {
        let img = BinaryImage {
            format: BinaryFormat::Elf,
            arch: Arch::X64,
            base_va: 0,
            slide: 0,
            text: Section {
                name: ".text".to_owned(),
                va: TEXT_VA,
                bytes: code,
                executable: true,
            },
            rodata: Vec::new(),
            data: Vec::new(),
            function_starts: vec![TEXT_VA],
            pointer_mode: PointerMode::Direct,
            relocs: Vec::new(),
        };
        takes_only_app(&img, (TEXT_VA, TEXT_VA + code.len() as u64))
    };
    assert!(takes_app(&[0x53, 0x48, 0x89, 0xfb, 0xe8, 0, 0, 0, 0, 0x48, 0x89, 0xf0, 0xc3]));
    assert!(!takes_app(&[0x53, 0x49, 0x89, 0xce, 0x49, 0x89, 0xf7, 0x48, 0x89, 0xfb, 0xc3]));
}
