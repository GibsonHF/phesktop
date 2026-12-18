//! Locators for the client functions behind the sound and voice plugins.
//!
//! Every locator accepts exactly one candidate. With zero or several candidates the field stays
//! empty, so a plugin reports a missing hook instead of detouring the wrong function.

use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::func_decode::{self, is_stack_reg, StepOp};
use crate::image::{Arch, BinaryFormat, BinaryImage, CodeRef};

type Func = (u64, u64);
type Funcs = BTreeSet<Func>;

/// Client functions used by the sound and voice plugins.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientActionSigs {
    /// `message_alert(sret, client, channel_id, message_id, prefs, focused) -> sret` picks the
    /// sound and the toast of one incoming message.
    pub message_alert_rva: Option<u64>,
    /// `afk_move(client, channel_id)` moves an idle user to the AFK channel of the server.
    pub afk_move_rva: Option<u64>,
    /// `afk_disconnect(client, channel_id, flag, channel_id)` drops an idle user from voice.
    pub afk_disconnect_rva: Option<u64>,
    /// `remote_volume(sret, uid_ptr, uid_len, muted, volume_f32) -> sret` builds the voice engine
    /// command with the volume of a remote user or stream.
    pub remote_volume_rva: Option<u64>,
    /// `select_channel(this, channel_id, join, window, app)`, `join` is set by a channel row click.
    pub select_channel_rva: Option<u64>,
    /// `check_voice_sounds(app)` runs on the UI thread after every voice event.
    pub voice_tick_rva: Option<u64>,
    /// `set_streamer_mode(enabled, automatic, app)`.
    pub streamer_set_rva: Option<u64>,
    /// `streamer_mode_enabled(app) -> bool`.
    pub streamer_get_rva: Option<u64>,
}

/// String and source-location addresses the locators start from.
pub(crate) struct ClientActionAnchors {
    notifications_src: HashSet<u64>,
    nav_core_src: HashSet<u64>,
    message1: HashSet<u64>,
    message3: HashSet<u64>,
    afk_move: HashSet<u64>,
    afk_disconnect: HashSet<u64>,
    remote_media: HashSet<u64>,
    voice_sounds: HashSet<u64>,
    streamer_toggle: HashSet<u64>,
}

impl ClientActionAnchors {
    pub(crate) fn collect(img: &BinaryImage<'_>) -> Self {
        let text = |needle: &str| {
            img.find_bytes_in_rodata(needle.as_bytes())
                .into_iter()
                .collect()
        };
        let source = |path: &str| {
            let path = match img.format {
                BinaryFormat::Pe => path.replace('/', "\\"),
                _ => path.to_owned(),
            };
            super::find_location_slots_by_suffix(img, path.as_bytes())
        };
        let mut notifications_src = source("ops/notifications.rs");
        notifications_src.extend(source("domains/notifications.rs"));
        Self {
            notifications_src,
            nav_core_src: source("nav/nav_core.rs"),
            message1: text("message1"),
            message3: text("message3"),
            afk_move: text("afk move"),
            afk_disconnect: text("afk disconnect"),
            remote_media: text("voice engine: remote user media sent"),
            voice_sounds: text("voice sounds: check"),
            streamer_toggle: text("streamer_mode_toggle"),
        }
    }

    /// Adds every anchor to the address set of the shared reference scan.
    pub(crate) fn extend_targets(&self, targets: &mut HashSet<u64>) {
        for set in [
            &self.notifications_src,
            &self.nav_core_src,
            &self.message1,
            &self.message3,
            &self.afk_move,
            &self.afk_disconnect,
            &self.remote_media,
            &self.voice_sounds,
            &self.streamer_toggle,
        ] {
            targets.extend(set);
        }
    }

    pub(super) fn locate(&self, img: &BinaryImage<'_>, refs: &[CodeRef]) -> ClientActionSigs {
        let funcs = |anchors: &HashSet<u64>| -> Funcs {
            refs.iter()
                .filter(|r| anchors.contains(&r.target_va))
                .filter_map(|r| img.find_function(r.insn_va))
                .map(|f| (f.start, f.end))
                .collect()
        };
        let sole = |anchors: &HashSet<u64>| only(funcs(anchors));
        let rva = |f: Option<Func>| f.map(|(start, _)| img.va_to_rva(start));

        let mut streamer_by_fn = std::collections::BTreeMap::<Func, u64>::new();
        for r in refs {
            if self.streamer_toggle.contains(&r.target_va) {
                if let Some(f) = img.find_function(r.insn_va) {
                    streamer_by_fn.entry((f.start, f.end)).or_insert(r.insn_va);
                }
            }
        }
        let streamer_event = only(streamer_by_fn);
        let (streamer_set, streamer_get) = locate_streamer_mode(img, streamer_event).unzip();
        ClientActionSigs {
            message_alert_rva: rva(locate_message_alert(
                img,
                &funcs(&self.notifications_src),
                &funcs(&self.message1),
                &funcs(&self.message3),
            )),
            afk_move_rva: rva(sole(&self.afk_move)),
            afk_disconnect_rva: rva(sole(&self.afk_disconnect)),
            remote_volume_rva: rva(locate_remote_volume(img, &funcs(&self.remote_media))),
            select_channel_rva: rva(locate_select_channel(img, &funcs(&self.nav_core_src))),
            voice_tick_rva: rva(sole(&self.voice_sounds).filter(|&f| takes_only_app(img, f))),
            streamer_set_rva: rva(streamer_set),
            streamer_get_rva: rva(streamer_get),
        }
    }
}

