//! Locators for Discord's presence loop (`ops/presence.rs`): the idle detection task, the user
//! activity report that spawns it, and the presence publisher.
//!
//! A spawn site references the future's vtable (`{drop, size, align, poll}`), so `poll` is read from
//! `vtable + 0x18`. Following these edges between functions of one source file needs no line number,
//! size or address. Every result must be the only candidate, otherwise it stays `None`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::func_decode::{self, Step, StepOp};
use crate::image::{Arch, BinaryFormat, BinaryImage};

const FUTURE_POLL_SLOT: u64 = 0x18;
/// Bounds of a plausible idle threshold: whole seconds between one minute and one day.
const MIN_IDLE_MS: u64 = 60_000;
const MAX_IDLE_MS: u64 = 86_400_000;

/// Discord's presence loop. Powers `CustomIdle` and the forced presence publish of the activity
/// filters.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PresenceLoopSigs {
    /// Idle detection task `Future::poll(state, cx) -> Poll<()>`. Its state starts with the idle
    /// threshold in milliseconds, which the task reads again on every round.
    pub idle_task_poll_rva: Option<u64>,
    /// Stock idle threshold (ms) that `note_activity` writes into a new idle task.
    pub idle_threshold_ms: Option<u64>,
    /// User activity report `note_activity(sret, client: &Arc<Client>) -> sret`, called for every
    /// signed-in account at most once per second while the user gives input.
    pub note_activity_rva: Option<u64>,
    /// Presence publisher `publish(out, client: &Arc<Client>, force: bool, flag: bool)`.
    pub presence_publish_rva: Option<u64>,
}

/// `presence_funcs` are the functions with a `Location` in `ops/presence.rs`, `select_funcs` those
/// that reference the panic text of `tokio::select!` (the idle task is the only one in both sets).
pub(super) fn locate_presence_loop(
    img: &BinaryImage<'_>,
    presence_funcs: &BTreeSet<(u64, u64)>,
    select_funcs: &BTreeSet<(u64, u64)>,
) -> PresenceLoopSigs {
    let decoded: Vec<((u64, u64), Vec<Step>)> = presence_funcs
        .iter()
        .map(|&(start, end)| ((start, end), func_decode::decode_func(img, start, end)))
        .collect();
    let is_presence_fn = |va: u64| presence_funcs.iter().any(|&(start, _)| start == va);

    // (spawning function, poll function of the spawned future)
    let mut spawns: BTreeSet<((u64, u64), u64)> = BTreeSet::new();
    for (func, steps) in &decoded {
        for step in steps {
            let StepOp::Addr { target, .. } = step.op else {
                continue;
            };
            let poll = target
                .checked_add(FUTURE_POLL_SLOT)
                .filter(|slot| slot.is_multiple_of(8))
                .and_then(|slot| img.read_ptr(slot));
            if let Some(poll) = poll.filter(|&va| va != func.0 && is_presence_fn(va)) {
                spawns.insert((*func, poll));
            }
        }
    }

    let idle_poll = only(
        spawns
            .iter()
            .map(|&(_, poll)| poll)
            .filter(|poll| select_funcs.iter().any(|(start, _)| start == poll)),
    );
    let note_activity = idle_poll.and_then(|idle| {
        only(
            spawns
                .iter()
                .filter(|&&(_, poll)| poll == idle)
                .map(|&(func, _)| func),
        )
    });
    // The publisher spawns a task that publishes later, and that task calls the publisher again.
    let publisher = only(
        spawns
            .iter()
            .filter(|&&((start, _), poll)| {
                Some(poll) != idle_poll
                    && decoded.iter().any(|((s, _), steps)| {
                        *s == poll
                            && steps.iter().any(
                                |st| matches!(st.op, StepOp::Call { target } if target == start),
                            )
                    })
            })
            .map(|&(func, _)| func),
    );

    let steps_of = |func: (u64, u64)| {
        decoded
            .iter()
            .find(|(f, _)| *f == func)
            .map(|(_, steps)| steps.as_slice())
            .unwrap_or_default()
    };
    let rva = |func: (u64, u64)| img.va_to_rva(func.0);
    let note_activity = note_activity.filter(|&func| keeps_sret_and_client(img, steps_of(func)));
    PresenceLoopSigs {
        idle_task_poll_rva: idle_poll.map(|va| img.va_to_rva(va)),
        idle_threshold_ms: note_activity
            .and_then(|func| only(idle_threshold_constants(img, func, steps_of(func)).into_iter())),
        note_activity_rva: note_activity.map(rva),
        presence_publish_rva: publisher
            .filter(|&func| keeps_publish_args(img, steps_of(func)))
            .map(rva),
    }
}

