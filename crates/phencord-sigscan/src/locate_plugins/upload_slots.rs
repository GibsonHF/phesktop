//! Line-free upload-slot request builder locators (`AnonymiseFileNames`).
//!
//! Locates the primary 6-field upload-slot builder (`{ id, filename, file_size, is_clip,
//! original_content_type, title }`), its optional compact sibling (`{ id, filename, file_size }`),
//! the `PendingUpload.filename` field offset, and the 4 Discord-allocator map helpers.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::func_decode::{
    decode_func, decode_func_at, find_callers, func_calls, is_stack_reg, through_outlined, Step,
    StepOp,
};
use crate::image::BinaryImage;

#[derive(Default)]
pub(super) struct UploadSlotResolved {
    pub(super) primary_rva: Option<u64>,
    pub(super) alt_rva: Option<u64>,
    pub(super) filename_off: Option<usize>,
    pub(super) string_from_rva: Option<u64>,
    pub(super) value_from_str_rva: Option<u64>,
    pub(super) map_insert_rva: Option<u64>,
    pub(super) drop_opt_val_rva: Option<u64>,
    pub(super) insert_returns_full: bool,
    pub(super) drop_is_bare_value: bool,
}

pub(super) fn locate_upload_slot_builders(
    img: &BinaryImage<'_>,
    upload_hits: &BTreeMap<u64, u8>,
) -> UploadSlotResolved {
    // 1. `2.0.101081`: requires `original_content_type` (1) + `is_clip` (2) + `file_size` (4).
    let mut candidates: Vec<(u64, UploadSlotResolved)> = Vec::new();
    for (&fn_va, &mask) in upload_hits {
        if (mask & 0b0111) != 0b0111 {
            continue;
        }
        let Some(fr) = img.find_function(fn_va) else {
            continue;
        };
        let sz = fr.end.saturating_sub(fr.start);
        if !(0x180..=0x1200).contains(&sz) {
            continue;
        }
        if let Some(decoded) = decode_upload_builder(img, fn_va) {
            candidates.push((fn_va, decoded));
        }
    }
    if candidates.len() == 1 {
        let (primary_va, mut resolved) = candidates.into_iter().next().unwrap();
        resolved.alt_rva = locate_upload_slot_alt(img, primary_va, &resolved);
        return resolved;
    }

    // 2. `2.0.101686+`: `is_clip` is absent from the upload-slot request builder and `"id"` /
    // `"filename"` (and on x86-64 `"file_size"`) are constructed inline with immediate stores.
    let mut inline_cands: Vec<(u64, UploadSlotResolved)> = Vec::new();
    for (&fn_va, &mask) in upload_hits {
        if (mask & 0b0001) == 0 {
            continue;
        }
        let Some(fr) = img.find_function(fn_va) else {
            continue;
        };
        let sz = fr.end.saturating_sub(fr.start);
        if !(0x180..=0x1200).contains(&sz) {
            continue;
        }
        if let Some(decoded) = decode_upload_builder_inline(img, fn_va) {
            inline_cands.push((fn_va, decoded));
        }
    }
    if inline_cands.len() != 1 {
        return UploadSlotResolved::default();
    }
    let (primary_va, mut resolved) = inline_cands.into_iter().next().unwrap();
    resolved.alt_rva = locate_upload_slot_alt(img, primary_va, &resolved);
    resolved
}

