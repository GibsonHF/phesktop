//! Import table slots of a Windows executable, looked up by DLL and function name.
//!
//! A slot holds the address the executable calls for an imported function. Replacing that pointer
//! redirects the calls of this executable only, whatever the code behind the pointer looks like.
//! On Windows 11 build 28000 `shell32!ShellExecuteW` is a forwarding jump followed by the stub that
//! loads the real function on the first call, so its own bytes leave no room for an inline hook.

use crate::image::{BinaryFormat, BinaryImage};

const DESCRIPTOR_LEN: u64 = 20;
const MAX_DLLS: u64 = 1024;
const MAX_FUNCTIONS_PER_DLL: u64 = 65_536;

/// RVAs of every slot Windows fills with the address of `dll!function`.
///
/// Empty for Mach-O and ELF images and for a function the executable does not import by name.
pub fn import_slots(img: &BinaryImage<'_>, dll: &str, function: &str) -> Vec<u64> {
    let mut slots = Vec::new();
    if img.format == BinaryFormat::Pe {
        // A truncated or malformed table ends the walk, the slots found before it stay valid.
        let _ = collect_slots(img, dll, function, &mut slots);
    }
    slots
}

fn collect_slots(
    img: &BinaryImage<'_>,
    dll: &str,
    function: &str,
    slots: &mut Vec<u64>,
) -> Option<()> {
    let u32_at = |rva: u64| img.read_u32(img.base_va.checked_add(rva)?).map(u64::from);

    // PE32+ headers: signature (4), file header (20), optional header with the data directories
    // at 112.
    let directories = u32_at(0x3c)? + 24 + 112;
    let import_directory = u32_at(directories + 8)?;
    if import_directory == 0 {
        return None;
    }
    for i in 0..MAX_DLLS {
        let descriptor = import_directory + i * DESCRIPTOR_LEN;
        let names = u32_at(descriptor)?;
        let dll_name = u32_at(descriptor + 12)?;
        let first_slot = u32_at(descriptor + 16)?;
        if dll_name == 0 || first_slot == 0 {
            break;
        }
        if names == 0 || !is_c_str(img, dll_name, dll, true) {
            continue;
        }
        for n in 0..MAX_FUNCTIONS_PER_DLL {
            let entry = img.read_u64(img.base_va.checked_add(names + n * 8)?)?;
            if entry == 0 {
                break;
            }
            // The top bit marks an import by ordinal, otherwise a 2-byte hint precedes the name.
            if entry >> 63 == 0 && is_c_str(img, (entry & 0x7fff_ffff) + 2, function, false) {
                slots.push(first_slot + n * 8);
            }
        }
    }
    Some(())
}

