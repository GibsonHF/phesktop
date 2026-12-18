use std::ops::Range;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{elf, macho, pe};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BinaryFormat {
    MachO,
    Pe,
    Elf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Arch {
    Arm64,
    X64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeRef {
    /// Virtual address of the referencing instruction.
    pub insn_va: u64,
    /// Target virtual address referenced by the instruction.
    pub target_va: u64,
}

/// A contiguous virtual memory slice inside the binary image.
#[derive(Clone, Debug)]
pub struct Section<'a> {
    pub name: String,
    pub va: u64,
    pub bytes: &'a [u8],
    pub executable: bool,
}

impl<'a> Section<'a> {
    pub fn end_va(&self) -> u64 {
        self.va + self.bytes.len() as u64
    }

    pub fn contains_va(&self, va: u64) -> bool {
        va >= self.va && va < self.end_va()
    }

    pub fn slice_at(&self, va: u64, len: usize) -> Option<&'a [u8]> {
        if va < self.va {
            return None;
        }
        let off = (va - self.va) as usize;
        self.bytes.get(off..off.checked_add(len)?)
    }
}

/// Optional ELF64 relative relocation entry (`address` stores pointer to `addend`).
#[derive(Clone, Copy, Debug)]
pub struct RelativeReloc {
    pub va: u64,
    pub target_va: u64,
}

/// Pointer decoding mode for Mach-O chained fixups in unmapped disk images.
#[derive(Clone, Copy, Debug, Default)]
pub enum PointerMode {
    #[default]
    Direct,
    /// Mach-O dyld chained fixups (`pointer_format` 2 or 6).
    MachOChained { format: u16, text_base: u64 },
}

#[derive(Debug, Error)]
pub enum ParseError {
    #[error("unrecognized binary magic (expected Mach-O 64, PE32+, or ELF 64)")]
    UnknownFormat,
    #[error("unsupported CPU architecture ({0})")]
    UnsupportedArch(String),
    #[error("truncated or malformed binary header: {0}")]
    Malformed(&'static str),
    #[error("missing required section {0}")]
    MissingSection(&'static str),
}

/// Format-agnostic view of a Discord Phoenix executable (offline file or live memory).
pub struct BinaryImage<'a> {
    pub format: BinaryFormat,
    pub arch: Arch,
    /// Preferred link base VA (or live base VA when loaded from current process).
    pub base_va: u64,
    /// ASLR slide applied in live process (`0` for offline files).
    pub slide: i64,
    pub text: Section<'a>,
    pub rodata: Vec<Section<'a>>,
    pub data: Vec<Section<'a>>,
    /// Sorted list of function entry VAs.
    pub function_starts: Vec<u64>,
    pub pointer_mode: PointerMode,
    pub relocs: Vec<RelativeReloc>,
}

impl<'a> BinaryImage<'a> {
    /// Parses a Mach-O 64, PE32+, or ELF 64 executable from raw file bytes.
    pub fn from_bytes(bytes: &'a [u8]) -> Result<Self, ParseError> {
        if bytes.len() < 4 {
            return Err(ParseError::Malformed("file smaller than 4 bytes"));
        }
        let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        if magic == 0xfeed_facf {
            return macho::parse_offline(bytes);
        }
        if &bytes[0..2] == b"MZ" {
            return pe::parse_offline(bytes);
        }
        if &bytes[0..4] == b"\x7fELF" {
            return elf::parse_offline(bytes);
        }
        Err(ParseError::UnknownFormat)
    }

    /// Reads the main executable of the current running process in memory.
    ///
    /// # Safety
    /// Assumes the main executable stays mapped for the lifetime `'a` (always true for main binary).
    pub unsafe fn current_process() -> Result<BinaryImage<'static>, ParseError> {
        #[cfg(target_os = "macos")]
        {
            unsafe { macho::parse_live_main() }
        }
        #[cfg(target_os = "windows")]
        {
            unsafe { pe::parse_live_main() }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            unsafe { elf::parse_live_main() }
        }
    }

    /// Converts an offline/preferred VA to a live runtime address (or vice versa with slide).
    #[inline]
    pub fn va_to_rva(&self, va: u64) -> u64 {
        va.saturating_sub(self.base_va)
    }