/// Decodes `2.0.101686+` upload-slot builders where `"id"` (`0x6469 = 25705`) and `"filename"`
/// (`0x6966 = 26982` or `u64::from_le_bytes(*b"filename")`) are constructed inline with
/// `RawVec::try_allocate_in` instead of calling `String::from_str`.
fn decode_upload_builder_inline(img: &BinaryImage<'_>, fn_va: u64) -> Option<UploadSlotResolved> {
    const ID_IMM16: u64 = u16::from_le_bytes(*b"id") as u64;
    const FI_IMM16: u64 = u16::from_le_bytes(*b"fi") as u64;
    const FILENAME_IMM64: u64 = u64::from_le_bytes(*b"filename");

    let steps = decode_func_at(img, fn_va);
    let id_i = steps.iter().position(|s| {
        matches!(
            s.op,
            StepOp::MovImm { value, .. } if value == ID_IMM16
        ) || matches!(
            s.op,
            StepOp::Store { imm: Some(value), .. } if value == ID_IMM16
        )
    })?;
    let fn_i = steps[id_i + 1..]
        .iter()
        .position(|s| {
            matches!(
                s.op,
                StepOp::MovImm { value, .. } if value == FI_IMM16 || value == FILENAME_IMM64
            ) || matches!(
                s.op,
                StepOp::Store { imm: Some(value), .. } if value == FI_IMM16 || value == FILENAME_IMM64
            )
        })
        .map(|rel| id_i + 1 + rel)?;

    let id_calls: Vec<(usize, u64)> = steps[id_i + 1..fn_i]
        .iter()
        .enumerate()
        .filter_map(|(rel, s)| match s.op {
            StepOp::Call { target } => {
                let resolved = through_outlined(img, target);
                (!is_outlined_leaf_ret(img, resolved)).then_some((id_i + 1 + rel, resolved))
            }
            _ => None,
        })
        .collect();
    if id_calls.len() < 3 {
        return None;
    }
    // After `"id"` immediate store: `[0]=Value::from_str`, `[1]=Map::insert[_full]`, `[2]=drop`.
    let val_from_str = id_calls[0].1;
    let (ins_idx, map_insert) = id_calls[1];
    let (drop_idx, drop_opt_val) = id_calls[2];

    let mut fn_calls_after = Vec::new();
    let mut filename_off = None;
    for s in &steps[fn_i + 1..] {
        match s.op {
            StepOp::Call { target } => {
                let resolved = through_outlined(img, target);
                if is_outlined_leaf_ret(img, resolved) {
                    continue;
                }
                fn_calls_after.push(resolved);
                if fn_calls_after.len() >= 3 {
                    break;
                }
            }
            StepOp::AddImm { rn, imm, .. }
                if fn_calls_after.is_empty()
                    && filename_off.is_none()
                    && !is_stack_reg(img.arch, rn)
                    && (0x10..=0x1000).contains(&imm) =>
            {
                filename_off = Some(imm as usize);
            }
            _ => {}
        }
    }
    if fn_calls_after.len() < 3 || fn_calls_after[1] != map_insert || fn_calls_after[2] != drop_opt_val
    {
        return None;
    }
    let (insert_returns_full, drop_is_bare_value) =
        detect_upload_return_layout(img, &steps, ins_idx, drop_idx, map_insert);

    Some(UploadSlotResolved {
        primary_rva: Some(img.va_to_rva(fn_va)),
        alt_rva: None,
        filename_off: Some(filename_off?),
        string_from_rva: None,
        value_from_str_rva: Some(img.va_to_rva(val_from_str)),
        map_insert_rva: Some(img.va_to_rva(map_insert)),
        drop_opt_val_rva: Some(img.va_to_rva(drop_opt_val)),
        insert_returns_full,
        drop_is_bare_value,
    })
}

/// Detects whether `map_insert` returns `IndexMap::insert_full`'s `(usize, Option<Value>)` tuple
/// (with `Option<Value>` at byte offset `+8`) and whether `drop_fn` is bare
/// `drop_in_place::<Value>` (gated by an inline `Option::None` check in the caller).
fn detect_upload_return_layout(
    img: &BinaryImage<'_>,
    caller_steps: &[Step],
    ins_idx: usize,
    drop_idx: usize,
    map_insert_va: u64,
) -> (bool, bool) {
    let drop_is_bare_value = ins_idx < drop_idx
        && caller_steps[ins_idx + 1..drop_idx]
            .iter()
            .any(|s| matches!(s.op, StepOp::CondBranch));
    let insert_steps = decode_func_at(img, map_insert_va);
    // `IndexMap::insert_full` hashes with `self.hash_builder` at `map + 0x38` and forwards `sret`
    // directly (`(usize, Option<Value>)`), whereas `Map::insert` wraps `insert_full` without `+0x38`.
    let insert_hashes_builder = insert_steps.iter().take(16).any(|s| {
        matches!(
            s.op,
            StepOp::AddImm { rn, imm: 0x38, .. } if !is_stack_reg(img.arch, rn)
        )
    });
    let sret_reg = crate::func_decode::sret_reg(img);
    let sret = caller_steps[ins_idx.saturating_sub(10)..ins_idx]
        .iter()
        .rev()
        .find_map(|s| match s.op {
            StepOp::AddImm { rd, rn, imm } if rd == sret_reg => Some((rn, imm)),
            _ => None,
        });
    let caller_skips_index = sret.is_some_and(|(sb, so)| {
        ins_idx < drop_idx
            && caller_steps[ins_idx + 1..drop_idx].iter().any(|s| match s.op {
                StepOp::AddImm { rn, imm, .. } => rn == sb && imm == so + 8,
                StepOp::Load { base, offset, .. } => base == sb && (offset == so + 8 || offset == so + 0x48),
                _ => false,
            })
    });
    (insert_hashes_builder || caller_skips_index, drop_is_bare_value)
}

