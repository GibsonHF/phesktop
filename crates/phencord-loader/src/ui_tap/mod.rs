//! Live UI tap: `HookCaps::UI` plugins see and change Discord's element tree while it is laid out.
//!
//! Two inline hooks, attached only once an enabled plugin asks for `HookCaps::UI`:
//! - every `Div` passes `Window::with_image_cache` (`UiTapSigs::div_layout_rva`) right before its
//!   children are laid out; plugins get it in `on_ui` and may insert, remove or hide there,
//! - every text passes the text model builder (`UiTapSigs::text_model_rva`); after the original
//!   ran, plugins may rewrite it in `on_ui_text`.
//!
//! A per-thread stack of the `Div`s being laid out gives ancestors (`msg#<id>` around a hover bar)
//! and text scopes. Discord reuses unchanged views between frames, so a change of plugins or of
//! their data needs a full re-layout of the main window ([`request_refresh`]).

mod alloc;
mod hook;
mod ids;
mod layout;
mod listen;
#[cfg(target_os = "macos")]
mod mac_window;
mod node;
#[cfg(test)]
mod node_fixture;
mod raw;
mod refresh;
mod table;
mod text;
#[cfg(test)]
mod text_fixture;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use phencord_hook::InlineHook;
use phencord_sigscan::{GpuiSigs, StyleOffsets};

#[cfg(test)]
pub(crate) use alloc::free_bytes;
#[cfg(test)]
pub(crate) use alloc::test_hooks::Guard as AllocGuard;
pub(crate) use alloc::{owned_copy, owned_shared_string, rc_box};
pub(crate) use listen::decode_click_event;
pub use node::UiNode;
#[cfg(test)]
pub(crate) use node_fixture::{
    with_test_ui_node, with_test_ui_node_failing_push, TestNodeSpec, TestPathEntry,
};
#[cfg(target_os = "windows")]
pub use refresh::{forget_window, input_window_destroyed};
pub use refresh::request_refresh;
#[cfg(test)]
pub(crate) use refresh::tests as refresh_tests;
pub use text::{TextContext, UiText};
#[cfg(test)]
pub(crate) use text_fixture::{with_test_ui_text, with_test_ui_text_runs};

use crate::plugins::api::UiAction;
use table::Table;

type DivInteractivityFn = unsafe extern "C" fn(*mut u8) -> *mut u8;

/// Resolved addresses and offsets for this Discord build.
pub(crate) struct TapSyms {
    div_layout: usize,
    text_model: Option<usize>,
    text_runs_off: usize,
    div_interactivity: DivInteractivityFn,
    element_id_off: usize,
    style_off: usize,
    automation_id_off: Option<usize>,
    display_off: Option<usize>,
    background_off: Option<usize>,
    style: Option<StyleOffsets>,
    mouse_down_vec_off: Option<usize>,
    mouse_up_vec_off: Option<usize>,
    click_vec_off: Option<usize>,
    aux_click_vec_off: Option<usize>,
    app_propagate_off: Option<usize>,
    hitbox_is_hovered: Option<listen::HitboxIsHoveredFn>,
    window_id_stack_off: Option<usize>,
    occlude_off: Option<usize>,
}

static SYMS: OnceLock<TapSyms> = OnceLock::new();
/// Held through a whole [`sync`], so syncs apply one after another.
static ATTACH_LOCK: Mutex<()> = Mutex::new(());
/// Plugins are called only while this is set; the hooks stay attached once attached.
static ACTIVE: AtomicBool = AtomicBool::new(false);
static TABLE: RwLock<Option<Arc<Table>>> = RwLock::new(None);
/// Bumped with every new [`TABLE`]; the UI thread reloads its snapshot when it changes.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// The latest `wanted` of [`sync`]. Every sync applies the value it finds under `ATTACH_LOCK`,
/// so the last one applies the latest, also when it runs later on the UI thread.
static WANTED: AtomicBool = AtomicBool::new(false);
/// Patching waits for the UI thread: a message for [`on_ui_thread`] is posted, or is posted once
/// the UI thread has a window to take it ([`host_window_changed`]).
static SYNC_DEFERRED: AtomicBool = AtomicBool::new(false);

