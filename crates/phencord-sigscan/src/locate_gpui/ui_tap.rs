//! Locators behind the live UI tap: the functions every `Div` and every text element is laid out
//! through, and the `Interactivity` fields that identify an element.

mod alloc_fields;
mod id_stack;
mod listeners;

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::func_decode::{self, Step, StepOp};
use crate::image::{Arch, BinaryImage, CodeRef};
use crate::locate_settings::resolve_real_call;

use alloc_fields::{constant_stores, dealloc_after, interactivity_fields};

/// `Div` inside `Drawable<Div>` (`0x88`) plus `Div::children` (`0x40`).
const DRAWABLE_ELEMENT_OFF: i64 = 0x88;
const DIV_CHILDREN_OFF: i64 = 0x40;
const DRAWABLE_CHILDREN_OFF: i64 = DRAWABLE_ELEMENT_OFF + DIV_CHILDREN_OFF;
/// Vtable slot of `ElementObject::request_layout`.
const REQUEST_LAYOUT_SLOT: u64 = 0x20;
/// `__rust_alloc` returns its pointer in `x0` on arm64 and in `rax` on x64, both decode as `0`.
const RET_REG: u8 = 0;

/// Addresses and field offsets used by `phencord-loader/src/ui_tap`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiTapSigs {
    /// `(window, &image_cache, &closure) -> LayoutId`: every `Div` passes here before its children.
    pub div_layout_rva: u64,
    /// `(&mut model, &layout, &mut text, &mut runs, window)`: every text passes here. `None` when
    /// the model is not laid out the way the loader reads it.
    pub text_model_rva: Option<u64>,
    /// Offset of the text model's `Vec<TextRun>` data pointer; its length and the text follow.
    #[serde(default)]
    pub text_model_runs_off: Option<usize>,
    /// Discord's own `__rust_alloc(size, align)` and `__rust_dealloc(ptr, size, align)`. Everything
    /// handed over to Discord's elements has to come from them, its allocator counts sizes.
    pub alloc_rva: u64,
    pub dealloc_rva: u64,
    /// `Interactivity::element_id` (`Option<ElementId>`).
    pub element_id_off: usize,
    /// `Interactivity::base_style` (`Box<StyleRefinement>`).
    pub style_off: usize,
    /// `Interactivity` automation id, `Option<SharedString>` (the accessibility label follows it).
    pub automation_id_off: Option<usize>,
    /// `Interactivity::mouse_down_listeners` (`Vec<Box<dyn Fn(...)>>`).
    #[serde(default)]
    pub mouse_down_vec_off: Option<usize>,
    /// `Interactivity::mouse_up_listeners` (`Vec<Box<dyn Fn(...)>>`).
    #[serde(default)]
    pub mouse_up_vec_off: Option<usize>,
    /// `Interactivity::click_listeners` (`Vec<Rc<dyn Fn(...)>>`).
    #[serde(default)]
    pub click_vec_off: Option<usize>,
    /// `Interactivity::aux_click_listeners` (`Vec<Rc<dyn Fn(...)>>`).
    #[serde(default)]
    pub aux_click_vec_off: Option<usize>,
    /// `App::propagate_event` byte flag (`0` stops mouse event propagation).
    #[serde(default)]
    pub app_propagate_off: Option<usize>,
    /// `Hitbox::is_hovered(&self, window: &Window) -> bool`.
    #[serde(default)]
    pub hitbox_is_hovered_rva: Option<u64>,
    /// `Window::element_id_stack` (`SmallVec<[ElementId; 32]>`).
    #[serde(default)]
    pub window_id_stack_off: Option<usize>,
}

pub(super) struct UiTapAnchors<'a> {
    pub(super) div_new_va: u64,
    pub(super) div_into_any_va: u64,
    pub(super) stateful_into_any_va: Option<u64>,
    pub(super) div_child_str_va: Option<u64>,
    pub(super) div_id_va: Option<u64>,
    pub(super) div_style_mut_va: Option<u64>,
    pub(super) known_mouse_down_vec_off: Option<usize>,
    pub(super) hitbox_is_hovered_rva: Option<u64>,
    pub(super) div_rs_slots: &'a HashSet<u64>,
    pub(super) invalidation_rs_slots: &'a HashSet<u64>,
    pub(super) refs: &'a [CodeRef],
}