fn decode_upload_builder(img: &BinaryImage<'_>, fn_va: u64) -> Option<UploadSlotResolved> {
    let steps = decode_func_at(img, fn_va);
    let mut id_idx = None;
    let mut filename_idx = None;
    for (idx, s) in steps.iter().enumerate() {
        let StepOp::Addr { target, .. } = s.op else {
            continue;
        };
        let Some(bytes) = img.read_va(target, 24) else {
            continue;
        };
        if id_idx.is_none() && matches_key_at(img, &steps[idx..], bytes, b"id") {
            id_idx = Some(idx);
        } else if id_idx.is_some()
            && filename_idx.is_none()
            && matches_key_at(img, &steps[idx..], bytes, b"filename")
        {
            filename_idx = Some(idx);
            break;
        }
    }
    let (id_i, fn_i) = (id_idx?, filename_idx?);

    let id_calls: Vec<(usize, u64)> = steps[id_i..fn_i]
        .iter()
        .enumerate()
        .filter_map(|(rel, s)| match s.op {
            StepOp::Call { target } => {
                let resolved = through_outlined(img, target);
                (!is_outlined_leaf_ret(img, resolved)).then_some((id_i + rel, resolved))
            }
            _ => None,
        })
        .collect();
    if id_calls.len() < 4 {
        return None;
    }
    let (str_from, val_from_str) = (id_calls[0].1, id_calls[1].1);
    let (ins_idx, map_insert) = id_calls[2];
    let (drop_idx, drop_opt_val) = id_calls[3];

    // Cross-check the `"filename"` insertion uses the exact same `String::from_str`, `Map::insert`,
    // and `drop_in_place::<Option<Value>>`, and decode the non-stack `filename: String` field offset.
    let mut fn_calls_after = Vec::new();
    let mut filename_off = None;
    for s in &steps[fn_i + 1..] {
        match s.op {
            StepOp::Call { target } => {
                let resolved = through_outlined(img, target);
                if is_outlined_leaf_ret(img, resolved) {
                    continue;
                }
                fn_calls_after.push(resolved);
                if fn_calls_after.len() >= 4 {
                    break;
                }
            }
            StepOp::AddImm { rn, imm, .. }
                if fn_calls_after.len() == 1
                    && filename_off.is_none()
                    && !is_stack_reg(img.arch, rn)
                    && (0x10..=0x1000).contains(&imm) =>
            {
                filename_off = Some(imm as usize);
            }
            _ => {}
        }
    }
    if fn_calls_after.len() < 4
        || fn_calls_after[0] != str_from
        || fn_calls_after[2] != map_insert
        || fn_calls_after[3] != drop_opt_val
    {
        return None;
    }

    let (insert_returns_full, drop_is_bare_value) =
        detect_upload_return_layout(img, &steps, ins_idx, drop_idx, map_insert);

    Some(UploadSlotResolved {
        primary_rva: Some(img.va_to_rva(fn_va)),
        alt_rva: None,
        filename_off: Some(filename_off?),
        string_from_rva: Some(img.va_to_rva(str_from)),
        value_from_str_rva: Some(img.va_to_rva(val_from_str)),
        map_insert_rva: Some(img.va_to_rva(map_insert)),
        drop_opt_val_rva: Some(img.va_to_rva(drop_opt_val)),
        insert_returns_full,
        drop_is_bare_value,
    })
}

/// Returns `true` if `fn_va` is a tiny compiler-outlined leaf helper (`size <= 32`, zero
/// `Call`/`Jump`/`CondBranch` instructions, terminating in `Ret`).
fn is_outlined_leaf_ret(img: &BinaryImage<'_>, fn_va: u64) -> bool {
    let Some(range) = img.find_function(fn_va) else {
        return false;
    };
    let effective_start = fn_va.max(range.start);
    let size = range.end.saturating_sub(effective_start);
    if size == 0 || size > 32 {
        return false;
    }
    let steps = decode_func(img, effective_start, range.end);
    let mut saw_ret = false;
    for s in &steps {
        match s.op {
            StepOp::Call { .. } | StepOp::Jump { .. } | StepOp::CondBranch => return false,
            StepOp::Ret => {
                saw_ret = true;
                break;
            }
            _ => {}
        }
    }
    saw_ret
}

/// Inspects up to 4 chained tiny tail-jump thunks starting at `target` for `MovImm { value: want_len }`,
/// handling LLVM ARM64 outlined `mov w1, #len; b real_fn` stubs reached via branch islands.
fn outlined_thunk_has_len_imm(img: &BinaryImage<'_>, mut target: u64, want_len: u64) -> bool {
    for _ in 0..4 {
        let Some(range) = img.find_function(target) else {
            break;
        };
        let effective_start = target.max(range.start);
        let size = range.end.saturating_sub(effective_start);
        if size == 0 || size > 32 {
            break;
        }
        let steps = decode_func(img, effective_start, range.end);
        let mut next_tail = None;
        for (i, s) in steps.iter().enumerate() {
            if i > 6 {
                break;
            }
            match s.op {
                StepOp::MovImm { value, .. } if value == want_len => return true,
                StepOp::Jump { target: dst } => {
                    next_tail = Some(dst);
                    break;
                }
                StepOp::Call { .. } | StepOp::Ret | StepOp::CondBranch => return false,
                _ => {}
            }
        }
        match next_tail {
            Some(dst) if dst != target => target = dst,
            _ => break,
        }
    }
    false
}