fn plausible_idle_ms(value: u64) -> bool {
    (MIN_IDLE_MS..=MAX_IDLE_MS).contains(&value) && value.is_multiple_of(1000)
}

/// Plausible idle thresholds the function writes as an immediate: `mov qword [..], imm32` or
/// `mov reg, imm` on x86-64, `movz` with an optional `movk lsl #16` into the same register on arm64.
fn idle_threshold_constants(
    img: &BinaryImage<'_>,
    func: (u64, u64),
    steps: &[Step],
) -> BTreeSet<u64> {
    let mut found = BTreeSet::new();
    match img.arch {
        Arch::X64 => {
            for step in steps {
                let value = match step.op {
                    StepOp::Store { imm: Some(v), .. } | StepOp::MovImm { value: v, .. } => v,
                    _ => continue,
                };
                if plausible_idle_ms(value) {
                    found.insert(value);
                }
            }
        }
        Arch::Arm64 => {
            let len = func.1.saturating_sub(func.0) as usize;
            let words: Vec<u32> = img
                .text
                .slice_at(func.0, len)
                .unwrap_or_default()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|w| u32::from_le_bytes(*w))
                .collect();
            for (i, &word) in words.iter().enumerate() {
                // MOVZ Wd/Xd, #imm16 (shift 0)
                if word & 0x7fe0_0000 != 0x5280_0000 {
                    continue;
                }
                let rd = word & 0x1f;
                let mut value = u64::from((word >> 5) & 0xffff);
                // MOVK Wd/Xd, #imm16, LSL #16 into the same register within the next few words.
                if let Some(&movk) = words[i + 1..]
                    .iter()
                    .take(4)
                    .find(|&&w| w & 0x7fe0_0000 == 0x72a0_0000 && w & 0x1f == rd)
                {
                    value |= u64::from((movk >> 5) & 0xffff) << 16;
                }
                if plausible_idle_ms(value) {
                    found.insert(value);
                }
            }
        }
    }
    found
}

fn only<T: PartialEq>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.all(|item| item == first).then_some(first)
}

/// Steps before the first call or branch, where the arguments still sit in their registers.
fn prologue(steps: &[Step]) -> &[Step] {
    let end = steps
        .iter()
        .position(|s| {
            matches!(
                s.op,
                StepOp::Call { .. } | StepOp::CondBranch | StepOp::Jump { .. } | StepOp::Ret
            )
        })
        .unwrap_or(steps.len());
    &steps[..end]
}

fn saves(steps: &[Step], reg: u8) -> bool {
    steps
        .iter()
        .any(|s| matches!(s.op, StepOp::MovReg { rm, rd } if rm == reg && rd != reg))
}

fn stores_byte(steps: &[Step], reg: u8) -> bool {
    steps
        .iter()
        .any(|s| matches!(s.op, StepOp::Store { reg: Some(r), size: 1, .. } if r == reg))
}

/// `note_activity(sret, client)`: both must be saved, on arm64 the result pointer arrives in `x8`.
fn keeps_sret_and_client(img: &BinaryImage<'_>, steps: &[Step]) -> bool {
    let client = match img.arch {
        Arch::Arm64 => func_decode::arg0_reg(img),
        Arch::X64 => func_decode::arg1_reg(img),
    };
    let head = prologue(steps);
    saves(head, func_decode::sret_reg(img)) && saves(head, client)
}

/// `publish(out, client, force, flag)`: on every target `out` is an ordinary first argument.
fn keeps_publish_args(img: &BinaryImage<'_>, steps: &[Step]) -> bool {
    let (force, flag) = match (img.arch, img.format) {
        (Arch::Arm64, _) => (2, 3),
        (Arch::X64, BinaryFormat::Pe) => (8, 9),
        (Arch::X64, _) => (2, 1),
    };
    let head = prologue(steps);
    saves(head, func_decode::arg0_reg(img))
        && saves(head, func_decode::arg1_reg(img))
        && stores_byte(head, force)
        && stores_byte(head, flag)
}
