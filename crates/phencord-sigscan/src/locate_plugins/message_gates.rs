//! Line-free signature locators for client jump gates (`NoUnblockToJump`), forum post outgoing
//! message serialization, and attachment upload-slot request builders (`AnonymiseFileNames`).
//!
//! Every locator anchors exclusively on string literals, call-graph structure, and vtable layouts
//! without any source file line-number anchors.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::func_decode::{decode_func_at, find_callers, func_calls, through_outlined, StepOp};
use crate::image::{BinaryImage, CodeRef};

use super::upload_slots::locate_upload_slot_builders;
use super::upload_tiles::{locate_upload_id_off, locate_upload_spawn};

/// Line-free signatures for jump gates, forum post serialization, and upload-slot requests.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MessageGateSigs {
    /// `build_jump_alert_copy` (builds blocked/ignored/spam jump alert copy).
    pub jump_alert_rva: Option<u64>,
    /// `show_jump_gate_dialog` (unique caller of `jump_alert_rva`, displays the modal or skips it).
    pub jump_gate_rva: Option<u64>,
    /// `defer_confirm_cb(app, confirm_data, confirm_vt)` invoked to execute a confirmed jump.
    pub jump_confirm_defer_rva: Option<u64>,
    /// Forum post serializer (`CreateForumPostRequest -> Result<Value, Error>`).
    pub forum_post_to_value_rva: Option<u64>,
    /// Full upload-slot request builder (`{ id, filename, file_size, is_clip, ... }`).
    pub upload_slot_req_rva: Option<u64>,
    /// Compact upload-slot request builder (`{ id, filename, file_size }`) when split by the compiler.
    pub upload_slot_req_alt_rva: Option<u64>,
    /// Byte offset of `filename: String` inside the pending upload struct passed to upload-slot builders.
    pub upload_filename_off: Option<usize>,
    pub upload_id_off: Option<usize>,
    pub upload_spawn_rva: Option<u64>,
    /// Discord `String::from_str(out, ptr, len)` decoded from `upload_slot_req_rva`.
    pub upload_string_from_rva: Option<u64>,
    /// Discord `serde_json::Value::from_str(out, ptr, len)` decoded from `upload_slot_req_rva`.
    pub upload_value_from_str_rva: Option<u64>,
    /// Discord `serde_json::Map::insert(out_opt, map, key, val)` decoded from `upload_slot_req_rva`.
    pub upload_map_insert_rva: Option<u64>,
    /// Discord `drop_in_place::<Option<Value>>` (or bare `drop_in_place::<Value>` when
    /// `upload_drop_is_bare_value` is `true`) decoded from `upload_slot_req_rva`.
    pub upload_drop_opt_val_rva: Option<u64>,
    /// `true` when `upload_map_insert_rva` is `IndexMap::insert_full` returning
    /// `(usize, Option<Value>)` (`0x50` bytes, `Option<Value>` at `+8`), `false` for
    /// `Map::insert` returning `Option<Value>` (`0x48` bytes at `+0`).
    pub upload_insert_returns_full: bool,
    /// `true` when `upload_drop_opt_val_rva` is bare `drop_in_place::<Value>` (caller must
    /// skip dropping when the `Option<Value>` niche word equals `u64::MAX`).
    pub upload_drop_is_bare_value: bool,
}

impl MessageGateSigs {
    /// Whether the jump-gate bypass detour has every required symbol (`jump_gate_rva` + `jump_confirm_defer_rva`).
    pub const fn has_jump_gate(&self) -> bool {
        self.jump_gate_rva.is_some() && self.jump_confirm_defer_rva.is_some()
    }

    /// Whether the upload-slot filename rewrite detour has its primary target, field offset, and
    /// Discord-allocator helpers.
    pub const fn has_upload_slot_rename(&self) -> bool {
        self.has_upload_slot_rename_with_alloc(false)
    }

