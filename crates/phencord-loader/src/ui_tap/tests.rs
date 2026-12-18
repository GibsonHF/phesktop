//! `sync` with the hooks, the message and the window refresh faked.

use std::cell::{Cell, RefCell};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use phencord_common::PhencordConfig;

use super::refresh::{forget_window, saw_main_window};
use super::refresh::tests::{
    posts, set_alive, set_main_window, set_post, setup, take_relayouts, TapGuard,
};
use super::table::Table;
use super::{
    changes_layout, host_window_changed, on_ui_thread, sync, ACTIVE, GENERATION, SYNC_DEFERRED,
    TABLE,
};
use crate::plugins::api::PluginContext;
use crate::plugins::UiPlugin;

const WINDOW: usize = 0x1000;

thread_local! {
    /// `Some(attached)` replaces patching the hooks in.
    static ATTACH: Cell<Option<bool>> = const { Cell::new(None) };
    static ATTACHES: Cell<u32> = const { Cell::new(0) };
    /// `Some(waits)` replaces asking whether this is the UI thread.
    static WAITS: Cell<Option<bool>> = const { Cell::new(None) };
    /// Runs while the faked hooks are patched in.
    static WHILE_PATCHING: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    /// `Some(found)` replaces `plugins::ui_plugins`.
    static UI_PLUGINS: RefCell<Option<(Vec<UiPlugin>, Arc<PhencordConfig>)>> =
        const { RefCell::new(None) };
}

pub(super) fn fake_ui_plugins() -> Option<(Vec<UiPlugin>, Arc<PhencordConfig>)> {
    UI_PLUGINS.with_borrow(Clone::clone)
}

pub(super) fn fake_attach() -> Option<bool> {
    let attached = ATTACH.get()?;
    ATTACHES.set(ATTACHES.get() + 1);
    if let Some(meanwhile) = WHILE_PATCHING.take() {
        meanwhile();
    }
    Some(attached)
}

pub(super) fn fake_attach_waits() -> Option<bool> {
    WAITS.get()
}

/// A clean UI tap whose hooks attach, `off_ui_thread` telling whether this thread is another
/// one than the UI thread. Messages are posted and the window refresh succeeds.
fn setup_sync(off_ui_thread: bool) -> TapGuard {
    let guard = setup(Some(true), Some(true));
    ATTACH.set(Some(true));
    ATTACHES.set(0);
    WAITS.set(Some(off_ui_thread));
    UI_PLUGINS.set(Some((Vec::new(), Arc::default())));
    guard
}

fn attaches() -> u32 {
    ATTACHES.get()
}

fn live() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

#[test]
fn hooks_attach_right_away_on_the_ui_thread() {
    let _g = setup_sync(false);
    sync(true);
    assert_eq!(attaches(), 1);
    assert!(live());
    assert!(!SYNC_DEFERRED.load(Ordering::Acquire));
}

#[test]
fn hooks_wanted_off_the_ui_thread_attach_on_it() {
    let _g = setup_sync(true);
    sync(true);
    assert_eq!(attaches(), 0, "patched off the UI thread");
    assert!(!live());
    WAITS.set(Some(false));
    on_ui_thread();
    assert_eq!(attaches(), 1);
    assert!(live());
    saw_main_window(WINDOW);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn the_ui_thread_applies_the_latest_sync() {
    let _g = setup_sync(true);
    sync(true);
    sync(false);
    WAITS.set(Some(false));
    on_ui_thread();
    assert_eq!(attaches(), 0, "attached for a sync that was overtaken");
    assert!(!live());

    WAITS.set(Some(true));
    sync(true);
    sync(true);
    WAITS.set(Some(false));
    on_ui_thread();
    on_ui_thread();
    assert_eq!(attaches(), 1);
    assert!(live());
}

#[test]
fn an_attach_without_a_window_to_post_to_waits_for_one() {
    let _g = setup_sync(true);
    set_post(Some(false));
    sync(true);
    set_post(Some(true));
    let posted = posts();
    host_window_changed();
    assert_eq!(posts(), posted + 1, "nothing posted to the new window");
    WAITS.set(Some(false));
    on_ui_thread();
    assert_eq!(attaches(), 1);
    assert!(live());
}

#[test]
fn a_live_div_hook_follows_the_plugins_while_patching_waits() {
    let _g = setup_sync(true);
    // Only the text hook is left to patch in.
    super::hook::ORIG_DIV_LAYOUT.store(1, Ordering::Release);
    sync(true);
    let live_off_ui_thread = live();
    sync(false);
    let off_after = !live();
    super::hook::ORIG_DIV_LAYOUT.store(0, Ordering::Release);
    assert!(live_off_ui_thread && off_after);
    assert_eq!(attaches(), 0);
}

#[test]
fn a_sync_that_starts_meanwhile_applies_after_it() {
    let _g = setup_sync(false);
    let later: Arc<std::sync::Mutex<Option<JoinHandle<()>>>> = Arc::default();
    let handle = Arc::clone(&later);
    WHILE_PATCHING.set(Some(Box::new(move || {
        let (done, finished) = mpsc::channel();
        let other = thread::spawn(move || {
            sync(false);
            let _ = done.send(());
        });
        // It cannot finish before this sync has.
        let _ = finished.recv_timeout(Duration::from_millis(200));
        *handle.lock().unwrap() = Some(other);
    })));
    sync(true);
    let other = later.lock().unwrap().take().unwrap();
    other.join().unwrap();
    assert!(!live(), "the earlier sync won");
}

#[test]
fn switching_off_and_on_again_lays_the_window_out_at_once() {
    let _g = setup_sync(false);
    let plugin = UiPlugin {
        index: 1,
        id: "ui",
        targets: &[],
        text_scopes: &[],
    };
    UI_PLUGINS.set(Some((vec![plugin], Arc::default())));
    sync(true);
    saw_main_window(WINDOW);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW], "on");
    sync(false);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW], "off");
    // Config-watcher switch back on outside Settings: must relayout at once without `workspace`.
    sync(true);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW], "on again at once");
    sync(false);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW], "off again at once");
    sync(true);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW], "on third time at once");
}

