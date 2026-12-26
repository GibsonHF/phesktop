use std::sync::atomic::Ordering;
use std::sync::PoisonError;

use phencord_common::PhencordConfig;
use phencord_sigscan::{locate_all, BinaryImage};
use serde_json::json;

use crate::plugin_bus::composer_hooks::tests::DETOUR_TEST_LOCK;
use crate::plugin_bus::message_gates::{
    sync_message_gate_hooks, ORIG_UPLOAD_SLOT_REQ, ORIG_UPLOAD_SLOT_REQ_ALT,
};
use crate::plugin_bus::retry::SyncOutcome;
use crate::plugin_bus::set_discord_allocator;

const STRING_TAG: u64 = 0x8000_0000_0000_0003;
const LIBC_IMPORTS: &[&str] = &[
    "bcmp",
    "free",
    "malloc",
    "memcmp",
    "memcpy",
    "memmove",
    "memset",
    "posix_memalign",
    "realloc",
];

fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn map_image(file: &[u8]) -> usize {
    let phoff = word(file, 0x20) as usize;
    let phnum = u16::from_le_bytes([file[0x38], file[0x39]]) as usize;
    let headers: Vec<&[u8]> = (0..phnum).map(|i| &file[phoff + i * 56..][..56]).collect();
    let kind = |h: &[u8]| u32::from_le_bytes(h[..4].try_into().unwrap());
    let span = headers
        .iter()
        .filter(|h| kind(h) == 1)
        .map(|h| (word(h, 16) + word(h, 40)) as usize)
        .max()
        .unwrap();
    let base = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            span,
            libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    assert_ne!(base, libc::MAP_FAILED);
    let base = base as usize;
    for h in headers.iter().filter(|h| kind(h) == 1) {
        let (offset, vaddr, size) = (word(h, 8), word(h, 16), word(h, 32));
        let from = &file[offset as usize..(offset + size) as usize];
        unsafe {
            std::ptr::copy_nonoverlapping(
                from.as_ptr(),
                (base + vaddr as usize) as *mut u8,
                from.len(),
            );
        }
    }
    relocate(base, headers.iter().find(|h| kind(h) == 2).unwrap());
    base
}

fn relocate(base: usize, dynamic: &[u8]) {
    let read = |addr: u64| unsafe { ((base + addr as usize) as *const u64).read_unaligned() };
    let mut tags = std::collections::HashMap::new();
    let mut at = word(dynamic, 16);
    while read(at) != 0 {
        tags.insert(read(at), read(at + 8));
        at += 16;
    }
    let (strtab, symtab) = (tags[&5], tags[&6]);
    for (table, size) in [(tags[&7], tags[&8]), (tags[&23], tags[&2])] {
        for entry in (table..table + size).step_by(24) {
            let (slot, info, addend) = (read(entry), read(entry + 8), read(entry + 16));
            let target = (base + slot as usize) as *mut u64;
            let value = match info & 0xffff_ffff {
                8 => Some(base as u64 + addend),
                1 | 6 | 7 => {
                    let name_off = read(symtab + (info >> 32) * 24) & 0xffff_ffff;
                    let name = unsafe {
                        std::ffi::CStr::from_ptr((base + (strtab + name_off) as usize) as *const _)
                    };
                    LIBC_IMPORTS
                        .contains(&name.to_str().unwrap_or(""))
                        .then(|| unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) as u64 })
                }
                _ => None,
            };
            if let Some(value) = value {
                unsafe { target.write_unaligned(value) };
            }
        }
    }
}

fn got_call_target(func: usize) -> usize {
    let code = unsafe { std::slice::from_raw_parts(func as *const u8, 64) };
    let at = code.windows(2).position(|w| w == [0xff, 0x15]).unwrap();
    let rel = i32::from_le_bytes(code[at + 2..at + 6].try_into().unwrap());
    let slot = (func + at + 6).wrapping_add_signed(rel as isize);
    unsafe { (slot as *const usize).read_unaligned() }
}

unsafe extern "C" fn host_alloc(size: usize, align: usize) -> *mut u8 {
    let mut ptr = std::ptr::null_mut();
    unsafe { libc::posix_memalign(&raw mut ptr, align.max(8), size) };
    ptr.cast()
}

unsafe extern "C" fn host_dealloc(ptr: *mut u8, _size: usize, _align: usize) {
    unsafe { libc::free(ptr.cast()) };
}

fn redirect(func: usize, to: usize) {
    let jump = [&[0x48, 0xb8][..], &to.to_le_bytes(), &[0xff, 0xe0]].concat();
    unsafe { std::ptr::copy_nonoverlapping(jump.as_ptr(), func as *mut u8, jump.len()) };
}

