//! Pipeline 1 (`app_api::menu::MenuItem`, `0x210` B) context-menu choke point and per-kind
//! target capture detours: Message, ChatImage, Guild, Channel, Role, and SearchResult.

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
use phencord_hook::InlineHook;

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
use super::layout;
#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
use super::registry::{self, normalize_menu_label};
#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
use super::targets::{
    classify_app_menu, inspect_app_items, record_channel_target, record_guild_target,
    record_msg_target, record_role_target, record_search_target,
};
#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
use super::MenuAddrs;

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
static ORIG_CONVERT_APP_MENU: AtomicUsize = AtomicUsize::new(0);
#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
static ORIG_MSG_MENU_ITEMS: AtomicUsize = AtomicUsize::new(0);
#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
static ORIG_GUILD_MENU_ITEMS: AtomicUsize = AtomicUsize::new(0);
#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
static ORIG_CHANNEL_MENU_ITEMS: AtomicUsize = AtomicUsize::new(0);
#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
static ORIG_ROLE_MENU_ITEMS: AtomicUsize = AtomicUsize::new(0);
#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
static ORIG_ROLE_SETTINGS_MENU_ITEMS: AtomicUsize = AtomicUsize::new(0);
#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
static ORIG_SEARCH_RESULT_MENU: AtomicUsize = AtomicUsize::new(0);

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
/// Installs Pipeline 1 choke-point and target-capture hooks lazily on first Pipeline 1 subscriber.
///
/// # Safety
/// Every non-zero address in `addrs` must be a valid function entry in the live Discord image.
pub(super) unsafe fn attach(addrs: &MenuAddrs) -> bool {
    if addrs.convert_app_menu == 0 || addrs.alloc == 0 || addrs.dealloc == 0 {
        return false;
    }
    if layout::app_item_stride() == 0 {
        log::warn!("menus: pipeline1 refused, menu item stride is not a supported layout");
        return false;
    }
    let mut attached_any = false;
    let specs: [(&str, usize, usize, &AtomicUsize); 7] = [
        (
            "convert_app_menu",
            addrs.convert_app_menu,
            convert_app_menu_detour as *const () as usize,
            &ORIG_CONVERT_APP_MENU,
        ),
        (
            "msg_menu_items",
            addrs.msg_menu_items,
            msg_menu_items_detour as *const () as usize,
            &ORIG_MSG_MENU_ITEMS,
        ),
        (
            "guild_menu_items",
            addrs.guild_menu_items,
            guild_menu_items_detour as *const () as usize,
            &ORIG_GUILD_MENU_ITEMS,
        ),
        (
            "channel_menu_items",
            addrs.channel_menu_items,
            channel_menu_items_detour as *const () as usize,
            &ORIG_CHANNEL_MENU_ITEMS,
        ),
        (
            "role_menu_items",
            addrs.role_menu_items,
            role_menu_items_detour as *const () as usize,
            &ORIG_ROLE_MENU_ITEMS,
        ),
        (
            "role_settings_menu_items",
            addrs.role_settings_menu_items,
            role_settings_menu_items_detour as *const () as usize,
            &ORIG_ROLE_SETTINGS_MENU_ITEMS,
        ),
        (
            "search_result_menu",
            addrs.search_result_menu,
            search_result_menu_detour as *const () as usize,
            &ORIG_SEARCH_RESULT_MENU,
        ),
    ];

    for (name, target, detour, slot) in specs {
        if target == 0 || slot.load(Ordering::Acquire) != 0 {
            continue;
        }
        // SAFETY: `target` is a verified function entry in the live Discord image; `attach_sret_into`
        // publishes the trampoline into `slot` with Release ordering before patching target bytes.
        match unsafe { InlineHook::attach_sret_into(target, detour, slot) } {
            Ok(hook) => {
                std::mem::forget(hook);
                log::info!("menus: attached pipeline1 hook '{name}'");
                if name == "convert_app_menu" {
                    attached_any = true;
                }
            }
            Err(e) => {
                log::warn!("menus: pipeline1 hook '{name}' failed: {e}");
                if name == "convert_app_menu" {
                    return false;
                }
            }
        }
    }
    attached_any || ORIG_CONVERT_APP_MENU.load(Ordering::Acquire) != 0
}