pub(super) fn locate_ui_tap(img: &BinaryImage<'_>, at: &UiTapAnchors<'_>) -> Option<UiTapSigs> {
    let div_layout_va = div_layout_from(img, at.div_into_any_va)?;
    // `Stateful<Div>` shares the function, a different answer means one of the two is wrong.
    if let Some(stateful) = at.stateful_into_any_va {
        if div_layout_from(img, stateful) != Some(div_layout_va) {
            return None;
        }
    }
    let default_steps = interactivity_default(img, at.div_new_va)?;
    let alloc_va = alloc_call(img, &default_steps)?;
    let (element_id, style) = interactivity_offsets(
        img,
        &default_steps,
        alloc_va,
        at.div_id_va?,
        at.div_style_mut_va?,
    )?;
    let text_model = at
        .div_child_str_va
        .and_then(|va| text_model_from(img, va))
        .filter(|&(va, _)| {
            alloc_call(img, &func_decode::decode_func_at(img, va)) == Some(alloc_va)
        });
    let automation_id_off = interactivity_fields(img, &default_steps);
    let listener_offs = listeners::locate_listener_offsets(
        img,
        at.div_rs_slots,
        at.refs,
        style,
        element_id,
        at.known_mouse_down_vec_off,
    );
    let app_propagate_off =
        listeners::locate_app_propagate_off(img, at.invalidation_rs_slots, at.refs);
    let window_id_stack_off = id_stack::locate_window_id_stack_off(
        img,
        &request_layouts(img, at.div_into_any_va),
        div_layout_va,
    );
    Some(UiTapSigs {
        div_layout_rva: img.va_to_rva(div_layout_va),
        text_model_rva: text_model.map(|(va, _)| img.va_to_rva(va)),
        text_model_runs_off: text_model.map(|(_, runs_off)| runs_off),
        alloc_rva: img.va_to_rva(alloc_va),
        dealloc_rva: img.va_to_rva(dealloc_after(img, alloc_va)?),
        element_id_off: element_id,
        style_off: style,
        automation_id_off,
        mouse_down_vec_off: listener_offs.map(|l| l.mouse_down),
        mouse_up_vec_off: listener_offs.map(|l| l.mouse_up),
        click_vec_off: listener_offs.map(|l| l.click),
        aux_click_vec_off: listener_offs.map(|l| l.aux_click),
        app_propagate_off,
        hitbox_is_hovered_rva: at.hitbox_is_hovered_rva,
        window_id_stack_off,
    })
}

/// Follows every vtable `into_any_va` loads to its `request_layout`.
fn request_layouts(img: &BinaryImage<'_>, into_any_va: u64) -> Vec<Vec<Step>> {
    func_decode::decode_func_at(img, into_any_va)
        .iter()
        .filter_map(|s| match s.op {
            StepOp::Addr { target, .. } => img.read_ptr(target + REQUEST_LAYOUT_SLOT),
            _ => None,
        })
        .filter(|&slot| img.text.contains_va(slot))
        .map(|slot| {
            let steps = func_decode::decode_func(img, slot, slot + 8);
            let real = match steps.first() {
                Some(&Step {
                    op: StepOp::Jump { target },
                    ..
                }) => target,
                _ => slot,
            };
            func_decode::decode_func_at(img, real)
        })
        .collect()
}

/// `Drawable<Div>::request_layout` passes `&self.element.children` to the function we look for
/// (directly at `+0xc8` when `<Div as Element>::request_layout` is inlined, or via `+0x88` -> `+0x40`
/// on Linux ELF builds where it stays outlined).
fn div_layout_from(img: &BinaryImage<'_>, into_any_va: u64) -> Option<u64> {
    let first_call_after = |steps: &[Step], off: i64| -> Option<u64> {
        let at = steps.iter().position(|s| {
            matches!(s.op, StepOp::AddImm { rn, imm, .. }
                if imm == off && !func_decode::is_stack_reg(img.arch, rn))
        })?;
        steps[at + 1..].iter().find_map(|s| match s.op {
            StepOp::Call { target } => resolve_real_call(img, target),
            _ => None,
        })
    };
    request_layouts(img, into_any_va).iter().find_map(|steps| {
        first_call_after(steps, DRAWABLE_CHILDREN_OFF).or_else(|| {
            let elem_layout = first_call_after(steps, DRAWABLE_ELEMENT_OFF)?;
            let inner = func_decode::decode_func_at(img, elem_layout);
            first_call_after(&inner, DIV_CHILDREN_OFF)
        })
    })
}