    /// Whether upload-slot filename renaming can run, allowing `upload_string_from_rva == None`
    /// (`2.0.101686+`, inlined `String::from`) when Discord's `__rust_alloc` is available.
    pub const fn has_upload_slot_rename_with_alloc(&self, has_discord_alloc: bool) -> bool {
        self.upload_slot_req_rva.is_some()
            && self.upload_filename_off.is_some()
            && (self.upload_string_from_rva.is_some() || has_discord_alloc)
            && self.upload_value_from_str_rva.is_some()
            && self.upload_map_insert_rva.is_some()
            && self.upload_drop_opt_val_rva.is_some()
    }
}

/// Rodata string VAs collected upfront to share the single batched `.text` scan pass.
pub(crate) struct MessageGateAnchors {
    unblock_title_vas: HashSet<u64>,
    unblock_body_vas: HashSet<u64>,
    unignore_title_vas: HashSet<u64>,
    spam_title_vas: HashSet<u64>,
    forum_att_ptr_vas: HashSet<u64>,
    forum_auto_archive_vas: HashSet<u64>,
    forum_applied_tags_vas: HashSet<u64>,
    upload_orig_ct_vas: HashSet<u64>,
    upload_is_clip_vas: HashSet<u64>,
    upload_file_size_vas: HashSet<u64>,
    upload_filename_vas: HashSet<u64>,
    upload_action_bar_vas: HashSet<u64>,
}

impl MessageGateAnchors {
    pub(crate) fn collect(img: &BinaryImage<'_>) -> Self {
        let find = |needle: &[u8]| -> HashSet<u64> {
            img.find_bytes_in_rodata(needle).into_iter().collect()
        };
        Self {
            unblock_title_vas: find(b"UNBLOCK_TO_JUMP_TITLE"),
            unblock_body_vas: find(b"UNBLOCK_TO_JUMP_BODY"),
            unignore_title_vas: find(b"UNIGNORE_TO_JUMP_TITLE"),
            spam_title_vas: find(b"JUMP_REJECTED_SPAM_TITLE"),
            forum_att_ptr_vas: find(b"/message/attachments"),
            forum_auto_archive_vas: find(b"auto_archive_duration"),
            forum_applied_tags_vas: find(b"applied_tags"),
            upload_orig_ct_vas: find(b"original_content_type"),
            upload_is_clip_vas: find(b"is_clip"),
            upload_file_size_vas: find(b"file_size"),
            upload_filename_vas: find(b"filename"),
            upload_action_bar_vas: find(b"tile-action-bar"),
        }
    }

    pub(crate) fn extend_targets(&self, out: &mut HashSet<u64>) {
        out.extend(&self.unblock_title_vas);
        out.extend(&self.unblock_body_vas);
        out.extend(&self.unignore_title_vas);
        out.extend(&self.spam_title_vas);
        out.extend(&self.forum_att_ptr_vas);
        out.extend(&self.forum_auto_archive_vas);
        out.extend(&self.forum_applied_tags_vas);
        out.extend(&self.upload_orig_ct_vas);
        out.extend(&self.upload_is_clip_vas);
        out.extend(&self.upload_file_size_vas);
        out.extend(&self.upload_filename_vas);
        out.extend(&self.upload_action_bar_vas);
    }
}