#[cfg(not(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
)))]
pub(super) unsafe fn attach(_addrs: &super::MenuAddrs) -> bool {
    false
}

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
unsafe extern "C-unwind" fn convert_app_menu_detour(
    out: *mut u8,
    items_ptr: *const u8,
    items_len: usize,
    prefix_ptr: *const u8,
    prefix_len: usize,
) -> *mut u8 {
    type FnTy = unsafe extern "C-unwind" fn(*mut u8, *const u8, usize, *const u8, usize) -> *mut u8;
    // SAFETY: `ORIG_CONVERT_APP_MENU` was published by `attach_sret_into` before hooking.
    let orig: FnTy = unsafe { std::mem::transmute(ORIG_CONVERT_APP_MENU.load(Ordering::Acquire)) };

    if prefix_len == 0
        && !items_ptr.is_null()
        && items_len > 0
        && items_len <= 128
        && registry::has_pipeline1_contributors()
    {
        // SAFETY: `items_ptr` is a live `&[app_api::menu::MenuItem]` of length `items_len`.
        let summary = unsafe { inspect_app_items(items_ptr, items_len) };
        let targets = classify_app_menu(&summary, items_len);
        if !targets.is_empty() {
            let mut existing_ids = summary.existing_ids;
            let mut existing_labels = summary.existing_labels;
            // Each `BuiltAppMenuItem` drops its local `SharedString` and `RcBox` refs via RAII
            // `Drop` even if `orig` unwinds across `C-unwind`.
            let mut built = Vec::new();
            for target in &targets {
                for prep in
                    registry::collect_prepared_items(target, &existing_ids, &existing_labels)
                {
                    existing_ids.insert(prep.id.clone());
                    existing_labels.insert(normalize_menu_label(&prep.label));
                    if let Some(item) = layout::build_app_api_menu_item(&prep) {
                        built.push(item);
                    } else {
                        registry::release_slot(prep.slot_id);
                    }
                }
            }
            if !built.is_empty() {
                let stride = layout::app_item_stride();
                let total_len = items_len + built.len();
                let mut tmp = vec![0u64; (total_len * stride).div_ceil(8)];
                let tmp_ptr = tmp.as_mut_ptr().cast::<u8>();
                // SAFETY: `tmp` is 8-byte aligned (`Vec<u64>`) and borrows `items_ptr[0..items_len]`
                // plus `built[..]` at exact `stride` (`0x210` or `0x220`) only for the duration of
                // `orig`; `built` drops afterward on both normal return and `C-unwind`.
                return unsafe {
                    std::ptr::copy_nonoverlapping(items_ptr, tmp_ptr, items_len * stride);
                    for (idx, item) in built.iter().enumerate() {
                        std::ptr::copy_nonoverlapping(
                            item.buf.as_ptr(),
                            tmp_ptr.add((items_len + idx) * stride),
                            stride,
                        );
                    }
                    orig(
                        out,
                        tmp_ptr as *const u8,
                        total_len,
                        prefix_ptr,
                        prefix_len,
                    )
                };
            }
        }
    }

    // SAFETY: forward unmodified arguments to original converter.
    unsafe { orig(out, items_ptr, items_len, prefix_ptr, prefix_len) }
}

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
unsafe fn capture_msg_target(target: *const u8) {
    if (target as usize) > 0x10000 {
        // SAFETY: `target` is `&MessageMenuTarget` (`+msg_off = *const Message`,
        // `+msg_off+0x10 = channel_id`, `+msg_off+0x18 = msg_id`; `Message` has `+0x1E8 = msg_id`,
        // `+0x1F0 = channel_id`, `+0x1D0->+0x38 = author_id`).
        let msg_off = layout::msg_target_msg_off();
        unsafe {
            let msg_ptr = target.add(msg_off).cast::<*const u8>().read();
            let mut ch = target.add(msg_off + 0x10).cast::<u64>().read();
            let mut mid = target.add(msg_off + 0x18).cast::<u64>().read();
            let mut author = 0u64;
            if (msg_ptr as usize) > 0x10000 {
                let m_id = msg_ptr.add(0x1E8).cast::<u64>().read();
                let m_ch = msg_ptr.add(0x1F0).cast::<u64>().read();
                if m_id != 0 {
                    mid = m_id;
                }
                if m_ch != 0 {
                    ch = m_ch;
                }
                let author_ptr = msg_ptr.add(0x1D0).cast::<*const u8>().read();
                if (author_ptr as usize) > 0x10000 {
                    author = author_ptr.add(0x38).cast::<u64>().read();
                }
            }
            record_msg_target(mid, ch, author);
        }
    }
}

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
#[allow(clippy::too_many_arguments)]
unsafe extern "C-unwind" fn msg_menu_items_detour(
    out: *mut u8,
    target: *const u8,
    a3: usize,
    a4: usize,
    a5: f32,
    a6: u8,
    a7: u8,
    a8: usize,
) -> *mut u8 {
    // SAFETY: `target` is the live `&MessageMenuTarget` argument of the hooked builder.
    unsafe { capture_msg_target(target) };
    type FnTy =
        unsafe extern "C-unwind" fn(*mut u8, *const u8, usize, usize, f32, u8, u8, usize) -> *mut u8;
    // SAFETY: trampoline published before hook installation.
    unsafe {
        let orig: FnTy = std::mem::transmute(ORIG_MSG_MENU_ITEMS.load(Ordering::Acquire));
        orig(out, target, a3, a4, a5, a6, a7, a8)
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe extern "C-unwind" fn msg_menu_items_detour(
    out: *mut u8,
    target: *const u8,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
    scale: f32,
) -> *mut u8 {
    // SAFETY: `target` is the live `&MessageMenuTarget` argument of the hooked builder.
    unsafe { capture_msg_target(target) };
    type FnTy =
        unsafe extern "C-unwind" fn(*mut u8, *const u8, usize, usize, usize, usize, f32) -> *mut u8;
    // SAFETY: trampoline published before hook installation.
    unsafe {
        let orig: FnTy = std::mem::transmute(ORIG_MSG_MENU_ITEMS.load(Ordering::Acquire));
        orig(out, target, a3, a4, a5, a6, scale)
    }
}

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
unsafe extern "C-unwind" fn guild_menu_items_detour(
    out: *mut u8,
    client_arc: usize,
    guild_id: u64,
    flag: usize,
    extra: usize,
) -> *mut u8 {
    record_guild_target(guild_id);
    type FnTy = unsafe extern "C-unwind" fn(*mut u8, usize, u64, usize, usize) -> *mut u8;
    // SAFETY: trampoline published before hook installation.
    unsafe {
        let orig: FnTy = std::mem::transmute(ORIG_GUILD_MENU_ITEMS.load(Ordering::Acquire));
        orig(out, client_arc, guild_id, flag, extra)
    }
}

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
unsafe extern "C-unwind" fn channel_menu_items_detour(
    out: *mut u8,
    channel_id: u64,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> *mut u8 {
    record_channel_target(channel_id);
    type FnTy = unsafe extern "C-unwind" fn(*mut u8, u64, usize, usize, usize, usize) -> *mut u8;
    // SAFETY: trampoline published before hook installation.
    unsafe {
        let orig: FnTy = std::mem::transmute(ORIG_CHANNEL_MENU_ITEMS.load(Ordering::Acquire));
        orig(out, channel_id, a3, a4, a5, a6)
    }
}

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
unsafe extern "C-unwind" fn role_menu_items_detour(out: *mut u8, role_id: u64) -> *mut u8 {
    record_role_target(role_id);
    type FnTy = unsafe extern "C-unwind" fn(*mut u8, u64) -> *mut u8;
    // SAFETY: trampoline published before hook installation.
    unsafe {
        let orig: FnTy = std::mem::transmute(ORIG_ROLE_MENU_ITEMS.load(Ordering::Acquire));
        orig(out, role_id)
    }
}

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
unsafe extern "C-unwind" fn role_settings_menu_items_detour(out: *mut u8, role_id: u64) -> *mut u8 {
    record_role_target(role_id);
    type FnTy = unsafe extern "C-unwind" fn(*mut u8, u64) -> *mut u8;
    // SAFETY: trampoline published before hook installation.
    unsafe {
        let orig: FnTy = std::mem::transmute(ORIG_ROLE_SETTINGS_MENU_ITEMS.load(Ordering::Acquire));
        orig(out, role_id)
    }
}

#[cfg(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64")
))]
unsafe extern "C-unwind" fn search_result_menu_detour(
    out: *mut u8,
    msg_ptr: *const u8,
    guild_tag: usize,
    guild_id: u64,
    a4: usize,
    a5: usize,
    a6: usize,
) -> *mut u8 {
    if (msg_ptr as usize) > 0x10000 {
        // SAFETY: `msg_ptr` is `&Message` (`+0x1E8 = message_id`, `+0x1F0 = channel_id`,
        // `*([+0x1D0]) + 0x38 = author_id`); `guild_tag == 1` carries `Some(guild_id)`.
        unsafe {
            let mid = msg_ptr.add(0x1E8).cast::<u64>().read();
            let ch = msg_ptr.add(0x1F0).cast::<u64>().read();
            let author_ptr = msg_ptr.add(0x1D0).cast::<*const u8>().read();
            let author = if (author_ptr as usize) > 0x10000 {
                author_ptr.add(0x38).cast::<u64>().read()
            } else {
                0
            };
            let gid = if guild_tag == 1 { guild_id } else { 0 };
            record_search_target(mid, ch, gid, author);
        }
    }
    type FnTy =
        unsafe extern "C-unwind" fn(*mut u8, *const u8, usize, u64, usize, usize, usize) -> *mut u8;
    // SAFETY: trampoline published before hook installation.
    unsafe {
        let orig: FnTy = std::mem::transmute(ORIG_SEARCH_RESULT_MENU.load(Ordering::Acquire));
        orig(out, msg_ptr, guild_tag, guild_id, a4, a5, a6)
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests;
