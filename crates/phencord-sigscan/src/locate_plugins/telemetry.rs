//! Discord's telemetry uploads for `NoTrack`: the `POST /science` and `POST /beaker` request
//! futures (`crates/http/src/routes/science.rs`) and the `POST /metrics/v2` upload future
//! (`crates/client/src/ops/monitoring.rs`).
//!
//! Each target is the `Future::poll` of an `async` block. Its state byte is `0` until the first
//! poll, so a detour can answer that first poll with the block's success value and leave the
//! state untouched: the owner then drops the future and the drop glue of state `0` frees the
//! captured batch.

use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use super::find_location_slots_by_suffix;
use crate::image::{Arch, BinaryFormat, BinaryImage, CodeRef};

/// An `async` block's `Future::poll` and the offset of its state byte inside the future.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollSite {
    /// Function RVA relative to `base_va`.
    pub rva: u64,
    /// Offset of the state byte (`0` = not polled yet) from the future's address.
    pub state_offset: u32,
}

/// Telemetry upload futures. A field stays `None` unless exactly one function matches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetrySigs {
    /// `POST /science` analytics batch future `poll(sret, fut, cx)`; `Ready(Ok)` is `[-1, -1]`.
    pub science: Option<PollSite>,
    /// `POST /beaker` client telemetry future `poll(sret, fut, cx)`; `Ready(Ok)` is `[-1]`.
    pub beaker: Option<PollSite>,
    /// `POST /metrics/v2` upload future `poll(fut, cx) -> Poll<()>` (`0` = `Ready`).
    pub metrics: Option<PollSite>,
}

/// Read-only anchors the locator needs from the shared code-reference pass.
#[derive(Clone, Debug, Default)]
pub(crate) struct TelemetryAnchors {
    science_locations: HashSet<u64>,
    monitoring_locations: HashSet<u64>,
    science_strings: HashSet<u64>,
    beaker_strings: HashSet<u64>,
    metrics_strings: HashSet<u64>,
}

impl TelemetryAnchors {
    /// Finds the `core::panic::Location`s of both source files and the three route strings.
    pub(crate) fn collect(img: &BinaryImage<'_>) -> Self {
        // Windows paths use `\\` after `src`, macOS and Linux paths use `/`.
        let locations = |dir: &[u8], file: &[u8]| {
            let mut out = HashSet::new();
            for &sep in b"/\\" {
                let suffix = [dir, &[sep], file].concat();
                out.extend(find_location_slots_by_suffix(img, &suffix));
            }
            out
        };
        let strings = |s: &[u8]| img.find_bytes_in_rodata(s).into_iter().collect();
        Self {
            science_locations: locations(b"routes", b"science.rs"),
            monitoring_locations: locations(b"ops", b"monitoring.rs"),
            science_strings: strings(b"/science"),
            beaker_strings: strings(b"/beaker"),
            metrics_strings: strings(b"/metrics/v2"),
        }
    }

    /// Every address the shared code-reference pass must report for [`locate_telemetry`].
    pub(crate) fn vas(&self) -> impl Iterator<Item = u64> + '_ {
        self.science_locations
            .iter()
            .chain(&self.monitoring_locations)
            .chain(&self.science_strings)
            .chain(&self.beaker_strings)
            .chain(&self.metrics_strings)
            .copied()
    }
}

/// Locates the three upload futures. Each needs exactly one function that references both its
/// source file's `Location` and its route string, and a decodable state byte load.
pub(crate) fn locate_telemetry(
    img: &BinaryImage<'_>,
    anchors: &TelemetryAnchors,
    refs: &[CodeRef],
) -> TelemetrySigs {
    let funcs = |targets: &HashSet<u64>| -> BTreeSet<(u64, u64)> {
        refs.iter()
            .filter(|r| targets.contains(&r.target_va))
            .filter_map(|r| img.find_function(r.insn_va))
            .map(|f| (f.start, f.end))
            .collect()
    };
    let science_file = funcs(&anchors.science_locations);
    let monitoring_file = funcs(&anchors.monitoring_locations);
    let site = |file: &BTreeSet<(u64, u64)>, strings: &HashSet<u64>, sret: bool| {
        let both: Vec<(u64, u64)> = file.intersection(&funcs(strings)).copied().collect();
        let [(start, end)] = both.as_slice() else {
            return None;
        };
        let state_offset = state_byte_offset(img, *start, *end, sret)?;
        Some(PollSite {
            rva: img.va_to_rva(*start),
            state_offset,
        })
    };
    TelemetrySigs {
        science: site(&science_file, &anchors.science_strings, true),
        beaker: site(&science_file, &anchors.beaker_strings, true),
        metrics: site(&monitoring_file, &anchors.metrics_strings, false),
    }
}

/// Instructions searched from the function entry for the state byte load.
const PROLOGUE_INSNS: usize = 24;

/// Decodes the first `movzx r32, byte [self + disp]` (x86-64) or `ldrb wN, [x0, #imm]` (AArch64)
/// of a `Future::poll`. `self` is the first argument, or the second one when `sret` passes the
/// return slot first (Win64 and System V; AArch64 passes it in `x8`).
pub(crate) fn state_byte_offset(
    img: &BinaryImage<'_>,
    start: u64,
    end: u64,
    sret: bool,
) -> Option<u32> {
    let len = end.saturating_sub(start).min(PROLOGUE_INSNS as u64 * 15) as usize;
    let code = img.text.slice_at(start, len)?;
    match img.arch {
        Arch::Arm64 => {
            use crate::arch_arm64::{decode_insn, Arm64Insn};
            let (words, _) = code.as_chunks::<4>();
            words
                .iter()
                .take(PROLOGUE_INSNS)
                .enumerate()
                .find_map(|(i, w)| {
                    match decode_insn(start + 4 * i as u64, u32::from_le_bytes(*w)) {
                        Arm64Insn::LdrImm {
                            rn: 0,
                            offset,
                            size: 1,
                            ..
                        } if offset > 0 => u32::try_from(offset).ok(),
                        _ => None,
                    }
                })
        }
        Arch::X64 => x64_state_byte_offset(img.format, code, start, sret),
    }
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn x64_state_byte_offset(format: BinaryFormat, code: &[u8], start: u64, sret: bool) -> Option<u32> {
    use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

    let this = match (format == BinaryFormat::Pe, sret) {
        (true, false) => Register::RCX,
        (true, true) => Register::RDX,
        (false, false) => Register::RDI,
        (false, true) => Register::RSI,
    };
    let mut dec = Decoder::with_ip(64, code, start, DecoderOptions::NONE);
    for _ in 0..PROLOGUE_INSNS {
        if !dec.can_decode() {
            break;
        }
        let insn = dec.decode();
        if insn.mnemonic() == Mnemonic::Movzx
            && insn.op_count() == 2
            && insn.op1_kind() == OpKind::Memory
            && insn.memory_size() == iced_x86::MemorySize::UInt8
            && insn.memory_base() == this
            && insn.memory_index() == Register::None
        {
            return u32::try_from(insn.memory_displacement64())
                .ok()
                .filter(|&d| d > 0 && d < 0x1_0000);
        }
    }
    None
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
fn x64_state_byte_offset(_: BinaryFormat, _: &[u8], _: u64, _: bool) -> Option<u32> {
    None
}

#[cfg(test)]
#[path = "telemetry_tests.rs"]
mod tests;
