//! Line-number-free locators for Discord Phoenix client ops & file helpers:
//! - `save_to_downloads` (`"no Downloads folder"`)
//! - `fetch_attachment` (host-table callback calling `discord-desktop-app-api/src/media_viewer.rs`)
//! - `mark_channel_read` spawn/detach/future-size (`channel_menu.rs` ∩ `read_ack.rs` poll vtable)
//! - `mark_guilds_read` spawn/detach/future-size (`rail/menus.rs` ∩ `read_states.rs` poll vtable)
//! - `pick_status` (`nav.rs` function calling both `account_key` and `shared_client`)
//! - `status_label` (`STATUS_ONLINE_MOBILE` ∩ `STATUS_INVISIBLE`)

use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};

use crate::func_decode::{self, StepOp};
use crate::image::{BinaryImage, CodeRef};
use crate::locate::find_code_refs;

use super::find_location_slots_by_file;
use super::ops_vtable::locate_op_via_poll_vtable;
use super::rest::{follow_stubs, resolved_calls};
use super::ops_layout::{guild_future_layout, FutureLayout};
use super::shapes::{batch_callers, has_normal_return, only, size, unwrap_reg_shuffle_stub};
use super::{Func, Funcs};

/// Dynamically located RVAs & sizes powering `actions::ops` and `actions::files`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpsActionSigs {
    /// Silent save of bytes into the user's Downloads folder (`sret Result<PathBuf, Error>`).
    pub save_to_downloads_rva: Option<u64>,
    /// Fetch attachment bytes via Discord (`url: &mut String, window, app, cb_data, cb_vt`).
    pub fetch_attachment_rva: Option<u64>,
    /// `mark_channel_read` async op spawner (`S(out task, key0, key1, app, &fut, &loc)`).
    pub mark_channel_read_spawn_rva: Option<u64>,
    /// `mark_channel_read` task detacher (`D(&task, key0, key1, app, &loc)`).
    pub mark_channel_read_detach_rva: Option<u64>,
    /// Byte size of the `mark_channel_read` future state machine (`0x198`, read from `dyn Future` vtable).
    pub mark_channel_read_fut_size: Option<usize>,
    /// `mark_guilds_read` async op spawner (`S(out task, key0, key1, app, &fut, &loc)`).
    pub mark_guilds_read_spawn_rva: Option<u64>,
    /// `mark_guilds_read` task detacher (`D(&task, key0, key1, app, &loc)`).
    pub mark_guilds_read_detach_rva: Option<u64>,
    /// Byte size of the `mark_guilds_read` future state machine (`0x48`, read from `dyn Future` vtable).
    pub mark_guilds_read_fut_size: Option<usize>,
    /// Guard wrapper `W(out, &Arc<Client>, &inner)` Discord's click handler runs on the inner
    /// future before `spawn` (`2.0.101989+`); `None` when the future is passed to `spawn` as built.
    pub mark_guilds_read_wrap_rva: Option<u64>,
    /// Byte size of the inner `mark_guilds_read` future `wrap` consumes (only with `wrap`).
    pub mark_guilds_read_inner_size: Option<usize>,
    /// `pick_status(17, 756, &Shared, status, &label, duration, &mut App)`.
    pub pick_status_rva: Option<u64>,
    /// `status_label(out 0x28, status: u8, is_mobile: u8)` building Discord's exact i18n label.
    pub status_label_rva: Option<u64>,
}

impl OpsActionSigs {
    /// Number of non-`None` ops/files fields resolved in this scan (out of 10).
    pub fn resolved_count(&self) -> usize {
        [
            self.save_to_downloads_rva.is_some(),
            self.fetch_attachment_rva.is_some(),
            self.mark_channel_read_spawn_rva.is_some(),
            self.mark_channel_read_detach_rva.is_some(),
            self.mark_channel_read_fut_size.is_some(),
            self.mark_guilds_read_spawn_rva.is_some(),
            self.mark_guilds_read_detach_rva.is_some(),
            self.mark_guilds_read_fut_size.is_some(),
            self.pick_status_rva.is_some(),
            self.status_label_rva.is_some(),
        ]
        .into_iter()
        .filter(|&b| b)
        .count()
    }
}