/// Stores the UI tap addresses. Attaches nothing.
///
/// # Safety
/// `base_live` must be the live base address of the running Discord image and `sigs` the GPUI
/// signatures sigscan verified against it.
pub unsafe fn init(base_live: usize, sigs: &GpuiSigs) {
    // The loader boots on Discord's main thread, before its entry point.
    crate::native_input::remember_boot_thread();
    let Some(t) = sigs.ui_tap else {
        log::info!("ui_tap: not available in this Discord build, UI plugins stay inactive");
        return;
    };
    let Some(inter_rva) = sigs.div_interactivity_rva else {
        log::info!("ui_tap: Div::interactivity not found, UI plugins stay inactive");
        return;
    };
    let at = |rva: u64| base_live.wrapping_add(rva as usize);
    // SAFETY: both are Discord's allocator entry points verified by sigscan (`locate_ui_tap`).
    unsafe { alloc::set(at(t.alloc_rva), at(t.dealloc_rva)) };
    let enable_listeners = cfg!(any(
        target_os = "windows",
        target_os = "macos",
        all(target_os = "linux", target_arch = "x86_64")
    ));
    let hitbox_is_hovered = if enable_listeners {
        t.hitbox_is_hovered_rva
            .or(sigs.hitbox_is_hovered_rva)
            .map(|rva| {
                // SAFETY: `rva` is the verified `Hitbox::is_hovered` entry point.
                unsafe { std::mem::transmute::<usize, listen::HitboxIsHoveredFn>(at(rva)) }
            })
    } else {
        None
    };
    let text_model = t.text_model_rva.zip(t.text_model_runs_off);
    let _ = SYMS.set(TapSyms {
        div_layout: at(t.div_layout_rva),
        text_model: text_model.map(|(rva, _)| at(rva)),
        text_runs_off: text_model.map_or(0, |(_, runs_off)| runs_off),
        // SAFETY: `inter_rva` is the verified `Div::interactivity` accessor.
        div_interactivity: unsafe {
            std::mem::transmute::<usize, DivInteractivityFn>(at(inter_rva))
        },
        element_id_off: t.element_id_off,
        style_off: t.style_off,
        automation_id_off: t.automation_id_off,
        display_off: sigs.style.as_ref().and_then(|s| s.display),
        background_off: sigs.style.as_ref().map(|s| s.background),
        style: sigs.style,
        mouse_down_vec_off: enable_listeners.then_some(t.mouse_down_vec_off).flatten(),
        mouse_up_vec_off: enable_listeners.then_some(t.mouse_up_vec_off).flatten(),
        click_vec_off: enable_listeners.then_some(t.click_vec_off).flatten(),
        aux_click_vec_off: enable_listeners.then_some(t.aux_click_vec_off).flatten(),
        app_propagate_off: enable_listeners.then_some(t.app_propagate_off).flatten(),
        hitbox_is_hovered,
        window_id_stack_off: t.window_id_stack_off,
        occlude_off: sigs.interactivity_occlude_off,
    });
}

/// Attaches a left-click listener to the `Interactivity` of a `Div` built by Phencord that has an
/// element id and is not laid out yet.
///
/// # Safety
/// `inter` must be the live `Interactivity` of such a `Div`.
pub(crate) unsafe fn push_click(inter: *mut u8, plugin: usize, action: UiAction) -> bool {
    let Some(syms) = SYMS.get() else {
        return false;
    };
    // SAFETY: the caller upholds the contract above and `syms` belongs to this Discord build.
    unsafe { listen::push_click(inter, syms, plugin, action, false) }
}

pub(crate) fn main_window() -> usize {
    refresh::MAIN_WINDOW.load(Ordering::Acquire)
}

/// Attaches both hooks once, under `ATTACH_LOCK`. Returns whether the `Div` hook is live.
fn attach() -> bool {
    #[cfg(test)]
    if let Some(attached) = tests::fake_attach() {
        return attached;
    }
    let Some(syms) = SYMS.get() else {
        return false;
    };
    if hook::ORIG_DIV_LAYOUT.load(Ordering::Acquire) == 0 {
        // SAFETY: `div_layout` is the verified `with_image_cache` entry; the trampoline is
        // published into `ORIG_DIV_LAYOUT` before the prologue is patched.
        match unsafe {
            InlineHook::attach_into(
                syms.div_layout,
                hook::div_layout_detour as *const () as usize,
                &hook::ORIG_DIV_LAYOUT,
            )
        } {
            Ok(h) => {
                let _ = h.leak();
                log::info!("ui_tap: attached Div layout hook");
            }
            Err(e) => {
                log::warn!("ui_tap: Div layout hook failed: {e}");
                return false;
            }
        }
    }
    if let Some(addr) = syms.text_model {
        if hook::ORIG_TEXT_MODEL.load(Ordering::Acquire) == 0 {
            // SAFETY: `addr` is the verified text model builder; trampoline published first.
            match unsafe {
                InlineHook::attach_into(
                    addr,
                    hook::text_model_detour as *const () as usize,
                    &hook::ORIG_TEXT_MODEL,
                )
            } {
                Ok(h) => {
                    let _ = h.leak();
                    log::info!("ui_tap: attached text model hook");
                }
                Err(e) => log::warn!("ui_tap: text model hook failed, text scopes inactive: {e}"),
            }
        }
    }
    true
}