/// Locates all message-gate, forum-post, and upload-slot signatures from the shared code-ref list.
pub(crate) fn locate_message_gates(
    img: &BinaryImage<'_>,
    anchors: &MessageGateAnchors,
    all_refs: &[CodeRef],
    parse_json_value_rva: Option<u64>,
    create_msg_rva: Option<u64>,
    sched_msg_rva: Option<u64>,
) -> MessageGateSigs {
    let mut jump_hits: BTreeMap<u64, u8> = BTreeMap::new();
    let mut forum_att_funcs: BTreeSet<u64> = BTreeSet::new();
    let mut forum_ser_hits: BTreeMap<u64, u8> = BTreeMap::new();
    let mut upload_hits: BTreeMap<u64, u8> = BTreeMap::new();
    let mut action_bar_funcs: BTreeSet<u64> = BTreeSet::new();

    for r in all_refs {
        let Some(range) = img.find_function(r.insn_va) else {
            continue;
        };
        let mut jbit = 0u8;
        if anchors.unblock_title_vas.contains(&r.target_va) {
            jbit |= 1;
        }
        if anchors.unblock_body_vas.contains(&r.target_va) {
            jbit |= 2;
        }
        if anchors.unignore_title_vas.contains(&r.target_va) {
            jbit |= 4;
        }
        if anchors.spam_title_vas.contains(&r.target_va) {
            jbit |= 8;
        }
        if jbit != 0 {
            *jump_hits.entry(range.start).or_insert(0) |= jbit;
        }

        if anchors.forum_att_ptr_vas.contains(&r.target_va) {
            forum_att_funcs.insert(range.start);
        }
        let mut fbit = 0u8;
        if anchors.forum_auto_archive_vas.contains(&r.target_va) {
            fbit |= 1;
        }
        if anchors.forum_applied_tags_vas.contains(&r.target_va) {
            fbit |= 2;
        }
        if fbit != 0 {
            *forum_ser_hits.entry(range.start).or_insert(0) |= fbit;
        }

        let mut ubit = 0u8;
        if anchors.upload_orig_ct_vas.contains(&r.target_va) {
            ubit |= 1;
        }
        if anchors.upload_is_clip_vas.contains(&r.target_va) {
            ubit |= 2;
        }
        if anchors.upload_file_size_vas.contains(&r.target_va) {
            ubit |= 4;
        }
        if anchors.upload_filename_vas.contains(&r.target_va) {
            ubit |= 8;
        }
        if ubit != 0 {
            *upload_hits.entry(range.start).or_insert(0) |= ubit;
        }
        if anchors.upload_action_bar_vas.contains(&r.target_va) {
            action_bar_funcs.insert(range.start);
        }
    }

    let (jump_alert_rva, jump_gate_rva, jump_confirm_defer_rva) =
        locate_jump_gate(img, &jump_hits);
    let forum_post_to_value_rva = locate_forum_post_to_value(
        img,
        &forum_att_funcs,
        &forum_ser_hits,
        parse_json_value_rva,
        create_msg_rva,
        sched_msg_rva,
    );
    let mut upload = locate_upload_slot_builders(img, &upload_hits);
    // On x86-64 `2.0.101686`, LLVM copies `"original_content_type"` via RIP-relative `movups`
    // (XMM load) which `find_code_refs` (`lea`-only) does not index; scan XMM loads on miss.
    if upload.primary_rva.is_none()
        && img.arch == crate::image::Arch::X64
        && !anchors.upload_orig_ct_vas.is_empty()
    {
        for site_va in find_x64_xmm_rip_refs(img, &anchors.upload_orig_ct_vas) {
            if let Some(range) = img.find_function(site_va) {
                *upload_hits.entry(range.start).or_insert(0) |= 1;
            }
        }
        upload = locate_upload_slot_builders(img, &upload_hits);
    }

    let upload_id_off = upload
        .filename_off
        .and_then(|off| locate_upload_id_off(img, &action_bar_funcs, off));

    MessageGateSigs {
        jump_alert_rva,
        jump_gate_rva,
        jump_confirm_defer_rva,
        forum_post_to_value_rva,
        upload_slot_req_rva: upload.primary_rva,
        upload_slot_req_alt_rva: upload.alt_rva,
        upload_filename_off: upload.filename_off,
        upload_id_off,
        upload_spawn_rva: upload_id_off
            .and_then(|off| locate_upload_spawn(img, off))
            .map(|va| img.va_to_rva(va)),
        upload_string_from_rva: upload.string_from_rva,
        upload_value_from_str_rva: upload.value_from_str_rva,
        upload_map_insert_rva: upload.map_insert_rva,
        upload_drop_opt_val_rva: upload.drop_opt_val_rva,
        upload_insert_returns_full: upload.insert_returns_full,
        upload_drop_is_bare_value: upload.drop_is_bare_value,
    }
}