fn only<T>(items: impl IntoIterator<Item = T>) -> Option<T> {
    let mut items = items.into_iter();
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

pub(super) fn takes_only_app(img: &BinaryImage<'_>, f: Func) -> bool {
    if img.arch != Arch::X64 || img.format != BinaryFormat::Elf {
        return true;
    }
    !func_decode::decode_func(img, f.0, f.1)
        .iter()
        .take_while(|s| !matches!(s.op, StepOp::Call { .. }))
        .take(16)
        .any(|s| matches!(s.op, StepOp::MovReg { rm: 1 | 2 | 6, .. }))
}

fn size(f: Func) -> u64 {
    f.1.saturating_sub(f.0)
}

/// Distinct functions called directly from `f`.
fn callees(img: &BinaryImage<'_>, f: Func) -> Funcs {
    func_decode::func_calls(img, f.0, f.1)
        .into_iter()
        .filter_map(|(_, target)| img.find_function(target))
        .map(|r| (r.start, r.end))
        .filter(|&callee| callee != f)
        .collect()
}

/// Functions with a direct call of one of `targets`, checked against the decoded instructions
/// because the byte scan over x86-64 text also hits the middle of unrelated instructions.
fn callers(img: &BinaryImage<'_>, targets: &[Func]) -> Funcs {
    let starts: HashSet<u64> = targets.iter().map(|f| f.0).collect();
    func_decode::find_callers(img, &starts)
        .into_iter()
        .filter_map(|(site, _)| img.find_function(site))
        .map(|r| (r.start, r.end))
        .filter(|&f| callees(img, f).iter().any(|c| starts.contains(&c.0)))
        .collect()
}

/// The alert function lives in `ops/notifications.rs` and reaches the sound picker, the only small
/// function that names both `message1` and `message3`, directly or through one wrapper.
fn locate_message_alert(
    img: &BinaryImage<'_>,
    notification_funcs: &Funcs,
    message1_funcs: &Funcs,
    message3_funcs: &Funcs,
) -> Option<Func> {
    let picker = only(
        message1_funcs
            .intersection(message3_funcs)
            .filter(|&&f| (0x100..=0x400).contains(&size(f))),
    )?;
    let reaches_picker = |f: Func| {
        let direct = callees(img, f);
        direct.contains(picker) || direct.iter().any(|&c| callees(img, c).contains(picker))
    };
    only(
        notification_funcs
            .iter()
            .copied()
            .filter(|&f| reaches_picker(f)),
    )
    .or_else(|| {
        only(
            callers(img, &[*picker])
                .into_iter()
                .filter(|&f| (0x180..=0x800).contains(&size(f))),
        )
    })
}

/// The command builder is the small callee of the media sender which stores an `f32` next to two
/// 64-bit discriminants.
fn locate_remote_volume(img: &BinaryImage<'_>, media_funcs: &Funcs) -> Option<Func> {
    let sender = only(media_funcs.iter().copied())?;
    only(callees(img, sender).into_iter().filter(|&f| {
        (0x20..=0x110).contains(&size(f)) && stores_f32_field(img, f) && {
            let steps = func_decode::decode_func(img, f.0, f.1);
            steps.iter().any(|s| {
                matches!(s.op, StepOp::Store { base, offset: 0, size: 8, .. }
                    if !is_stack_reg(img.arch, base))
            })
        }
    }))
}

/// `select_channel` is the only function of `nav/nav_core.rs` which calls two others of that file.
fn locate_select_channel(img: &BinaryImage<'_>, nav_funcs: &Funcs) -> Option<Func> {
    only(
        nav_funcs
            .iter()
            .copied()
            .filter(|&f| callees(img, f).intersection(nav_funcs).count() >= 2),
    )
}

/// Follows the analytics event of the streamer mode switch back to the setter.
///
/// `track` wraps the event and has two callers, the setter of one account and the general setter,
/// which calls the former. The toggle command calls both setters and reads the state through the
/// getter, so the getter is the one other function shared by the toggle and the general setter.
fn locate_streamer_mode(
    img: &BinaryImage<'_>,
    event: Option<(Func, u64)>,
) -> Option<(Func, Func)> {
    let (ev, ref_insn_va) = event?;
    // On PE `2.0.101686`, tiny leaf `AnalyticsEvent::name()` thunks lack `.pdata` entries and merge
    // into one large block; the `lea` instruction VA itself is the leaf function start.
    let track = if size(ev) > 0x400 {
        locate_vtable_event_tracker(img, ref_insn_va)
    } else {
        only(callers(img, &[ev])).or_else(|| locate_vtable_event_tracker(img, ev.0))
    }?;
    let setters: Vec<Func> = callers(img, &[track]).into_iter().collect();
    let &[a, b] = setters.as_slice() else {
        return None;
    };
    let (general, account) = match (callees(img, a).contains(&b), callees(img, b).contains(&a)) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => return None,
    };
    let account_callers = callers(img, &[account]);
    let toggle = only(
        account_callers
            .iter()
            .copied()
            .filter(|&f| f != general && size(f) <= 0x100 && callees(img, f).contains(&general)),
    )
    .or_else(|| {
        only(
            account_callers
                .iter()
                .copied()
                .filter(|&f| f != general && size(f) <= 0x300 && callees(img, f).contains(&general)),
        )
    })?;
    let general_callees = callees(img, general);
    let toggle_callees = callees(img, toggle);
    let getter = only(
        general_callees
            .intersection(&toggle_callees)
            .copied()
            .filter(|&f| f != account && (0x30..=0x100).contains(&size(f))),
    )
    .or_else(|| {
        // `2.0.101686` inlines `streamer_mode_enabled` into `toggle`, so `getter` is the unique
        // `0x30..=0x100` callee of `general` (not in `account`) whose own callees overlap `toggle`.
        let account_callees = callees(img, account);
        only(general_callees.iter().copied().filter(|&f| {
            f != account
                && f != track
                && !account_callees.contains(&f)
                && (0x30..=0x100).contains(&size(f))
                && callees(img, f).intersection(&toggle_callees).count() >= 2
        }))
    })?;
    Some((general, getter))
}