/// `<SharedString as Element>::request_layout` allocates a `TextLayout` and builds its model
/// (2 call hops in `2.0.101081`, 3 on Mac/Win `2.0.101686`, 4 on Linux ELF `2.0.101686`).
fn text_model_from(img: &BinaryImage<'_>, div_child_str_va: u64) -> Option<(u64, usize)> {
    let into_any = *real_calls(img, &func_decode::decode_func_at(img, div_child_str_va)).first()?;
    let mut visited = HashSet::new();
    for drawable in request_layouts(img, into_any) {
        let mut frontier: Vec<u64> = real_calls(img, &drawable).into_iter().take(2).collect();
        for _depth in 0..4 {
            let mut next = Vec::new();
            for va in frontier {
                if !visited.insert(va) {
                    continue;
                }
                if let Some(runs_off) = text_model_runs_off(img, va) {
                    return Some((va, runs_off));
                }
                next.extend(
                    real_calls(img, &func_decode::decode_func_at(img, va))
                        .into_iter()
                        .take(4),
                );
            }
            frontier = next;
        }
    }
    None
}

fn real_calls(img: &BinaryImage<'_>, steps: &[Step]) -> Vec<u64> {
    steps
        .iter()
        .filter_map(|s| match s.op {
            StepOp::Call { target } => resolve_real_call(img, target),
            _ => None,
        })
        .collect()
}

/// Checks the parts of the model and of `TextRun` the loader touches: the default run is `0x90`
/// bytes with its length at `+0x40`, the model keeps `{ cap, ptr, len }` of the runs followed by
/// the text. Returns the offset of the runs pointer.
fn text_model_runs_off(img: &BinaryImage<'_>, va: u64) -> Option<usize> {
    let range = img.find_function(va)?;
    if !(0x200..0x800).contains(&(range.end - range.start)) {
        return None;
    }
    let steps = func_decode::decode_func_at(img, va);
    // On Linux ELF (`-fomit-frame-pointer`), `rbp` (reg 5) is a callee-saved GPR that often holds
    // the allocated `TextRun` pointer; only exclude `rbp` when the prologue establishes it from `rsp`.
    let uses_rbp_fp = img.arch == Arch::X64
        && steps.iter().take(16).any(|s| {
            matches!(
                s.op,
                StepOp::MovReg { rd: 5, rm: 4 } | StepOp::AddImm { rd: 5, rn: 4, .. }
            )
        });
    let is_local_stack = |reg: u8| match img.arch {
        Arch::Arm64 => func_decode::is_stack_reg(Arch::Arm64, reg),
        Arch::X64 => reg == 4 || (uses_rbp_fp && reg == 5),
    };
    let stores = |offset: i64, size: u8| {
        steps.iter().any(|s| {
            matches!(s.op, StepOp::Store { base, offset: o, size: z, .. }
                if o == offset
                    && (z == size || (size == 8 && z == 16))
                    && !is_local_stack(base))
        })
    };
    if !steps
        .iter()
        .any(|s| matches!(s.op, StepOp::MovImm { value: 0x90, .. }))
        || !stores(0x40, 8)
    {
        return None;
    }
    runs_ptr_off(stores)
}

/// The model stores the runs `{ cap, ptr, len }`, then the 24-byte text, then one more word. The
/// text is written with a vector store the decoder does not report, so the last word of it stands
/// in. arm64 writes these words in pairs, a pair is reported by its first word.
fn runs_ptr_off(stores: impl Fn(i64, u8) -> bool) -> Option<usize> {
    let mut hits = (0x80..=0x140i64).step_by(8).filter(|&cap| {
        stores(cap, 8) && stores(cap + 8, 8) && stores(cap + 16, 8) && stores(cap + 40, 8)
    });
    let cap = hits.next()?;
    hits.next().is_none().then_some(cap as usize + 8)
}