fn locate_jump_gate(
    img: &BinaryImage<'_>,
    jump_hits: &BTreeMap<u64, u8>,
) -> (Option<u64>, Option<u64>, Option<u64>) {
    let max_bits = jump_hits
        .values()
        .map(|m| m.count_ones())
        .max()
        .unwrap_or(0);
    if max_bits < 2 {
        return (None, None, None);
    }
    let alert_matches: Vec<u64> = jump_hits
        .iter()
        .filter(|&(_, m)| m.count_ones() == max_bits)
        .map(|(&va, _)| va)
        .collect();
    if alert_matches.len() != 1 {
        return (None, None, None);
    }
    let alert_va = alert_matches[0];
    let jump_alert_rva = Some(img.va_to_rva(alert_va));

    let callers = find_callers(img, &HashSet::from([alert_va]));
    let mut caller_funcs: BTreeSet<u64> = BTreeSet::new();
    for (site_va, _) in callers {
        if let Some(fr) = img.find_function(site_va) {
            if fr.start != alert_va {
                caller_funcs.insert(fr.start);
            }
        }
    }
    let gate_va = if caller_funcs.len() == 1 {
        caller_funcs.into_iter().next()
    } else {
        let non_tiny: Vec<u64> = caller_funcs
            .into_iter()
            .filter(|&va| {
                img.find_function(va)
                    .is_some_and(|fr| fr.end.saturating_sub(fr.start) >= 0x80)
            })
            .collect();
        (non_tiny.len() == 1).then(|| non_tiny[0])
    };
    let Some(gate_va) = gate_va else {
        return (jump_alert_rva, None, None);
    };
    let jump_gate_rva = Some(img.va_to_rva(gate_va));
    let jump_confirm_defer_rva = decode_jump_confirm_defer(img, gate_va);
    (jump_alert_rva, jump_gate_rva, jump_confirm_defer_rva)
}

/// Inspects `Fn` vtables referenced inside `show_jump_gate_dialog` to locate the small
/// `defer_confirm_cb(app, confirm_data, confirm_vt)` tail-callee of the confirm button handler.
fn decode_jump_confirm_defer(img: &BinaryImage<'_>, gate_va: u64) -> Option<u64> {
    let steps = decode_func_at(img, gate_va);
    let mut vtable_candidates: BTreeSet<u64> = BTreeSet::new();
    for s in &steps {
        if let StepOp::Addr { target, .. } = s.op {
            vtable_candidates.insert(target);
        }
    }

    let mut defer_targets: BTreeSet<u64> = BTreeSet::new();
    for vt_va in vtable_candidates {
        let Some(cb_va) = fn_vtable_call_mut(img, vt_va) else {
            continue;
        };
        let Some(cb_range) = img.find_function(cb_va) else {
            continue;
        };
        let cb_steps = decode_func_at(img, cb_va);
        for s in &cb_steps {
            if let StepOp::Jump { target } = s.op {
                if target < cb_range.start || target >= cb_range.end {
                    let dst = through_outlined(img, target);
                    if is_defer_confirm_helper(img, dst) {
                        defer_targets.insert(dst);
                    }
                }
            }
        }
    }

    (defer_targets.len() == 1)
        .then(|| defer_targets.into_iter().next())
        .flatten()
        .map(|va| img.va_to_rva(va))
}

fn read_ptr_at(img: &BinaryImage<'_>, va: u64) -> Option<u64> {
    img.read_ptr(va)
}

fn fn_vtable_call_mut(img: &BinaryImage<'_>, vt_va: u64) -> Option<u64> {
    let raw = img.read_va(vt_va, 48)?;
    let size = u64::from_le_bytes(raw[8..16].try_into().ok()?);
    let align = u64::from_le_bytes(raw[16..24].try_into().ok()?);
    if !(0x10..=0x400).contains(&size) || !align.is_power_of_two() || align > 16 {
        return None;
    }
    let drop_fn = read_ptr_at(img, vt_va)?;
    let call_once = read_ptr_at(img, vt_va + 24)?;
    let call_mut = read_ptr_at(img, vt_va + 32)?;
    let call_fn = read_ptr_at(img, vt_va + 40)?;
    let in_text = |va: u64| img.text.contains_va(va);
    if !in_text(drop_fn) || !in_text(call_once) || !in_text(call_mut) || !in_text(call_fn) {
        return None;
    }
    (call_mut == call_fn).then_some(call_mut)
}