/// Line-number-free rodata string & file-level `Location` anchor VAs for ops and file locators.
#[derive(Default)]
pub(crate) struct OpsAnchors {
    pub(super) no_downloads_folder: HashSet<u64>,
    media_viewer: HashSet<u64>,
    channel_menu: HashSet<u64>,
    read_ack: HashSet<u64>,
    rail_menus: HashSet<u64>,
    read_states: HashSet<u64>,
    nav: HashSet<u64>,
    status_online_mobile: HashSet<u64>,
    status_invisible: HashSet<u64>,
}

impl OpsAnchors {
    pub(crate) fn collect(img: &BinaryImage<'_>) -> Self {
        let text = |s: &str| img.find_bytes_in_rodata(s.as_bytes()).into_iter().collect();
        let file = |p: &str| find_location_slots_by_file(img, p);
        let mut rail_menus = file("discord-desktop-guild-rail/src/rail/menus.rs");
        rail_menus.extend(file("discord-desktop-guild-rail-view/src/ops.rs"));
        Self {
            no_downloads_folder: text("no Downloads folder"),
            media_viewer: file("discord-desktop-app-api/src/media_viewer.rs"),
            channel_menu: file("discord-desktop-channel-list/src/channel_menu.rs"),
            read_ack: file("crates/client/src/ops/read_ack.rs"),
            rail_menus,
            read_states: file("crates/client/src/ops/read_states.rs"),
            nav: file("discord-desktop-app-api/src/nav.rs"),
            status_online_mobile: text("STATUS_ONLINE_MOBILE"),
            status_invisible: text("STATUS_INVISIBLE"),
        }
    }

    pub(crate) fn extend_targets(&self, targets: &mut HashSet<u64>) {
        for set in [
            &self.no_downloads_folder,
            &self.media_viewer,
            &self.channel_menu,
            &self.read_ack,
            &self.rail_menus,
            &self.read_states,
            &self.nav,
            &self.status_online_mobile,
            &self.status_invisible,
        ] {
            targets.extend(set);
        }
    }