/// In `2.0.101686`, `streamer_mode_toggle` is a tiny `dyn AnalyticsEvent` vtable method (`slot +0x20`)
/// instead of a direct callee; follow `event_va -> vtable_base -> track`.
fn locate_vtable_event_tracker(img: &BinaryImage<'_>, event_va: u64) -> Option<Func> {
    let mut vt_bases = HashSet::new();
    for sec in &img.data {
        let pad = ((8 - (sec.va % 8)) % 8) as usize;
        let bytes = sec.bytes;
        let mut off = pad;
        while off + 8 <= bytes.len() {
            let raw = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
            if img.decode_pointer(raw) == Some(event_va) {
                let slot_va = sec.va + off as u64;
                for delta in [0x18u64, 0x20, 0x28] {
                    let Some(vt_va) = slot_va.checked_sub(delta) else {
                        continue;
                    };
                    let (Some(drop_fn), Some(sz), Some(align)) = (
                        img.read_ptr(vt_va),
                        img.read_u64(vt_va + 8),
                        img.read_u64(vt_va + 16),
                    ) else {
                        continue;
                    };
                    if img.text.contains_va(drop_fn)
                        && (1..=0x100).contains(&sz)
                        && align.is_power_of_two()
                        && align <= 16
                    {
                        vt_bases.insert(vt_va);
                    }
                }
            }
            off += 8;
        }
    }
    if vt_bases.is_empty() {
        return None;
    }
    let funcs: Funcs = crate::locate::find_code_refs(img, &vt_bases)
        .into_iter()
        .filter_map(|r| img.find_function(r.insn_va))
        .map(|f| (f.start, f.end))
        .collect();
    only(funcs)
}

/// Whether `f` stores a single-precision float into a structure (never into its own stack frame).
fn stores_f32_field(img: &BinaryImage<'_>, f: Func) -> bool {
    let Some(code) = img.text.slice_at(f.0, size(f) as usize) else {
        return false;
    };
    match img.arch {
        Arch::Arm64 => code.as_chunks::<4>().0.iter().any(|word| {
            let word = u32::from_le_bytes(*word);
            // STR St, [Xn, #imm]
            (word & 0xffc0_0000) == 0xbd00_0000
                && !is_stack_reg(img.arch, ((word >> 5) & 0x1f) as u8)
        }),
        Arch::X64 => stores_f32_field_x64(f.0, code),
    }
}

#[cfg(any(target_arch = "x86_64", feature = "all-targets"))]
fn stores_f32_field_x64(start: u64, code: &[u8]) -> bool {
    use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

    Decoder::with_ip(64, code, start, DecoderOptions::NONE)
        .into_iter()
        .any(|insn| {
            insn.mnemonic() == Mnemonic::Movss
                && insn.op0_kind() == OpKind::Memory
                && !matches!(
                    insn.memory_base(),
                    Register::None | Register::RIP | Register::RSP | Register::RBP
                )
        })
}

#[cfg(not(any(target_arch = "x86_64", feature = "all-targets")))]
fn stores_f32_field_x64(_start: u64, _code: &[u8]) -> bool {
    false
}