/// `Div::id` writes `Some(id)` right after it asks for the `Interactivity`.
fn element_id_off(img: &BinaryImage<'_>, div_id_va: u64) -> Option<usize> {
    func_decode::decode_func_at(img, div_id_va)
        .iter()
        .find_map(|s| match s.op {
            StepOp::AddImm { rn, imm, .. }
                if (0x100..0x800).contains(&imm) && !func_decode::is_stack_reg(img.arch, rn) =>
            {
                Some(imm as usize)
            }
            _ => None,
        })
}

/// `Div::style` is `&mut self.interactivity.base_style`, its last load reads the `Box`.
fn last_load_offset(img: &BinaryImage<'_>, div_style_mut_va: u64) -> Option<usize> {
    func_decode::decode_func_at(img, div_style_mut_va)
        .iter()
        .take_while(|s| !matches!(s.op, StepOp::Ret))
        .filter_map(|s| match s.op {
            StepOp::Load {
                base,
                offset,
                size: 8,
                ..
            } if (0x100..0x800).contains(&offset) && !func_decode::is_stack_reg(img.arch, base) => {
                Some(offset as usize)
            }
            _ => None,
        })
        .last()
}

/// `Div::id` and `Div::style` give one offset each, read from a single instruction. The UI tap
/// reads and writes `Interactivity` through them, so `Interactivity::default` has to confirm both.
fn interactivity_offsets(
    img: &BinaryImage<'_>,
    default_steps: &[Step],
    alloc_va: u64,
    div_id_va: u64,
    div_style_mut_va: u64,
) -> Option<(usize, usize)> {
    let offsets = (
        element_id_off(img, div_id_va)?,
        last_load_offset(img, div_style_mut_va)?,
    );
    confirmed_by_default(img, default_steps, alloc_va, offsets).then_some(offsets)
}

/// `Interactivity::default` moves the `Box` it allocates into `base_style` and starts `element_id`
/// as `None` (`0xff`), both through the pointer to the new `Interactivity`.
fn confirmed_by_default(
    img: &BinaryImage<'_>,
    steps: &[Step],
    alloc_va: u64,
    (element_id, style): (usize, usize),
) -> bool {
    let Some((inter, boxed)) = boxed_field(img, steps, alloc_va) else {
        return false;
    };
    boxed == style as i64 && stores_none(img.arch, steps, inter, element_id as i64)
}

/// `(base, offset)` of the only field the pointer from the first call to `alloc_va` is stored
/// into, tracking register copies and stack spills across `StyleRefinement::default` / `memcpy`
/// until no tracked register or stack slot remains.
fn boxed_field(img: &BinaryImage<'_>, steps: &[Step], alloc_va: u64) -> Option<(u8, i64)> {
    let call = steps.iter().position(|s| {
        matches!(s.op, StepOp::Call { target } if resolve_real_call(img, target) == Some(alloc_va))
    })?;
    let mut ptr_regs: HashSet<u8> = HashSet::from([RET_REG]);
    let mut ptr_slots: HashSet<(u8, i64)> = HashSet::new();
    let mut fields = Vec::new();
    for s in &steps[call + 1..] {
        match s.op {
            StepOp::Store {
                reg: Some(r),
                base,
                offset,
                size: 8,
                ..
            } if ptr_regs.contains(&r) => {
                if func_decode::is_stack_reg(img.arch, base) {
                    ptr_slots.insert((base, offset));
                } else {
                    fields.push((base, offset));
                }
            }
            StepOp::Store {
                base,
                offset,
                size: 8,
                ..
            } if func_decode::is_stack_reg(img.arch, base) => {
                ptr_slots.remove(&(base, offset));
            }
            StepOp::Load {
                reg,
                base,
                offset,
                size: 8,
            } if func_decode::is_stack_reg(img.arch, base) => {
                if ptr_slots.contains(&(base, offset)) {
                    ptr_regs.insert(reg);
                } else {
                    ptr_regs.remove(&reg);
                }
            }
            StepOp::MovReg { rd, rm } => {
                if ptr_regs.contains(&rm) {
                    ptr_regs.insert(rd);
                } else {
                    ptr_regs.remove(&rd);
                }
            }
            StepOp::MovImm { reg, .. } | StepOp::Load { reg, .. } | StepOp::Addr { reg, .. } => {
                ptr_regs.remove(&reg);
            }
            StepOp::AddImm { rd, .. } => {
                ptr_regs.remove(&rd);
            }
            StepOp::Call { .. } => {
                ptr_regs.retain(|&r| listeners::is_callee_saved_for_abi(img, r));
            }
            StepOp::Jump { .. } | StepOp::Ret => break,
            _ => {}
        }
        if ptr_regs.is_empty() && ptr_slots.is_empty() {
            break;
        }
    }
    match fields[..] {
        [field] => Some(field),
        _ => None,
    }
}