    pub(crate) fn locate(
        &self,
        img: &BinaryImage<'_>,
        refs: &[CodeRef],
        confirm_rva: Option<u64>,
        account_key_rva: Option<u64>,
        shared_client_rva: Option<u64>,
    ) -> OpsActionSigs {
        let funcs = |anchors: &HashSet<u64>| -> Funcs {
            refs.iter()
                .filter(|r| anchors.contains(&r.target_va))
                .filter_map(|r| img.find_function(r.insn_va))
                .map(|f| (f.start, f.end))
                .collect()
        };

        let save_to_downloads_rva =
            only(funcs(&self.no_downloads_folder)).map(|(s, _)| img.va_to_rva(s));

        let fetch_attachment_rva = locate_fetch_attachment(
            img,
            &funcs(&self.media_viewer),
            confirm_rva,
            save_to_downloads_rva,
        );

        let ch_menu_funcs = funcs(&self.channel_menu);
        let ch_poll_va = intersect_only(&ch_menu_funcs, &funcs(&self.read_ack)).map(|(s, _)| s);
        let (mark_channel_read_spawn_rva, mark_channel_read_detach_rva, mark_channel_read_fut_size) =
            locate_op_via_poll_vtable(
                img,
                &ch_menu_funcs,
                &self.channel_menu,
                ch_poll_va,
                0x100..=0x300,
            );

        let rail_funcs = funcs(&self.rail_menus);
        let guild_poll_va = intersect_only(&rail_funcs, &funcs(&self.read_states)).map(|(s, _)| s);
        let (mark_guilds_read_spawn_rva, mark_guilds_read_detach_rva, mark_guilds_read_fut_size) =
            locate_op_via_poll_vtable(
                img,
                &rail_funcs,
                &self.rail_menus,
                guild_poll_va,
                0x30..=0x200,
            );
        let guilds_layout = mark_guilds_read_spawn_rva
            .zip(mark_guilds_read_fut_size)
            .and_then(|(rva, fut_size)| {
                guild_future_layout(img, img.base_va.wrapping_add(rva), fut_size)
            });
        let proven = guilds_layout.is_some();
        let (mark_guilds_read_wrap_rva, mark_guilds_read_inner_size) = match guilds_layout {
            Some(FutureLayout::Wrapped { wrap_va, inner_size }) => {
                (Some(img.va_to_rva(wrap_va)), Some(inner_size))
            }
            _ => (None, None),
        };
        let keep = |v: Option<u64>| v.filter(|_| proven);

        let status_label_rva =
            intersect_only(&funcs(&self.status_online_mobile), &funcs(&self.status_invisible))
                .map(|(s, _)| img.va_to_rva(s));

        let pick_status_rva = locate_pick_status(
            img,
            refs,
            &self.nav,
            account_key_rva,
            shared_client_rva,
            status_label_rva,
        );

        OpsActionSigs {
            save_to_downloads_rva,
            fetch_attachment_rva,
            mark_channel_read_spawn_rva,
            mark_channel_read_detach_rva,
            mark_channel_read_fut_size,
            mark_guilds_read_spawn_rva: keep(mark_guilds_read_spawn_rva),
            mark_guilds_read_detach_rva: keep(mark_guilds_read_detach_rva),
            mark_guilds_read_fut_size: mark_guilds_read_fut_size.filter(|_| proven),
            mark_guilds_read_wrap_rva,
            mark_guilds_read_inner_size,
            pick_status_rva,
            status_label_rva,
        }
    }
}

fn intersect_only(a: &Funcs, b: &Funcs) -> Option<Func> {
    only(a.intersection(b).copied())
}

/// Locates `fetch_attachment` via Discord's host callback table builder (the unique function
/// taking the address of `confirm` / `save_to_downloads`): picks the unique `0x20..=0x60`-byte
/// callback thunk registered there that calls any `discord-desktop-app-api/src/media_viewer.rs`
/// function.
fn locate_fetch_attachment(
    img: &BinaryImage<'_>,
    mv_funcs: &Funcs,
    confirm_rva: Option<u64>,
    save_to_downloads_rva: Option<u64>,
) -> Option<u64> {
    if mv_funcs.is_empty() {
        return None;
    }
    let mv_starts: HashSet<u64> = mv_funcs.iter().map(|&(s, _)| s).collect();
    let confirm_va = confirm_rva.map(|r| img.base_va.wrapping_add(r));
    let save_va = save_to_downloads_rva.map(|r| img.base_va.wrapping_add(r));

    let mut targets = HashSet::new();
    if let Some(va) = confirm_va {
        targets.insert(va);
    }
    if let Some(va) = save_va {
        targets.insert(va);
    }
    if targets.is_empty() {
        return None;
    }

    let code_refs = find_code_refs(img, &targets);
    let funcs_taking = |want: u64| -> Funcs {
        code_refs
            .iter()
            .filter(|r| r.target_va == want)
            .filter_map(|r| img.find_function(r.insn_va))
            .map(|f| (f.start, f.end))
            .collect()
    };

    let builder = match (confirm_va, save_va) {
        (Some(c), Some(s)) => intersect_only(&funcs_taking(c), &funcs_taking(s)),
        (Some(c), None) => only(funcs_taking(c)),
        (None, Some(s)) => only(funcs_taking(s)),
        (None, None) => None,
    }?;

    let mut hits = BTreeSet::new();
    for s in func_decode::decode_func(img, builder.0, builder.1) {
        let StepOp::Addr { target, .. } = s.op else {
            continue;
        };
        let Some(r) = img.find_function(target) else {
            continue;
        };
        let cand = (r.start, r.end);
        if cand.0 != target || !(0x20..=0x60).contains(&size(cand)) || !has_normal_return(img, cand)
        {
            continue;
        }
        if resolved_calls(img, cand).iter().any(|c| mv_starts.contains(c)) {
            hits.insert(cand.0);
        }
    }
    only(hits).map(|va| img.va_to_rva(va))
}

