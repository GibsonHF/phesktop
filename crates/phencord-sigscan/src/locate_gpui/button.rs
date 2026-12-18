//! `Mana::Button` constructor, field offsets, and `ActionRow` locator anchored on `"phoenix-upload-logs"`.

use std::collections::HashSet;

use crate::func_decode::{self, StepOp};
use crate::image::{BinaryImage, CodeRef};
use crate::locate_settings::resolve_real_call;

use super::decode_handler_offset;

pub(super) struct ButtonSigs {
    pub(super) button_new_va: u64,
    pub(super) action_row_va: u64,
    pub(super) button_on_click_off: usize,
    pub(super) button_variant_off: Option<usize>,
    pub(super) button_scale_off: Option<usize>,
    pub(super) button_icon_off: Option<usize>,
    pub(super) button_icon_only_off: Option<usize>,
    pub(super) button_icon_size_off: Option<usize>,
    pub(super) button_label_off: Option<usize>,
    pub(super) button_min_width_off: Option<usize>,
    pub(super) button_bg_off: Option<usize>,
    pub(super) button_border_off: Option<usize>,
    pub(super) button_fg_off: Option<usize>,
    pub(super) button_hover_fg_off: Option<usize>,
    pub(super) button_height_off: Option<usize>,
    pub(super) button_pad_x_off: Option<usize>,
}