fn is_defer_confirm_helper(img: &BinaryImage<'_>, fn_va: u64) -> bool {
    let Some(fr) = img.find_function(fn_va) else {
        return false;
    };
    let size = fr.end.saturating_sub(fr.start);
    if !(0x20..=0x180).contains(&size) {
        return false;
    }
    let steps = decode_func_at(img, fn_va);
    let has_alloc_call = steps.iter().any(|s| matches!(s.op, StepOp::Call { .. }));
    let has_tail_jump = steps.iter().any(|s| match s.op {
        StepOp::Jump { target } => target < fr.start || target >= fr.end,
        _ => false,
    });
    has_alloc_call && has_tail_jump
}

fn locate_forum_post_to_value(
    img: &BinaryImage<'_>,
    forum_att_funcs: &BTreeSet<u64>,
    forum_ser_hits: &BTreeMap<u64, u8>,
    parse_json_value_rva: Option<u64>,
    create_msg_rva: Option<u64>,
    sched_msg_rva: Option<u64>,
) -> Option<u64> {
    let parse_va = parse_json_value_rva.and_then(|r| img.base_va.checked_add(r));
    let forum_ser_funcs: HashSet<u64> = forum_ser_hits
        .iter()
        .filter(|&(_, m)| *m == 0b11)
        .map(|(&va, _)| va)
        .collect();

    let is_forum_serializer = |va: u64| -> bool {
        let rva = img.va_to_rva(va);
        if Some(rva) == create_msg_rva || Some(rva) == sched_msg_rva {
            return false;
        }
        let Some(fr) = img.find_function(va) else {
            return false;
        };
        if !(0x60..=0x400).contains(&fr.end.saturating_sub(fr.start)) {
            return false;
        }
        let calls = func_calls(img, fr.start, fr.end);
        let calls_parse = parse_va.is_none_or(|pva| calls.iter().any(|&(_, dst)| dst == pva));
        let calls_forum_ser =
            forum_ser_funcs.is_empty() || calls.iter().any(|&(_, dst)| forum_ser_funcs.contains(&dst));
        calls_parse && calls_forum_ser
    };

    let mut matches: BTreeSet<u64> = BTreeSet::new();
    for &att_fn in forum_att_funcs {
        let Some(fr) = img.find_function(att_fn) else {
            continue;
        };
        for (_, dst) in func_calls(img, fr.start, fr.end) {
            if is_forum_serializer(dst) {
                matches.insert(dst);
            }
        }
    }
    if matches.len() == 1 {
        return matches.into_iter().next().map(|va| img.va_to_rva(va));
    }

    // Fallback via callers of the `auto_archive_duration` + `applied_tags` serde helper.
    if !forum_ser_funcs.is_empty() {
        let mut fallback: BTreeSet<u64> = BTreeSet::new();
        for (site_va, _) in find_callers(img, &forum_ser_funcs) {
            if let Some(fr) = img.find_function(site_va) {
                if is_forum_serializer(fr.start) {
                    fallback.insert(fr.start);
                }
            }
        }
        if fallback.len() == 1 {
            return fallback.into_iter().next().map(|va| img.va_to_rva(va));
        }
    }
    None
}

fn find_x64_xmm_rip_refs(img: &BinaryImage<'_>, targets: &HashSet<u64>) -> Vec<u64> {
    let mut out = Vec::new();
    let bytes = img.text.bytes;
    let base = img.text.va;
    for i in 0..bytes.len().saturating_sub(7) {
        if bytes[i] == 0x0f && bytes[i + 1] == 0x10 && (bytes[i + 2] & 0xc7) == 0x05 {
            let disp = i32::from_le_bytes(bytes[i + 3..i + 7].try_into().unwrap_or([0; 4]));
            let site = base + i as u64;
            let dst = (site + 7).wrapping_add(disp as i64 as u64);
            if targets.contains(&dst) {
                out.push(site);
            }
        }
    }
    out
}