#[test]
fn switching_back_on_after_window_drop_waits_for_next_sighting() {
    let _g = setup_sync(false);
    let plugin = UiPlugin {
        index: 1,
        id: "ui",
        targets: &[],
        text_scopes: &[],
    };
    UI_PLUGINS.set(Some((vec![plugin], Arc::default())));
    sync(true);
    saw_main_window(WINDOW);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW]);

    sync(false);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW]);

    // macOS window closed while tap was off: alive() stops relayout on switch-on.
    set_alive(Some(false));
    sync(true);
    on_ui_thread();
    assert!(take_relayouts().is_empty());
    assert_eq!(super::refresh::MAIN_WINDOW.load(Ordering::Acquire), 0);
    set_alive(Some(true));
    saw_main_window(WINDOW + 1);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW + 1]);

    // Windows WM_NCDESTROY while tap was off: forget_window() clears MAIN_WINDOW.
    sync(false);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW + 1]);
    forget_window();
    sync(true);
    on_ui_thread();
    assert!(take_relayouts().is_empty());
    saw_main_window(WINDOW + 2);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW + 2]);
}

/// `config` with `key` of plugin `id` set to `value`.
fn with_setting(config: &PhencordConfig, id: &str, key: &str, value: bool) -> PhencordConfig {
    let mut config = config.clone();
    config
        .plugin_settings
        .entry(id.to_owned())
        .or_default()
        .insert(key.to_owned(), serde_json::Value::Bool(value));
    config
}

#[test]
fn a_config_saved_for_other_settings_keeps_the_table() {
    let _g = setup_sync(false);
    set_main_window(WINDOW);
    let plugin = UiPlugin {
        index: 1,
        id: "ui",
        targets: &[],
        text_scopes: &[],
    };
    let config = PhencordConfig::default();
    UI_PLUGINS.set(Some((vec![plugin], Arc::new(config.clone()))));
    sync(true);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW]);
    let generation = GENERATION.load(Ordering::Acquire);

    let config = with_setting(&config, "other", "on", true);
    UI_PLUGINS.set(Some((vec![plugin], Arc::new(config.clone()))));
    sync(true);
    on_ui_thread();
    assert_eq!(
        GENERATION.load(Ordering::Acquire),
        generation,
        "table replaced"
    );
    assert!(take_relayouts().is_empty());

    UI_PLUGINS.set(Some((
        vec![plugin],
        Arc::new(with_setting(&config, "ui", "on", true)),
    )));
    sync(true);
    on_ui_thread();
    assert_ne!(GENERATION.load(Ordering::Acquire), generation);
    assert_eq!(take_relayouts(), [WINDOW], "a setting of the UI plugin");
}

/// Whether IrcColors colours a name in the member list with the config the tap hands it.
fn colours_member_list() -> bool {
    let table = TABLE.read().unwrap().clone().expect("the tap is on");
    let spec = crate::plugins::find_spec("ircColors").expect("IrcColors is registered");
    let ctx = PluginContext::new(spec, &table.config);
    crate::plugins::css_theming::should_apply_irc_color(false, false, true, &ctx)
}

#[test]
fn member_list_colors_apply_without_a_restart() {
    let _g = setup_sync(false);
    set_main_window(WINDOW);
    let irc = UiPlugin {
        index: 1,
        id: "ircColors",
        targets: &[],
        text_scopes: &[],
    };
    let config = PhencordConfig::default();
    UI_PLUGINS.set(Some((vec![irc], Arc::new(config.clone()))));
    sync(true);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW]);
    assert!(colours_member_list());

    let off = with_setting(&config, "ircColors", "memberListColors", false);
    UI_PLUGINS.set(Some((vec![irc], Arc::new(off))));
    sync(true);
    on_ui_thread();
    assert_eq!(take_relayouts(), [WINDOW], "the window is laid out again");
    assert!(!colours_member_list(), "the names keep their role colours");
}

#[test]
fn layout_follows_the_plugins_and_their_settings() {
    let config: Arc<PhencordConfig> = Arc::default();
    let a = UiPlugin {
        index: 1,
        id: "a",
        targets: &[],
        text_scopes: &[],
    };
    let b = UiPlugin {
        index: 2,
        id: "b",
        ..a
    };
    let old = Table::new(vec![a], Arc::clone(&config));
    assert!(!changes_layout(Some(&old), true, &[a], &config));
    assert!(
        !changes_layout(Some(&old), true, &[a], &PhencordConfig::default()),
        "same settings in another config"
    );
    assert!(
        !changes_layout(
            Some(&old),
            true,
            &[a],
            &with_setting(&config, "b", "on", true)
        ),
        "setting of another plugin"
    );
    assert!(
        changes_layout(
            Some(&old),
            true,
            &[a],
            &with_setting(&config, "a", "on", true)
        ),
        "setting of the plugin"
    );
    assert!(
        changes_layout(Some(&old), true, &[a, b], &config),
        "plugin enabled"
    );
    assert!(changes_layout(Some(&old), false, &[], &config), "tap off");
    assert!(
        changes_layout(Some(&old), false, &[a], &config),
        "tap off, same plugins"
    );
    assert!(changes_layout(None, true, &[a], &config), "tap on");
    assert!(!changes_layout(None, false, &[], &config));
}
