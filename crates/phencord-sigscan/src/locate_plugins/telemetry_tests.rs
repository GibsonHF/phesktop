//! Synthetic images around the real prologues of the three upload futures in Discord Phoenix
//! (Windows `DiscordDevelopment.exe`, macOS arm64 `Discord`, Linux `discord-phoenix`).

use super::state_byte_offset;
use crate::image::{Arch, BinaryFormat, BinaryImage, PointerMode, Section};

const BASE_VA: u64 = 0x1_4000_0000;
const TEXT_VA: u64 = 0x1_4000_1000;
const RODATA_VA: u64 = 0x1_4010_0000;
const DATA_VA: u64 = 0x1_4020_0000;

fn image<'a>(
    format: BinaryFormat,
    arch: Arch,
    text: &'a [u8],
    rodata: &'a [u8],
    data: &'a [u8],
    function_starts: Vec<u64>,
) -> BinaryImage<'a> {
    let section = |name: &str, va, bytes, executable| Section {
        name: name.to_owned(),
        va,
        bytes,
        executable,
    };
    BinaryImage {
        format,
        arch,
        base_va: BASE_VA,
        slide: 0,
        text: section(".text", TEXT_VA, text, true),
        rodata: vec![section(".rdata", RODATA_VA, rodata, false)],
        data: vec![section(".data", DATA_VA, data, false)],
        function_starts,
        pointer_mode: PointerMode::Direct,
        relocs: Vec::new(),
    }
}

/// AArch64 science poll: `mov x19, x0; mov x20, x8; ldrb w8, [x0, #0x538]`.
const ARM_SCIENCE: &[u32] = &[
    0xa9ba6ffc, 0xa90167fa, 0xa9025ff8, 0xa90357f6, 0xa9044ff4, 0xa9057bfd, 0x910143fd, 0xd107c3ff,
    0xaa0003f3, 0xaa0803f4, 0x3954e008,
];
/// AArch64 beaker poll: `ldrb w8, [x0, #0x2a8]`.
const ARM_BEAKER: &[u32] = &[
    0xd10743ff, 0xa9176ffc, 0xa91867fa, 0xa9195ff8, 0xa91a57f6, 0xa91b4ff4, 0xa91c7bfd, 0x910703fd,
    0xaa0003f3, 0xaa0803f4, 0x394aa008,
];
/// AArch64 metrics poll: `mov x2, x1; mov x19, x0; ldrb w8, [x0, #0x380]`.
const ARM_METRICS: &[u32] = &[
    0xd10583ff, 0xa9106ffc, 0xa91167fa, 0xa9125ff8, 0xa91357f6, 0xa9144ff4, 0xa9157bfd, 0x910543fd,
    0xaa0103e2, 0xaa0003f3, 0x394e0008,
];