fn is_key_boundary(rest: &[u8], merged_next: &[u8]) -> bool {
    rest.is_empty()
        || rest[0] == 0
        || rest.starts_with(merged_next)
        || (!rest[0].is_ascii_alphanumeric() && rest[0] != b'_')
}

/// Checks that `bytes` begins with `key` and either has a matching length immediate (inline or
/// inside an outlined tail-jump thunk before the following call) or ends at a key boundary.
fn matches_key_at(img: &BinaryImage<'_>, tail: &[Step], bytes: &[u8], key: &[u8]) -> bool {
    if !bytes.starts_with(key) {
        return false;
    }
    let want_len = key.len() as u64;
    let mut next_call = None;
    for s in tail.iter().skip(1).take(6) {
        match s.op {
            StepOp::MovImm { value, .. } if value == want_len => return true,
            StepOp::Call { target } => {
                next_call = Some(target);
                break;
            }
            _ => {}
        }
    }
    if next_call.is_some_and(|t| outlined_thunk_has_len_imm(img, t, want_len)) {
        return true;
    }
    let rest = &bytes[key.len()..];
    match key {
        b"id" => is_key_boundary(rest, b"filename"),
        b"filename" => is_key_boundary(rest, b"file_size"),
        _ => true,
    }
}

fn is_filename_key_literal(img: &BinaryImage<'_>, tail: &[Step], bytes: &[u8]) -> bool {
    matches_key_at(img, tail, bytes, b"filename")
}

fn locate_upload_slot_alt(
    img: &BinaryImage<'_>,
    primary_va: u64,
    primary: &UploadSlotResolved,
) -> Option<u64> {
    let str_from_va = primary
        .string_from_rva
        .and_then(|r| img.base_va.checked_add(r));
    let map_insert_va = img.base_va.checked_add(primary.map_insert_rva?)?;
    let drop_opt_va = img.base_va.checked_add(primary.drop_opt_val_rva?)?;
    let expected_off = primary.filename_off? as i64;
    const FI_IMM16: u64 = u16::from_le_bytes(*b"fi") as u64;
    const FILENAME_IMM64: u64 = u64::from_le_bytes(*b"filename");

    let mut caller_funcs: BTreeSet<u64> = BTreeSet::new();
    for (site_va, _) in find_callers(img, &HashSet::from([primary_va])) {
        if let Some(fr) = img.find_function(site_va) {
            caller_funcs.insert(fr.start);
        }
    }
    let mut alts: BTreeSet<u64> = BTreeSet::new();
    for caller in caller_funcs {
        let Some(fr) = img.find_function(caller) else {
            continue;
        };
        for (_, dst) in func_calls(img, fr.start, fr.end) {
            if dst == primary_va {
                continue;
            }
            let Some(dfr) = img.find_function(dst) else {
                continue;
            };
            let sz = dfr.end.saturating_sub(dfr.start);
            if !(0x100..=0x800).contains(&sz) {
                continue;
            }
            let steps = decode_func_at(img, dst);
            let mut has_str = str_from_va.is_none();
            let mut has_ins = false;
            let mut has_drop = false;
            let mut has_fn_off = false;
            let mut has_fn_key = false;
            for (idx, s) in steps.iter().enumerate() {
                match s.op {
                    StepOp::Call { target } => {
                        let resolved = through_outlined(img, target);
                        if let Some(sv) = str_from_va {
                            has_str |= resolved == sv;
                        }
                        has_ins |= resolved == map_insert_va;
                        has_drop |= resolved == drop_opt_va;
                    }
                    StepOp::Addr { target, .. } => {
                        if let Some(b) = img.read_va(target, 24) {
                            if is_filename_key_literal(img, &steps[idx..], b) {
                                has_fn_key = true;
                            }
                        }
                    }
                    StepOp::MovImm { value, .. }
                        if str_from_va.is_none() && (value == FI_IMM16 || value == FILENAME_IMM64) =>
                    {
                        has_fn_key = true;
                    }
                    StepOp::AddImm { rn, imm, .. }
                        if !is_stack_reg(img.arch, rn) && imm == expected_off =>
                    {
                        has_fn_off = true;
                    }
                    _ => {}
                }
            }
            if has_str && has_ins && has_drop && has_fn_off && has_fn_key {
                alts.insert(dst);
            }
        }
    }
    (alts.len() == 1)
        .then(|| alts.into_iter().next())
        .flatten()
        .map(|va| img.va_to_rva(va))
}
