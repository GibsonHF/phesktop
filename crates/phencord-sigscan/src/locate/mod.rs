mod batch;
mod core;
mod event_loop;

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::image::{Arch, BinaryFormat, BinaryImage, CodeRef};
use crate::locate_actions::ActionSigs;
use crate::locate_fakenitro::FakeNitroSigs;
use crate::locate_gpui::GpuiSigs;
use crate::locate_menus::MenuSigs;
use crate::locate_plugins::PluginHookSigs;
use crate::locate_settings::SettingsSigs;
use crate::{arch_arm64, arch_x64};

pub use batch::locate_all;
pub use core::{locate_access_gate, locate_gateway, locate_mana_theme};

/// Increment whenever `ScanReport` fields change so stale disk caches auto-refresh.
pub const SCAN_SCHEMA_VERSION: u32 = 52;

pub(super) const ACCESS_EXPERIMENTS: &[&str] = &[
    "2026-11-phoenix-app-access",
    "2026-12-phoenix-app-access-desktop",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AccessGateSigs {
    /// Function RVAs (relative to `base_va`) to patch with `return true`.
    pub evaluator_rvas: Vec<u64>,
    pub matched_experiments: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SemanticTokenEntry {
    pub name: String,
    pub string_rva: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ManaThemeSigs {
    /// Functions referencing `"mana_gpui::theme::ManaTheme"` (`App::global` / `App::set_global`).
    pub mana_theme_ref_rvas: Vec<u64>,
    /// `mana_gpui::theme::active_theme(app: &App) -> &ManaTheme` RVA.
    pub active_theme_rva: Option<u64>,
    /// `App::global::<ManaTheme>(app: &App) -> &ManaTheme` RVA.
    pub global_theme_rva: Option<u64>,
    /// `sizeof(ManaTheme)` decoded from override-stack stride (`0x180`).
    pub mana_theme_bytes: usize,
    /// `SemanticColors::get_mut(&mut self, name: &str) -> Option<&mut u32>` RVA.
    pub semantic_get_mut_rva: Option<u64>,
    /// `SemanticColors::get(&self, name: &str) -> Option<u32>` RVA.
    pub semantic_get_rva: Option<u64>,
    /// Total byte size of the `SemanticColors` table, its trailing `f32` saturation included.
    pub semantic_table_bytes: usize,
    /// Discovered `SemanticColors` token count inside `get_mut` / `rodata`.
    pub semantic_anchor_count: usize,
    /// Byte offset inside tag-1 (`Dynamic` / custom) `ManaTheme` semantic color storage (`0x40` on 101081, `0x70` on 101686).
    #[serde(default = "default_semantic_tag1_offset")]
    pub semantic_tag1_offset: usize,
}

fn default_semantic_tag1_offset() -> usize {
    0x40
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GatewaySigs {
    /// Functions referencing `"gateway connect adopted the early socket"`.
    pub socket_adopt_rvas: Vec<u64>,
    /// Functions referencing `"dispatch observer panicked"`.
    pub dispatch_observer_rvas: Vec<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScanReport {
    #[serde(default)]
    pub schema_version: u32,
    pub format: BinaryFormat,
    pub arch: Arch,
    pub base_va: u64,
    pub text_size: usize,
    pub function_count: usize,
    pub access_gate: Result<AccessGateSigs, String>,
    pub mana_theme: Result<ManaThemeSigs, String>,
    pub gateway: Result<GatewaySigs, String>,
    pub settings: Result<SettingsSigs, String>,
    pub gpui: Result<GpuiSigs, String>,
    pub fake_nitro: Result<FakeNitroSigs, String>,
    #[serde(default = "default_missing_plugin_hooks")]
    pub plugin_hooks: Result<PluginHookSigs, String>,
    #[serde(default = "default_missing_actions")]
    pub actions: Result<ActionSigs, String>,
    #[serde(default = "default_missing_menus")]
    pub menus: Result<MenuSigs, String>,
    #[serde(default)]
    pub epoll_wait_sites: Vec<u64>,
}

fn default_missing_plugin_hooks() -> Result<PluginHookSigs, String> {
    Err("plugin_hooks not scanned".to_owned())
}

fn default_missing_actions() -> Result<ActionSigs, String> {
    Err("actions not scanned".to_owned())
}

fn default_missing_menus() -> Result<MenuSigs, String> {
    Err("menus not scanned".to_owned())
}

pub(crate) fn find_code_refs(img: &BinaryImage<'_>, targets: &HashSet<u64>) -> Vec<CodeRef> {
    if !img.relocs.is_empty() && img.arch == Arch::X64 {
        let mut got_to_target: HashMap<u64, u64> = HashMap::new();
        for r in &img.relocs {
            if targets.contains(&r.target_va) {
                got_to_target.insert(r.va, r.target_va);
            }
        }
        if !got_to_target.is_empty() {
            let mut expanded = targets.clone();
            expanded.extend(got_to_target.keys().copied());
            let mut refs = arch_x64::find_references(&img.text, &expanded);
            for r in &mut refs {
                if let Some(&orig) = got_to_target.get(&r.target_va) {
                    r.target_va = orig;
                }
            }
            return refs;
        }
    }
    match img.arch {
        Arch::Arm64 => arch_arm64::find_references(&img.text, targets),
        Arch::X64 => arch_x64::find_references(&img.text, targets),
    }
}

pub(super) fn fn_returns_loaded_u32(img: &BinaryImage<'_>, start: u64, end: u64) -> bool {
    match img.arch {
        Arch::Arm64 => arch_arm64::function_returns_loaded_u32(&img.text, start, end),
        Arch::X64 => arch_x64::function_returns_loaded_u32(&img.text, start, end),
    }
}

/// Finds Rust `(&str)` descriptor slots `(ptr: u64, len: u64)` in data segments referencing
/// any address in `string_vas`, plus one level of pointer indirection (GOT / static table).
pub(crate) fn find_str_descriptor_slots(
    img: &BinaryImage<'_>,
    string_vas: &HashSet<u64>,
    str_len: u64,
) -> HashSet<u64> {
    let mut slots = HashSet::new();
    for sec in &img.data {
        let align_pad = ((8 - (sec.va % 8)) % 8) as usize;
        let bytes = sec.bytes;
        if bytes.len() < align_pad + 16 {
            continue;
        }
        let mut off = align_pad;
        while off + 16 <= bytes.len() {
            let len_val = u64::from_le_bytes(bytes[off + 8..off + 16].try_into().unwrap());
            if len_val == str_len {
                let raw_ptr = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
                if let Some(decoded) = img.decode_pointer(raw_ptr) {
                    if string_vas.contains(&decoded) {
                        slots.insert(sec.va + off as u64);
                    }
                }
            }
            off += 8;
        }
    }

    // ELF64 RELA relative relocations store pointers as addends.
    for rel in &img.relocs {
        if string_vas.contains(&rel.target_va) && rel.va % 8 == 0 {
            if let Some(len_bytes) = img.read_va(rel.va + 8, 8) {
                let len_val = u64::from_le_bytes(len_bytes.try_into().unwrap());
                if len_val == str_len {
                    slots.insert(rel.va);
                }
            }
        }
    }

    // One level of pointer indirection (e.g. GOT or static pointer table).
    if !slots.is_empty() {
        add_indirect_slots(img, &slots.clone(), &mut slots);
    }

    slots
}

/// Appends one level of data/reloc pointer indirection targeting any VA in `seeds`.
fn add_indirect_slots(img: &BinaryImage<'_>, seeds: &HashSet<u64>, out: &mut HashSet<u64>) {
    if seeds.is_empty() {
        return;
    }
    for sec in &img.data {
        let align_pad = ((8 - (sec.va % 8)) % 8) as usize;
        let bytes = sec.bytes;
        let mut off = align_pad;
        while off + 8 <= bytes.len() {
            let raw = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap());
            if let Some(decoded) = img.decode_pointer(raw) {
                if seeds.contains(&decoded) {
                    out.insert(sec.va + off as u64);
                }
            }
            off += 8;
        }
    }
    for rel in &img.relocs {
        if seeds.contains(&rel.target_va) && rel.va % 8 == 0 {
            out.insert(rel.va);
        }
    }
}

/// Collects both direct `(&str)` descriptor slots and `slot - 0x10` experiment struct headers
/// (plus one level of GOT/static pointer indirection for each).
pub(crate) fn find_access_gate_slots(
    img: &BinaryImage<'_>,
    string_vas: &HashSet<u64>,
    str_len: u64,
) -> (HashSet<u64>, HashSet<u64>) {
    let direct = find_str_descriptor_slots(img, string_vas, str_len);
    let mut struct_hdrs: HashSet<u64> = direct
        .iter()
        .filter_map(|&s| s.checked_sub(0x10))
        .collect();
    add_indirect_slots(img, &struct_hdrs.clone(), &mut struct_hdrs);
    (direct, struct_hdrs)
}
