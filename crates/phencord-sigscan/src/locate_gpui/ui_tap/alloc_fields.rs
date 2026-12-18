//! Allocator pairing (`__rust_alloc` -> `__rust_dealloc`) and constant-store field helpers for
//! `locate_gpui::ui_tap`.

use std::collections::{HashMap, HashSet};

use crate::func_decode::{self, Step, StepOp};
use crate::image::{Arch, BinaryImage};

/// `size_of::<SharedString>()`.
const FIELD_STRIDE: i64 = 0x18;

/// `#[global_allocator]` emits `__rust_alloc` and `__rust_dealloc` one after the other. Both work on
/// the same allocator static, that is checked here.
pub(super) fn dealloc_after(img: &BinaryImage<'_>, alloc_va: u64) -> Option<u64> {
    let next = img.find_function(alloc_va)?.end;
    let range = img.find_function(next)?;
    let steps = func_decode::decode_func_at(img, range.start);
    let calls = steps
        .iter()
        .filter(|s| matches!(s.op, StepOp::Call { .. }))
        .count();
    // The arm64 step decoder keeps the ADRP page when an ADD writes back into the same register, so
    // a later ADD from it can be off by up to a page: compare by distance, not by exact address.
    let alloc_addrs = addresses(&func_decode::decode_func_at(img, alloc_va));
    let shared = addresses(&steps)
        .iter()
        .any(|a| alloc_addrs.iter().any(|b| a.abs_diff(*b) < 0x1000));
    (shared && range.end - range.start <= 0x80 && (1..=3).contains(&calls)).then_some(range.start)
}

/// Every address a function forms, including `address + constant`.
fn addresses(steps: &[Step]) -> HashSet<u64> {
    let mut regs: HashMap<u8, u64> = HashMap::new();
    let mut out = HashSet::new();
    for s in steps {
        let (reg, value) = match s.op {
            StepOp::Addr { reg, target } => (reg, target),
            StepOp::AddImm { rd, rn, imm } => match regs.get(&rn) {
                Some(base) => (rd, base.wrapping_add_signed(imm)),
                None => continue,
            },
            _ => continue,
        };
        regs.insert(reg, value);
        out.insert(value);
    }
    out
}

/// Reads the constants `Interactivity::default` writes. The accessibility strings are the first run
/// of `None::<SharedString>` (`0xff`) fields.
pub(super) fn interactivity_fields(img: &BinaryImage<'_>, default_steps: &[Step]) -> Option<usize> {
    let fields = constant_stores(img.arch, default_steps);
    let none_at = |o: i64| fields.get(&(o, 1)).is_some_and(|v| v & 0xff == 0xff);
    (0..0x400)
        .step_by(8)
        .find(|&o| (0..4).all(|i| none_at(o + i * FIELD_STRIDE)))
        .map(|o| o as usize)
}

/// `(offset, size) -> value` of every constant a function stores through a non-stack register.
pub(super) fn constant_stores(arch: Arch, steps: &[Step]) -> HashMap<(i64, u8), u64> {
    let mut regs: HashMap<u8, u64> = HashMap::new();
    let mut out = HashMap::new();
    for s in steps {
        match s.op {
            StepOp::MovImm { reg, value } => {
                regs.insert(reg, value);
            }
            StepOp::Addr { reg, .. } | StepOp::Load { reg, .. } => {
                regs.remove(&reg);
            }
            StepOp::AddImm { rd, .. } | StepOp::MovReg { rd, .. } => {
                regs.remove(&rd);
            }
            StepOp::Call { .. } => regs.retain(|&r, _| super::is_callee_saved(arch, r)),
            StepOp::Store {
                reg,
                offset,
                size,
                imm,
                ..
            } => {
                if let Some(v) = imm.or_else(|| reg.and_then(|r| regs.get(&r).copied())) {
                    out.entry((offset, size)).or_insert(v);
                }
            }
            _ => {}
        }
    }
    out
}