fn stub_random_keys(builder: usize) {
    let keys = got_call_target(got_call_target(builder));
    let zero_keys = [0x31u8, 0xc0, 0x31, 0xd2, 0xc3];
    unsafe {
        std::ptr::copy_nonoverlapping(zero_keys.as_ptr(), keys as *mut u8, zero_keys.len());
    }
}

fn string_values(map: &[u64; 9]) -> Vec<String> {
    let entries = (1..8)
        .find(|&i| (3..=8).contains(&map[i + 1]) && map[i] > 0x10000 && map[i - 1] >= map[i + 1])
        .expect("entries vector");
    let (ptr, len) = (map[entries] as usize, map[entries + 1] as usize);
    let words = unsafe { std::slice::from_raw_parts(ptr as *const u64, len * 0x68 / 8) };
    words
        .windows(4)
        .filter(|w| w[0] == STRING_TAG && w[2] > 0x10000 && w[3] <= w[1] && w[3] < 512)
        .map(|w| {
            let bytes = unsafe { std::slice::from_raw_parts(w[2] as *const u8, w[3] as usize) };
            String::from_utf8_lossy(bytes).into_owned()
        })
        .collect()
}

fn pending_upload(filename: &str, id: u64, filename_off: usize, id_off: usize) -> Vec<u64> {
    let mut pending = vec![0u64; id_off / 8 + 1];
    for none in [0x200, 0x230, 0x248, 0x318, 0x328] {
        pending[none / 8] = u64::MAX;
    }
    pending[filename_off / 8] = filename.len() as u64;
    pending[filename_off / 8 + 1] = filename.as_ptr() as u64;
    pending[filename_off / 8 + 2] = filename.len() as u64;
    pending[id_off / 8] = id;
    pending
}

#[test]
#[ignore = "needs PHENCORD_PHOENIX_BIN"]
fn real_upload_slot_builders_send_the_anonymised_name() {
    let path = std::env::var("PHENCORD_PHOENIX_BIN").expect("PHENCORD_PHOENIX_BIN");
    let file = std::fs::read(path).unwrap();
    let report = locate_all(&BinaryImage::from_bytes(&file).unwrap());
    let hooks = report.plugin_hooks.as_ref().expect("plugin hook sigs");
    let tap = report
        .gpui
        .as_ref()
        .ok()
        .and_then(|g| g.ui_tap)
        .expect("ui tap");
    let gates = &hooks.message_gates;
    let filename_off = gates.upload_filename_off.expect("filename offset");
    let id_off = gates.upload_id_off.expect("id offset");
    let primary = gates.upload_slot_req_rva.expect("primary builder") as usize;
    let alt = gates.upload_slot_req_alt_rva.map(|rva| rva as usize);

    let _det = DETOUR_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let base = map_image(&file);
    stub_random_keys(base + primary);
    redirect(base + tap.alloc_rva as usize, host_alloc as *const () as usize);
    redirect(base + tap.dealloc_rva as usize, host_dealloc as *const () as usize);
    unsafe {
        set_discord_allocator(
            base + tap.alloc_rva as usize,
            base + tap.dealloc_rva as usize,
        );
    }

    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("anonymiseFileNames", "method", json!("1"));
    cfg.set_plugin_setting("anonymiseFileNames", "consistent", json!("anon_file"));
    cfg.plugins.insert("anonymiseFileNames".to_owned(), true);
    crate::plugins::init_at_boot(&cfg);

    let mut outcome = SyncOutcome::default();
    unsafe { sync_message_gate_hooks(base, hooks, false, true, &mut outcome) };
    assert_ne!(ORIG_UPLOAD_SLOT_REQ.load(Ordering::Acquire), 0);

    for builder in [Some(primary), alt].into_iter().flatten() {
        let name = "private_notes.txt";
        let pending = pending_upload(name, 5, filename_off, id_off);
        let mut map = [0u64; 9];
        unsafe {
            let call: unsafe extern "C" fn(*mut u64, *const u64, *const u8, usize) -> usize =
                std::mem::transmute(base + builder);
            call(map.as_mut_ptr(), pending.as_ptr(), b"0".as_ptr(), 1);
        }
        let values = string_values(&map);
        assert!(values.contains(&"anon_file.txt".to_owned()), "{values:?}");
        assert!(!values.contains(&name.to_owned()), "{values:?}");
    }

    ORIG_UPLOAD_SLOT_REQ.store(0, Ordering::Release);
    ORIG_UPLOAD_SLOT_REQ_ALT.store(0, Ordering::Release);
    cfg.plugins.insert("anonymiseFileNames".to_owned(), false);
    crate::plugins::apply_config(&cfg);
}