fn is_c_str(img: &BinaryImage<'_>, rva: u64, expected: &str, ignore_case: bool) -> bool {
    let Some(bytes) = img
        .base_va
        .checked_add(rva)
        .and_then(|va| img.read_va(va, expected.len() + 1))
    else {
        return false;
    };
    let (text, end) = bytes.split_at(expected.len());
    end == [0]
        && if ignore_case {
            text.eq_ignore_ascii_case(expected.as_bytes())
        } else {
            text == expected.as_bytes()
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 0x1_4000_0000;

    fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
        buf[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// PE32+ file with the import table in `.rdata` (file 0x400, RVA 0x2000).
    /// `(dll, [names])`, a name of the form `#7` is an import by ordinal.
    fn pe_with_imports(machine: u16, dlls: &[(&str, &[&str])]) -> (Vec<u8>, Vec<Vec<u64>>) {
        let mut buf = vec![0u8; 0x1400];
        put(&mut buf, 0, b"MZ");
        put(&mut buf, 0x3c, &0x80u32.to_le_bytes());
        put(&mut buf, 0x80, b"PE\0\0");
        put(&mut buf, 0x84, &machine.to_le_bytes());
        put(&mut buf, 0x86, &2u16.to_le_bytes()); // sections
        put(&mut buf, 0x94, &240u16.to_le_bytes()); // optional header size
        let opt = 0x98;
        put(&mut buf, opt, &0x20bu16.to_le_bytes());
        put(&mut buf, opt + 24, &BASE.to_le_bytes());
        put(&mut buf, opt + 60, &0x200u32.to_le_bytes()); // size of headers
        put(&mut buf, opt + 112 + 8, &0x2000u32.to_le_bytes()); // import directory
        for (i, (name, rva, raw, size)) in [
            (".text", 0x1000u32, 0x200u32, 0x200u32),
            (".rdata", 0x2000, 0x400, 0x1000),
        ]
        .into_iter()
        .enumerate()
        {
            let s = opt + 240 + i * 40;
            put(&mut buf, s, name.as_bytes());
            put(&mut buf, s + 8, &size.to_le_bytes());
            put(&mut buf, s + 12, &rva.to_le_bytes());
            put(&mut buf, s + 16, &size.to_le_bytes());
            put(&mut buf, s + 20, &raw.to_le_bytes());
        }

        // `.rdata`: descriptors, then per DLL its name, its lookup table, its slots and the names.
        let file = |rva: u32| (rva - 0x2000 + 0x400) as usize;
        let mut next = 0x2000 + (dlls.len() as u32 + 1) * 20;
        let mut take = |len: usize| {
            let at = next;
            next += (len as u32).next_multiple_of(8);
            at
        };
        let mut slots = Vec::new();
        for (i, (dll, functions)) in dlls.iter().enumerate() {
            let name = take(dll.len() + 1);
            put(&mut buf, file(name), dll.as_bytes());
            let lookup = take((functions.len() + 1) * 8);
            let first_slot = take((functions.len() + 1) * 8);
            for (n, function) in functions.iter().enumerate() {
                let entry = match function.strip_prefix('#') {
                    Some(ordinal) => 1 << 63 | ordinal.parse::<u64>().unwrap(),
                    None => {
                        let hint_name = take(2 + function.len() + 1);
                        put(&mut buf, file(hint_name) + 2, function.as_bytes());
                        u64::from(hint_name)
                    }
                };
                put(&mut buf, file(lookup) + n * 8, &entry.to_le_bytes());
            }
            slots.push(
                (0..functions.len() as u64)
                    .map(|n| u64::from(first_slot) + n * 8)
                    .collect(),
            );
            let descriptor = 0x400 + i * 20;
            put(&mut buf, descriptor, &lookup.to_le_bytes());
            put(&mut buf, descriptor + 12, &name.to_le_bytes());
            put(&mut buf, descriptor + 16, &first_slot.to_le_bytes());
        }
        (buf, slots)
    }

    #[test]
    fn finds_every_slot_of_a_function_by_name() {
        for machine in [0x8664, 0xaa64] {
            let (bytes, slots) = pe_with_imports(
                machine,
                &[
                    ("user32.dll", &["FlashWindowEx"]),
                    (
                        "SHELL32.dll",
                        &["#680", "ShellExecuteExW", "ShellExecuteW", "ShellExecuteWx"],
                    ),
                    ("shell32.dll", &["ShellExecuteW"]),
                ],
            );
            let img = BinaryImage::from_bytes(&bytes).unwrap();
            assert_eq!(
                import_slots(&img, "shell32.dll", "ShellExecuteW"),
                [slots[1][2], slots[2][0]]
            );
            assert_eq!(
                import_slots(&img, "user32.dll", "FlashWindowEx"),
                [slots[0][0]]
            );

            // Another DLL, another case of the function name or a longer DLL name is a different
            // import.
            assert!(import_slots(&img, "user32.dll", "ShellExecuteW").is_empty());
            assert!(import_slots(&img, "shell32.dll", "shellexecutew").is_empty());
            assert!(import_slots(&img, "shell32", "ShellExecuteW").is_empty());
        }
    }

    #[test]
    fn broken_import_tables_yield_no_slot() {
        let (bytes, _) = pe_with_imports(0x8664, &[("shell32.dll", &["ShellExecuteW"])]);
        let found = |patch: &dyn Fn(&mut Vec<u8>)| {
            let mut broken = bytes.clone();
            patch(&mut broken);
            let img = BinaryImage::from_bytes(&broken).unwrap();
            import_slots(&img, "shell32.dll", "ShellExecuteW").len()
        };
        assert_eq!(found(&|_| {}), 1);
        // No import directory, a directory outside the file, no name table, a name outside the
        // file.
        assert_eq!(found(&|b| put(b, 0x98 + 120, &[0; 4])), 0);
        assert_eq!(found(&|b| put(b, 0x98 + 120, &[0xff; 4])), 0);
        assert_eq!(found(&|b| put(b, 0x400, &[0; 4])), 0);
        assert_eq!(found(&|b| put(b, 0x400 + 12, &[0xff, 0xff, 0xff, 0x7f])), 0);
    }
}