    #[inline]
    pub fn rva_to_live(&self, rva: u64) -> usize {
        self.base_va.wrapping_add(rva) as usize
    }

    /// Decodes a raw 64-bit pointer stored in a data segment.
    pub fn decode_pointer(&self, raw: u64) -> Option<u64> {
        match self.pointer_mode {
            PointerMode::Direct => Some(raw),
            PointerMode::MachOChained { format, text_base } => {
                // Bit 63 indicates a bind (external symbol), not a rebase.
                if (raw >> 63) != 0 {
                    return None;
                }
                let target = (raw & 0x000f_ffff_ffff) | (((raw >> 36) & 0xff) << 56);
                if format == 6 {
                    Some(text_base.wrapping_add(target))
                } else {
                    Some(target)
                }
            }
        }
    }

    /// Finds every occurrence of `needle` across all `rodata` sections and returns their VAs.
    pub fn find_bytes_in_rodata(&self, needle: &[u8]) -> Vec<u64> {
        let mut out = Vec::new();
        for sec in &self.rodata {
            for idx in memchr::memmem::find_iter(sec.bytes, needle) {
                out.push(sec.va + idx as u64);
            }
        }
        out
    }

    /// Looks up the function boundary `[start, end)` containing `va`.
    pub fn find_function(&self, va: u64) -> Option<Range<u64>> {
        if !self.text.contains_va(va) || self.function_starts.is_empty() {
            return None;
        }
        let idx = self.function_starts.partition_point(|&s| s <= va);
        if idx == 0 {
            return None;
        }
        let start = self.function_starts[idx - 1];
        let text_end = self.text.end_va();
        let end = self
            .function_starts
            .get(idx)
            .copied()
            .unwrap_or(text_end)
            .min(text_end);
        if start < self.text.va || va >= end {
            return None;
        }
        Some(start..end)
    }

    /// Reads bytes at a virtual address across `text`, `rodata`, and `data`.
    pub fn read_va(&self, va: u64, len: usize) -> Option<&'a [u8]> {
        if let Some(s) = self.text.slice_at(va, len) {
            return Some(s);
        }
        for sec in self.rodata.iter().chain(self.data.iter()) {
            if let Some(s) = sec.slice_at(va, len) {
                return Some(s);
            }
        }
        None
    }

    pub fn read_u32(&self, va: u64) -> Option<u32> {
        let b = self.read_va(va, 4)?;
        Some(u32::from_le_bytes(b.try_into().unwrap()))
    }

    pub fn read_u64(&self, va: u64) -> Option<u64> {
        let b = self.read_va(va, 8)?;
        Some(u64::from_le_bytes(b.try_into().unwrap()))
    }

    /// Reads and decodes a pointer stored at `va` (handling Mach-O chained fixups & ELF relocs).
    pub fn read_ptr(&self, va: u64) -> Option<u64> {
        if !self.relocs.is_empty() {
            if let Ok(idx) = self.relocs.binary_search_by_key(&va, |r| r.va) {
                return Some(self.relocs[idx].target_va);
            }
        }
        let raw = self.read_u64(va)?;
        if raw == 0 {
            return None;
        }
        self.decode_pointer(raw)
    }

    /// Checks whether `va` holds a Rust `core::panic::Location` (`{ file_ptr, file_len, line, col }`)
    /// pointing to a `.rs` file path.
    pub fn is_location_at(&self, va: u64) -> bool {
        let Some(ptr) = self.read_ptr(va) else {
            return false;
        };
        let Some(len) = self.read_u64(va + 8) else {
            return false;
        };
        let Some(line) = self.read_u32(va + 16) else {
            return false;
        };
        let Some(col) = self.read_u32(va + 20) else {
            return false;
        };
        if !(4..=512).contains(&len) || line == 0 || line > 200_000 || col == 0 || col > 4_096 {
            return false;
        }
        let Some(path) = self.read_va(ptr, len as usize) else {
            return false;
        };
        path.ends_with(b".rs") && path.iter().all(|b| b.is_ascii_graphic() || *b == b' ')
    }
}