/// 2. Anchor on `"phoenix-upload-logs"` for `Button::new`, `Button::on_click`, field offsets, and `ActionRow`.
pub(super) fn locate_button_and_action_row(
    img: &BinaryImage<'_>,
    upload_logs_vas: &HashSet<u64>,
    refs: &[CodeRef],
    div_new_va: u64,
    div_flex_va: u64,
) -> Result<ButtonSigs, String> {
    let log_ref = refs
        .iter()
        .find(|r| upload_logs_vas.contains(&r.target_va))
        .ok_or_else(|| "phoenix-upload-logs reference not found".to_owned())?;
    let log_fn = img
        .find_function(log_ref.insn_va)
        .ok_or_else(|| "phoenix-upload-logs function bounds not found".to_owned())?;
    let log_steps = func_decode::decode_func(img, log_fn.start, log_fn.end);
    let log_idx = log_steps
        .iter()
        .position(|s| s.va == log_ref.insn_va)
        .ok_or_else(|| "phoenix-upload-logs instruction not decoded".to_owned())?;

    let btn_calls: Vec<(usize, u64)> = log_steps[log_idx + 1..]
        .iter()
        .enumerate()
        .filter_map(|(rel, s)| match s.op {
            StepOp::Call { target } => {
                resolve_real_call(img, target).map(|c| (log_idx + 1 + rel, c))
            }
            _ => None,
        })
        .collect();

    let &(_, button_new_va) = btn_calls
        .first()
        .ok_or_else(|| "Button::new not found after phoenix-upload-logs".to_owned())?;

    // Find `ActionRow`: first call after `Button::new` whose own calls include `div_new` at least
    // twice (outer row + inner button container) with `div_new` first and `div_flex` soon after.
    let (ar_pos, action_row_va) = btn_calls
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(pos, &(_, callee))| {
            let r = img.find_function(callee)?;
            let inner: Vec<u64> = func_decode::decode_func(img, r.start, r.end)
                .into_iter()
                .filter_map(|s| match s.op {
                    StepOp::Call { target } => resolve_real_call(img, target),
                    _ => None,
                })
                .take(24)
                .collect();
            let has_div_new = inner.iter().take(2).any(|&c| c == div_new_va);
            let div_new_count = inner.iter().filter(|&&c| c == div_new_va).count();
            let has_div_flex = inner.iter().take(6).any(|&c| c == div_flex_va);
            (has_div_new && div_new_count >= 2 && has_div_flex).then_some((pos, callee))
        })
        .ok_or_else(|| "ActionRow not found after phoenix-upload-logs".to_owned())?;

    // Find `Button::on_click` between `Button::new` and `ActionRow`.
    let button_on_click_off = btn_calls[1..ar_pos]
        .iter()
        .find_map(|&(_, callee)| decode_handler_offset(img, callee))
        .ok_or_else(|| "Button::on_click offset not decoded".to_owned())?;

    // Decode `Button::variant`, `Button::scale`, `Button::icon`, and style override offsets from `Button::new`.
    let bsteps = func_decode::decode_func_at(img, button_new_va);
    // Track registers aliasing `sret` (`x8` on arm64, `rcx` -> `rax` on Win64, `rdi` -> `rax` on SysV)
    // and registers currently holding `0` (`xor r, r` / `mov r, 0`).
    let mut sret_regs = HashSet::new();
    sret_regs.insert(func_decode::sret_reg(img));
    let mut zero_regs = HashSet::new();
    let mut non_ff_regs = HashSet::new();
    let mut from_ctor = None;
    let mut scale_off = None;
    let mut ffff_reg: Option<u8> = None;
    let mut icon_off: Option<usize> = None;
    let mut zero_u32_offs: Vec<usize> = Vec::new();
    let mut button_label_off: Option<usize> = None;
    let mut neg1_reg: Option<u8> = None;
    let mut button_icon_size_off: Option<usize> = None;

    let from_caller = log_steps[log_idx + 1..btn_calls[ar_pos].0]
        .iter()
        .take(16)
        .find_map(|s| match s.op {
            StepOp::Store {
                base,
                offset,
                size: 1,
                ..
            } if !func_decode::is_stack_reg(img.arch, base)
                && (0x200..0x1000).contains(&offset) =>
            {
                Some(offset as usize)
            }
            _ => None,
        });

    for (idx, s) in bsteps.iter().enumerate() {
        match s.op {
            StepOp::MovReg { rd, rm } => {
                if sret_regs.contains(&rm) {
                    sret_regs.insert(rd);
                } else {
                    sret_regs.remove(&rd);
                }
                if zero_regs.contains(&rm) {
                    zero_regs.insert(rd);
                } else {
                    zero_regs.remove(&rd);
                }
                if non_ff_regs.contains(&rm) {
                    non_ff_regs.insert(rd);
                } else {
                    non_ff_regs.remove(&rd);
                }
            }
            StepOp::MovImm { reg, value } => {
                sret_regs.remove(&reg);
                if value == 0 {
                    zero_regs.insert(reg);
                    non_ff_regs.remove(&reg);
                } else {
                    zero_regs.remove(&reg);
                    if (1..=8).contains(&value) {
                        non_ff_regs.insert(reg);
                    } else {
                        non_ff_regs.remove(&reg);
                    }
                }
                if value == 0xffff {
                    ffff_reg = Some(reg);
                }
                if value == 0xffff_ffff || value == u64::MAX {
                    neg1_reg = Some(reg);
                } else if Some(reg) == neg1_reg {
                    neg1_reg = None;
                }
            }
            StepOp::Load { reg, .. } if reg != 255 => {
                sret_regs.remove(&reg);
                zero_regs.remove(&reg);
                non_ff_regs.remove(&reg);
            }
            StepOp::Store {
                reg,
                base,
                offset,
                size,
                imm,
            } if sret_regs.contains(&base) => {
                let is_zero = imm == Some(0) || reg.is_some_and(|r| zero_regs.contains(&r));
                let is_small_enum = imm.is_some_and(|v| (1..=8).contains(&v))
                    || reg.is_some_and(|r| non_ff_regs.contains(&r));
                if idx < 10
                    && button_label_off.is_none()
                    && size == 8
                    && !is_zero
                    && (0x100..=0x260).contains(&offset)
                {
                    button_label_off = Some((offset as usize) - 0x10);
                }
                if idx < 40
                    && icon_off.is_none()
                    && size == 2
                    && (0x200..0x400).contains(&offset)
                    && (imm == Some(0xffff) || (ffff_reg.is_some() && reg == ffff_reg))
                {
                    icon_off = Some(offset as usize);
                }
                // `variant` (`0`) and `scale` (`2`) sit well past `icon_off + 2` (`icon_only`,
                // which is also stored as `0`). Gate both by `icon_off + 0x10` so `2.0.101686`'s
                // shifted `icon_only = 0x33c` cannot collide with `variant = 0x355` / `scale = 0x34e`.
                let min_flag_off = icon_off.map_or(0x320, |io| (io + 0x10) as i64);
                if idx < 40 && size == 1 && (min_flag_off..=0x380).contains(&offset) {
                    if from_ctor.is_none() && is_zero {
                        from_ctor = Some(offset as usize);
                    } else if scale_off.is_none()
                        && is_small_enum
                        && Some(offset as usize) != from_ctor
                    {
                        scale_off = Some(offset as usize);
                    }
                }
                if size == 4 && is_zero && (0x10..=0x100).contains(&offset) {
                    zero_u32_offs.push(offset as usize);
                }
                let max_icon_sz_off = button_label_off.unwrap_or(0x200) as i64;
                if button_icon_size_off.is_none()
                    && size == 4
                    && (0x100..max_icon_sz_off).contains(&offset)
                    && (imm == Some(0xffff_ffff)
                        || imm == Some(u64::MAX)
                        || (neg1_reg.is_some() && reg == neg1_reg))
                {
                    button_icon_size_off = Some(offset as usize);
                }
            }
            _ => {}
        }
    }

    zero_u32_offs.sort_unstable();
    zero_u32_offs.dedup();

    let (
        button_min_width_off,
        button_bg_off,
        button_border_off,
        button_height_off,
        button_pad_x_off,
    ) = zero_u32_offs
        .iter()
        .copied()
        .find(|&a| {
            a >= 0x20
                && zero_u32_offs.contains(&(a - 0x20))
                && zero_u32_offs.contains(&(a - 0x10))
                && zero_u32_offs.contains(&(a - 0x08))
                && zero_u32_offs.contains(&(a + 0x10))
                && zero_u32_offs.contains(&(a + 0x20))
                && zero_u32_offs.contains(&(a + 0x30))
                && zero_u32_offs.contains(&(a + 0x38))
        })
        .map(|bg| {
            (
                Some(bg - 0x20),
                Some(bg),
                Some(bg + 0x10),
                Some(bg + 0x30),
                Some(bg + 0x38),
            )
        })
        .unwrap_or((None, None, None, None, None));

    let button_variant_off = from_ctor.or_else(|| from_caller.filter(|&o| o < 0x400));
    let button_icon_only_off = icon_off.map(|o| o + 2);
    // Verified in `Button::render`: `bg - 0x10` (`+0x38`) is `Option<Rgba>` foreground icon/text color
    // (`rest/hover/active`), and `bg - 0x08` (`+0x40`) is `Option<Rgba>` hover foreground override.
    let button_fg_off = button_bg_off.and_then(|bg| bg.checked_sub(0x10));
    let button_hover_fg_off = button_bg_off.and_then(|bg| bg.checked_sub(0x08));

    Ok(ButtonSigs {
        button_new_va,
        action_row_va,
        button_on_click_off,
        button_variant_off,
        button_scale_off: scale_off,
        button_icon_off: icon_off,
        button_icon_only_off,
        button_icon_size_off,
        button_label_off,
        button_min_width_off,
        button_bg_off,
        button_border_off,
        button_fg_off,
        button_hover_fg_off,
        button_height_off,
        button_pad_x_off,
    })
}