/// Locates `pick_status` in `discord-desktop-app-api/src/nav.rs` without line numbers:
/// the unique function referencing at least 2 distinct `nav.rs` `Location` slots that calls both
/// `account_key` and `shared_client` (unwrapping ARM64 register-shuffle stubs).
fn locate_pick_status(
    img: &BinaryImage<'_>,
    refs: &[CodeRef],
    nav_locs: &HashSet<u64>,
    account_key_rva: Option<u64>,
    shared_client_rva: Option<u64>,
    status_label_rva: Option<u64>,
) -> Option<u64> {
    let key_va = img.base_va.wrapping_add(account_key_rva?);
    let client_va = img.base_va.wrapping_add(shared_client_rva?);

    let mut fn_locs: std::collections::BTreeMap<Func, BTreeSet<u64>> =
        std::collections::BTreeMap::new();
    for r in refs {
        if !nav_locs.contains(&r.target_va) {
            continue;
        }
        if let Some(f) = img.find_function(r.insn_va) {
            fn_locs.entry((f.start, f.end)).or_default().insert(r.target_va);
        }
    }

    let mut hits_multi = BTreeSet::new();
    let mut hits_any = BTreeSet::new();
    for (f, locs) in fn_locs {
        if !(0x100..=0x380).contains(&size(f)) || !has_normal_return(img, f) {
            continue;
        }
        let mut calls_key = false;
        let mut calls_client = false;
        for s in func_decode::decode_func(img, f.0, f.1) {
            if let StepOp::Call { target } = s.op {
                let unwrapped = unwrap_reg_shuffle_stub(img, target);
                if target == key_va || unwrapped == key_va {
                    calls_key = true;
                }
                if target == client_va || unwrapped == client_va {
                    calls_client = true;
                }
            }
        }
        if calls_key && calls_client {
            hits_any.insert(f.0);
            if locs.len() >= 2 {
                hits_multi.insert(f.0);
            }
        }
    }
    if let Some(va) = only(hits_multi.iter().copied()).or_else(|| only(hits_any)) {
        return Some(img.va_to_rva(va));
    }
    // `2.0.101686`: `nav.rs` also hosts `set_custom_status` and `focus_mode` next to `pick_status`;
    // disambiguate via the caller that invokes `status_label` (via a 1-hop helper/stub) directly
    // before `pick_status`.
    let label_va = img.base_va.wrapping_add(status_label_rva?);
    let cands: Vec<u64> = hits_multi.into_iter().collect();
    let cmap = batch_callers(img, &cands);
    let reaches_label = |target: u64| -> bool {
        let dst = follow_stubs(img, target);
        if dst == label_va {
            return true;
        }
        img.find_function(dst).is_some_and(|r| {
            size((r.start, r.end)) <= 0xa0
                && resolved_calls(img, (r.start, r.end)).contains(&label_va)
        })
    };
    let mut label_preceded = BTreeSet::new();
    for &cand in &cands {
        let Some(callers) = cmap.get(&cand) else {
            continue;
        };
        for &caller in callers {
            let calls = resolved_calls(img, caller);
            if let Some(pos) = calls.iter().position(|&c| c == cand) {
                if pos > 0 && reaches_label(calls[pos - 1]) {
                    label_preceded.insert(cand);
                }
            }
        }
    }
    only(label_preceded).map(|va| img.va_to_rva(va))
}