#[test]
fn arm64_state_byte_is_the_first_ldrb_from_x0() {
    let check = |words: &[u32]| {
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let img = image(
            BinaryFormat::MachO,
            Arch::Arm64,
            &code,
            &[],
            &[],
            vec![TEXT_VA],
        );
        state_byte_offset(&img, TEXT_VA, TEXT_VA + code.len() as u64, true)
    };
    assert_eq!(check(ARM_SCIENCE), Some(0x538));
    assert_eq!(check(ARM_BEAKER), Some(0x2a8));
    assert_eq!(check(ARM_METRICS), Some(0x380));
    // `ldrb w8, [x19, #0x538]`: not loaded through the `self` argument.
    let mut via_x19 = ARM_SCIENCE.to_vec();
    *via_x19.last_mut().unwrap() = 0x3954_e268;
    assert_eq!(check(&via_x19), None);
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
mod x64 {
    use std::collections::HashSet;

    use super::super::{locate_telemetry, PollSite, TelemetryAnchors, TelemetrySigs};
    use super::*;

    const FN_SIZE: usize = 0x80;

    /// Win64 science poll: `mov rsi, rcx; movzx eax, byte ptr [rdx + 0x538]` (rcx = sret).
    const WIN_SCIENCE: &[u8] = &[
        0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec,
        0x28, 0x02, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x85,
        0xa0, 0x01, 0x00, 0x00, 0xfe, 0xff, 0xff, 0xff, 0x48, 0x89, 0xce, 0x0f, 0xb6, 0x82, 0x38,
        0x05, 0x00, 0x00,
    ];
    /// Win64 beaker poll: `movzx eax, byte ptr [rdx + 0x2a8]`.
    const WIN_BEAKER: &[u8] = &[
        0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xc0, 0x01, 0x00, 0x00, 0x48, 0x8d,
        0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x85, 0x38, 0x01, 0x00, 0x00, 0xfe, 0xff,
        0xff, 0xff, 0x48, 0x89, 0xce, 0x0f, 0xb6, 0x82, 0xa8, 0x02, 0x00, 0x00,
    ];
    /// Win64 metrics poll without sret: `mov r8, rdx; movzx eax, byte ptr [rcx + 0x380]`.
    const WIN_METRICS: &[u8] = &[
        0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x50, 0x01,
        0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x85, 0xc8, 0x00,
        0x00, 0x00, 0xfe, 0xff, 0xff, 0xff, 0x49, 0x89, 0xd0, 0x0f, 0xb6, 0x81, 0x80, 0x03, 0x00,
        0x00,
    ];
    /// System V science poll: `mov rbx, rsi; mov r14, rdi; movzx eax, byte ptr [rsi + 0x538]`.
    const SYSV_SCIENCE: &[u8] = &[
        0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x53, 0x48, 0x81, 0xec, 0xf8, 0x01,
        0x00, 0x00, 0x48, 0x89, 0xf3, 0x49, 0x89, 0xfe, 0x0f, 0xb6, 0x86, 0x38, 0x05, 0x00, 0x00,
    ];
    /// System V metrics poll: `mov rdx, rsi; mov rbx, rdi; movzx eax, byte ptr [rdi + 0x380]`.
    const SYSV_METRICS: &[u8] = &[
        0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x53, 0x48, 0x81, 0xec, 0x18, 0x01,
        0x00, 0x00, 0x48, 0x89, 0xf2, 0x48, 0x89, 0xfb, 0x0f, 0xb6, 0x87, 0x80, 0x03, 0x00, 0x00,
    ];
    const SCIENCE_PATH: &[u8] = b"C:/build/libdiscord/crates/http/src\\routes\\science.rs";
    const MONITORING_PATH: &[u8] = b"C:/build/libdiscord/crates/client/src\\ops\\monitoring.rs";

    /// What a synthetic function references with `lea rax, [rip + disp]`.
    #[derive(Clone, Copy)]
    enum Anchor {
        ScienceFile,
        MonitoringFile,
        Route(&'static [u8]),
    }

    struct Fixture {
        text: Vec<u8>,
        rodata: Vec<u8>,
        data: Vec<u8>,
        starts: Vec<u64>,
    }

    impl Fixture {
        /// Places both source paths and `routes` in `.rdata`, one `Location` per path in `.data`,
        /// then one function per entry of `funcs`.
        fn pe(routes: &[&[u8]], funcs: &[(&[u8], &[Anchor])]) -> Self {
            let mut rodata = Vec::new();
            let mut put = |s: &[u8]| {
                let va = RODATA_VA + rodata.len() as u64;
                rodata.extend_from_slice(s);
                rodata.extend_from_slice(&[0; 8]);
                va
            };
            let science_path = put(SCIENCE_PATH);
            let monitoring_path = put(MONITORING_PATH);
            let route_vas: Vec<(&[u8], u64)> = routes.iter().map(|r| (*r, put(r))).collect();

            let mut data = Vec::new();
            for (path_va, len, line) in [
                (science_path, SCIENCE_PATH.len(), 92u32),
                (monitoring_path, MONITORING_PATH.len(), 230),
            ] {
                data.extend_from_slice(&path_va.to_le_bytes());
                data.extend_from_slice(&(len as u64).to_le_bytes());
                data.extend_from_slice(&line.to_le_bytes());
                data.extend_from_slice(&9u32.to_le_bytes());
            }

            let mut text = Vec::new();
            let mut starts = Vec::new();
            for (prologue, anchors) in funcs {
                let start = text.len();
                starts.push(TEXT_VA + start as u64);
                text.extend_from_slice(prologue);
                for anchor in *anchors {
                    // A route missing from `.rdata` leaves its reference out.
                    let target = match anchor {
                        Anchor::ScienceFile => DATA_VA,
                        Anchor::MonitoringFile => DATA_VA + 24,
                        Anchor::Route(r) => match route_vas.iter().find(|(s, _)| s == r) {
                            Some((_, va)) => *va,
                            None => continue,
                        },
                    };
                    let next = TEXT_VA + text.len() as u64 + 7;
                    let disp = i32::try_from(target as i64 - next as i64).unwrap();
                    text.extend_from_slice(&[0x48, 0x8d, 0x05]);
                    text.extend_from_slice(&disp.to_le_bytes());
                }
                text.push(0xc3);
                assert!(text.len() - start <= FN_SIZE);
                text.resize(start + FN_SIZE, 0xcc);
            }
            Self {
                text,
                rodata,
                data,
                starts,
            }
        }

        fn image(&self) -> BinaryImage<'_> {
            image(
                BinaryFormat::Pe,
                Arch::X64,
                &self.text,
                &self.rodata,
                &self.data,
                self.starts.clone(),
            )
        }
    }

    fn locate(fixture: &Fixture) -> TelemetrySigs {
        let img = fixture.image();
        let anchors = TelemetryAnchors::collect(&img);
        let targets: HashSet<u64> = anchors.vas().collect();
        let refs = crate::locate::find_code_refs(&img, &targets);
        locate_telemetry(&img, &anchors, &refs)
    }

    const ALL_ROUTES: &[&[u8]] = &[b"/science", b"/beaker", b"/metrics/v2"];
    const SCIENCE: (&[u8], &[Anchor]) = (
        WIN_SCIENCE,
        &[Anchor::ScienceFile, Anchor::Route(b"/science")],
    );
    const BEAKER: (&[u8], &[Anchor]) = (
        WIN_BEAKER,
        &[Anchor::Route(b"/beaker"), Anchor::ScienceFile],
    );
    const METRICS: (&[u8], &[Anchor]) = (
        WIN_METRICS,
        &[Anchor::MonitoringFile, Anchor::Route(b"/metrics/v2")],
    );
    /// Same file, other route: never a match.
    const SCIENCE_FILE_ONLY: (&[u8], &[Anchor]) = (WIN_SCIENCE, &[Anchor::ScienceFile]);
    /// Route string used outside the file: never a match.
    const ROUTE_ONLY: (&[u8], &[Anchor]) = (WIN_SCIENCE, &[Anchor::Route(b"/science")]);
    /// `/metrics/v2` referenced from `science.rs`: wrong file.
    const METRICS_WRONG_FILE: (&[u8], &[Anchor]) = (
        WIN_METRICS,
        &[Anchor::ScienceFile, Anchor::Route(b"/metrics/v2")],
    );

    fn site(index: usize, state_offset: u32) -> Option<PollSite> {
        Some(PollSite {
            rva: TEXT_VA - BASE_VA + (index * FN_SIZE) as u64,
            state_offset,
        })
    }

    #[test]
    fn pe_locates_each_upload_future_by_file_and_route() {
        let fixture = Fixture::pe(
            ALL_ROUTES,
            &[
                SCIENCE_FILE_ONLY,
                ROUTE_ONLY,
                SCIENCE,
                BEAKER,
                METRICS_WRONG_FILE,
                METRICS,
            ],
        );
        let sigs = locate(&fixture);
        assert_eq!(sigs.science, site(2, 0x538));
        assert_eq!(sigs.beaker, site(3, 0x2a8));
        assert_eq!(sigs.metrics, site(5, 0x380));
    }

    #[test]
    fn second_candidate_or_missing_route_fails_closed() {
        let twice = Fixture::pe(ALL_ROUTES, &[SCIENCE, BEAKER, METRICS, SCIENCE]);
        let sigs = locate(&twice);
        assert_eq!(
            sigs.science, None,
            "two science candidates must not pick one"
        );
        assert_eq!(sigs.beaker, site(1, 0x2a8));
        assert_eq!(sigs.metrics, site(2, 0x380));

        let no_metrics = Fixture::pe(&[b"/science", b"/beaker"], &[SCIENCE, BEAKER, METRICS]);
        let sigs = locate(&no_metrics);
        assert_eq!(sigs.metrics, None);
        assert_eq!(sigs.science, site(0, 0x538));
    }

    #[test]
    fn missing_state_byte_load_fails_closed() {
        // Science prologue without the trailing `movzx eax, byte ptr [rdx + 0x538]`.
        let cut = &WIN_SCIENCE[..WIN_SCIENCE.len() - 7];
        let fixture = Fixture::pe(ALL_ROUTES, &[(cut, SCIENCE.1), BEAKER, METRICS]);
        assert_eq!(locate(&fixture).science, None);
    }

    #[test]
    fn x64_state_byte_follows_the_self_register_of_each_abi() {
        let check = |format, code: &[u8], sret| {
            let img = image(format, Arch::X64, code, &[], &[], vec![TEXT_VA]);
            state_byte_offset(&img, TEXT_VA, TEXT_VA + code.len() as u64, sret)
        };
        assert_eq!(check(BinaryFormat::Pe, WIN_SCIENCE, true), Some(0x538));
        assert_eq!(check(BinaryFormat::Pe, WIN_METRICS, false), Some(0x380));
        assert_eq!(check(BinaryFormat::Elf, SYSV_SCIENCE, true), Some(0x538));
        assert_eq!(check(BinaryFormat::Elf, SYSV_METRICS, false), Some(0x380));
        // A load through the other argument register is not the future's state.
        assert_eq!(check(BinaryFormat::Pe, WIN_SCIENCE, false), None);
        assert_eq!(check(BinaryFormat::Elf, SYSV_SCIENCE, false), None);
        assert_eq!(check(BinaryFormat::Pe, SYSV_SCIENCE, true), None);
    }
}