/// Whether one of the hooks still has to be patched in.
fn needs_attach() -> bool {
    let Some(syms) = SYMS.get() else {
        return false;
    };
    hook::ORIG_DIV_LAYOUT.load(Ordering::Acquire) == 0
        || (syms.text_model.is_some() && hook::ORIG_TEXT_MODEL.load(Ordering::Acquire) == 0)
}

/// Whether patching has to wait for Discord's UI thread. Windows patches without stopping
/// threads, and a thread inside a prologue being overwritten would go on in the middle of the
/// jump. Only the UI thread runs the two hooked functions (both take the `gpui::Window`, which is
/// neither `Send` nor `Sync`), and while it handles a message it is not inside a prologue. The
/// boot sync runs on that thread before Discord's entry point.
fn attach_waits_for_ui_thread() -> bool {
    #[cfg(test)]
    if let Some(waits) = tests::fake_attach_waits() {
        return waits;
    }
    needs_attach() && crate::native_input::off_ui_thread()
}

/// Leaves patching to the UI thread, where [`on_ui_thread`] syncs again. A message that cannot be
/// posted yet goes with the next sync or the next host window.
fn defer_attach() {
    SYNC_DEFERRED.store(true, Ordering::Release);
    if !refresh::post() {
        log::info!("ui_tap: UI plugins attach once Discord's UI thread takes messages");
    }
}

/// Follows the active plugins (called by `plugin_bus::ensure_caps`): attaches the hooks the first
/// time a UI plugin is enabled, rebuilds the target table, and lays the window out again when the
/// set of UI plugins or the config they read changed.
pub fn sync(wanted: bool) {
    WANTED.store(wanted, Ordering::Release);
    apply_wanted();
}

fn apply_wanted() {
    let _guard = ATTACH_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let wanted = WANTED.load(Ordering::Acquire);
    let live = wanted
        && if attach_waits_for_ui_thread() {
            defer_attach();
            hook::ORIG_DIV_LAYOUT.load(Ordering::Acquire) != 0
        } else {
            attach()
        };
    let (plugins, config) = if live {
        ui_plugins()
    } else {
        (Vec::new(), Arc::default())
    };
    let relayout = {
        let mut table = TABLE.write().unwrap_or_else(PoisonError::into_inner);
        let relayout = changes_layout(table.as_deref(), live, &plugins, &config);
        if relayout {
            *table = live.then(|| Arc::new(Table::new(plugins, config)));
            GENERATION.fetch_add(1, Ordering::AcqRel);
        }
        relayout
    };
    ACTIVE.store(live, Ordering::SeqCst);
    if !live {
        refresh::tap_off(relayout);
    } else if relayout {
        request_refresh();
    }
}

fn ui_plugins() -> (
    Vec<crate::plugins::UiPlugin>,
    Arc<phencord_common::PhencordConfig>,
) {
    #[cfg(test)]
    if let Some(found) = tests::fake_ui_plugins() {
        return found;
    }
    crate::plugins::ui_plugins()
}

/// Whether going from `old`, the table in use, to `plugins` reading `config` changes what the
/// window shows: UI plugins came or went, or one of their settings changed. UI plugins read only
/// their own settings, so a config saved for anything else keeps the table and what was learned.
fn changes_layout(
    old: Option<&Table>,
    live: bool,
    plugins: &[crate::plugins::UiPlugin],
    config: &phencord_common::PhencordConfig,
) -> bool {
    match old {
        None => live,
        Some(old) => {
            !live
                || !old.same_plugins(plugins)
                || old.config.debug_ui_ids != config.debug_ui_ids
                || plugins.iter().any(|p| {
                    old.config.plugin_settings.get(p.id) != config.plugin_settings.get(p.id)
                })
        }
    }
}

/// Runs on Discord's UI thread for messages posted by [`sync`] and [`request_refresh`].
#[cfg_attr(
    not(any(target_os = "macos", target_os = "windows", target_os = "linux")),
    allow(dead_code)
)]
pub fn on_ui_thread() {
    if SYNC_DEFERRED.swap(false, Ordering::AcqRel) {
        apply_wanted();
    }
    refresh::on_ui_thread();
}

/// Runs on Discord's UI thread when the re-layout for learned containers is due.
#[cfg_attr(
    not(any(target_os = "macos", target_os = "windows", target_os = "linux")),
    allow(dead_code)
)]
pub fn on_trailing() {
    refresh::on_trailing(std::time::Instant::now());
}

/// The UI thread's messages now go to another window, those posted to the previous one never
/// come: posts the waiting work again.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn host_window_changed() {
    if SYNC_DEFERRED.load(Ordering::Acquire) {
        let _ = refresh::post();
    }
    refresh::host_window_changed();
}

#[cfg(test)]
mod tests;