/// Whether `steps` write `None` (`0xff`) into the byte at `base + offset`.
fn stores_none(arch: Arch, steps: &[Step], base: u8, offset: i64) -> bool {
    let through_base: Vec<Step> = steps
        .iter()
        .copied()
        .filter(|s| !matches!(s.op, StepOp::Store { base: b, .. } if b != base))
        .collect();
    constant_stores(arch, &through_base)
        .get(&(offset, 1))
        .is_some_and(|v| v & 0xff == 0xff)
}

/// `Div::new` calls `Interactivity::default`, the only callee that fills dozens of fields.
fn interactivity_default(img: &BinaryImage<'_>, div_new_va: u64) -> Option<Vec<Step>> {
    func_decode::decode_func_at(img, div_new_va)
        .iter()
        .find_map(|s| {
            let StepOp::Call { target } = s.op else {
                return None;
            };
            let steps = func_decode::decode_func_at(img, resolve_real_call(img, target)?);
            (constant_stores(img.arch, &steps).len() >= 40).then_some(steps)
        })
}

pub(super) fn style_box_size(
    img: &BinaryImage<'_>,
    div_new_va: u64,
    style_off: usize,
) -> Option<usize> {
    let steps = interactivity_default(img, div_new_va)?;
    let alloc_va = alloc_call(img, &steps)?;
    if boxed_field(img, &steps, alloc_va)?.1 != style_off as i64 {
        return None;
    }
    let (arg0, arg1) = (func_decode::arg0_reg(img), func_decode::arg1_reg(img));
    let mut sizes = steps
        .windows(3)
        .filter_map(|w| match [w[0].op, w[1].op, w[2].op] {
            [StepOp::MovImm {
                reg: a,
                value: size,
            }, StepOp::MovImm { reg: b, value: 8 }, StepOp::Call { target }]
                if a == arg0 && b == arg1 && resolve_real_call(img, target) == Some(alloc_va) =>
            {
                usize::try_from(size).ok()
            }
            _ => None,
        });
    let size = sizes.next()?;
    sizes.next().is_none().then_some(size)
}

/// Target of the first `__rust_alloc(size, 8)`: two constant arguments right before a call.
fn alloc_call(img: &BinaryImage<'_>, steps: &[Step]) -> Option<u64> {
    let (arg0, arg1) = (func_decode::arg0_reg(img), func_decode::arg1_reg(img));
    steps
        .windows(3)
        .find_map(|w| match [w[0].op, w[1].op, w[2].op] {
            [StepOp::MovImm {
                reg: a,
                value: size,
            }, StepOp::MovImm { reg: b, value: 8 }, StepOp::Call { target }]
                if a == arg0 && b == arg1 && (0x40..0x1000).contains(&size) =>
            {
                resolve_real_call(img, target)
            }
            _ => None,
        })
}

/// Registers every supported ABI keeps across a call.
fn is_callee_saved(arch: Arch, reg: u8) -> bool {
    match arch {
        Arch::Arm64 => (19..=28).contains(&reg),
        Arch::X64 => matches!(reg, 3 | 12..=15),
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_listeners;
