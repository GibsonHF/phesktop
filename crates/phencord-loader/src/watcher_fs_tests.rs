//! Real-filesystem integration tests for the hot-reload config watcher (Bug B).
//!
//! Each test owns its own temporary directory and [`OwnWriteTracker`], so tests never race with
//! `gpui::tests` or each other. On Unix the temp root is canonicalized so macOS FSEvents paths
//! (`/private/var/...`) match `PhencordPaths`. On Windows we use `PollWatcher` with content
//! hashing (`.with_compare_contents(true)`) because `notify 6.1.1`'s `PollWatcher` compares mtime
//! in whole seconds and `RecommendedWatcher` hits a known alignment UB under Wine debug builds.

use std::fs;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};
use phencord_common::{PhencordConfig, PhencordPaths};

use crate::watcher::{run_watcher_loop, OwnWriteTracker, DEBOUNCE_MAX_DELAY, DEBOUNCE_QUIET};

static FS_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempFsPaths {
    paths: PhencordPaths,
}

impl TempFsPaths {
    fn new(label: &str) -> Self {
        let seq = FS_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let raw = std::env::temp_dir().join(format!(
            "phencord-watcher-fs-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).expect("create temp root");
        #[cfg(unix)]
        let root = fs::canonicalize(&raw).unwrap_or(raw);
        #[cfg(not(unix))]
        let root = raw;
        let paths = PhencordPaths::from_root(root);
        paths.ensure_dirs().expect("create phencord dirs");
        fs::create_dir_all(paths.root.join("plugin-data")).expect("create plugin-data dir");
        Self { paths }
    }
}

impl Drop for TempFsPaths {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.paths.root);
    }
}

fn wait_for<F: Fn() -> bool>(timeout: Duration, pred: F) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    pred()
}

fn start_fs_watcher(
    root: &std::path::Path,
) -> (
    Box<dyn Watcher>,
    std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
) {
    let (tx, rx) = std::sync::mpsc::channel();
    #[cfg(not(target_os = "windows"))]
    let mut watcher: Box<dyn Watcher> = Box::new(
        notify::RecommendedWatcher::new(
            move |res| {
                let _ = tx.send(res);
            },
            notify::Config::default(),
        )
        .expect("create RecommendedWatcher"),
    );
    #[cfg(target_os = "windows")]
    let mut watcher: Box<dyn Watcher> = Box::new(
        notify::PollWatcher::new(
            move |res| {
                let _ = tx.send(res);
            },
            notify::Config::default()
                .with_poll_interval(Duration::from_millis(25))
                .with_compare_contents(true),
        )
        .expect("create PollWatcher"),
    );
    watcher
        .watch(root, RecursiveMode::Recursive)
        .expect("watch temp phencord root");
    (watcher, rx)
}

#[test]
fn real_filesystem_watcher_loads_rapid_edits_and_temp_rename() {
    let tmp = TempFsPaths::new("realfs");
    let initial = PhencordConfig::default();
    initial.save(&tmp.paths.config_file).expect("write initial config");

    let (watcher, rx) = start_fs_watcher(&tmp.paths.root);
    // Let macOS FSEvents flush historical events from creating the temp directory.
    std::thread::sleep(Duration::from_millis(400));

    let own = Arc::new(OwnWriteTracker::new());
    let reload_count = Arc::new(AtomicUsize::new(0));
    let last_loaded = Arc::new(Mutex::new(None::<PhencordConfig>));
    let count_bg = Arc::clone(&reload_count);
    let last_bg = Arc::clone(&last_loaded);
    let own_bg = Arc::clone(&own);
    let paths_bg = tmp.paths.clone();
    let handle = std::thread::spawn(move || {
        let cfg_file = paths_bg.config_file.clone();
        run_watcher_loop(&rx, &paths_bg, &own_bg, DEBOUNCE_QUIET, DEBOUNCE_MAX_DELAY, move || {
            count_bg.fetch_add(1, Ordering::AcqRel);
            if let Ok(cfg) = PhencordConfig::load_or_default(&cfg_file) {
                *last_bg.lock().unwrap() = Some(cfg);
            }
        });
    });

    std::thread::sleep(Duration::from_millis(250));
    let base = reload_count.load(Ordering::Acquire);

    // 1. `plugin-data/` writes must never trigger a hot-reload.
    let plugin_data = tmp.paths.root.join("plugin-data");
    fs::write(plugin_data.join("state.json"), r#"{"ok":true}"#).unwrap();
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(
        reload_count.load(Ordering::Acquire),
        base,
        "plugin-data/ write triggered a hot-reload"
    );

    // 2. Two rapid edits within 300 ms: the second edit must always be loaded.
    let mut cfg1 = initial.clone();
    cfg1.plugins.insert("silentTyping".to_owned(), true);
    fs::write(&tmp.paths.config_file, serde_json::to_string_pretty(&cfg1).unwrap()).unwrap();
    std::thread::sleep(Duration::from_millis(40));
    let mut cfg2 = initial.clone();
    cfg2.plugins.insert("silentTyping".to_owned(), false);
    cfg2.plugins.insert("clearURLs".to_owned(), true);
    fs::write(&tmp.paths.config_file, serde_json::to_string_pretty(&cfg2).unwrap()).unwrap();

    assert!(
        wait_for(Duration::from_secs(3), || {
            last_loaded.lock().unwrap().as_ref().is_some_and(|c| {
                c.plugins.get("clearURLs") == Some(&true)
                    && c.plugins.get("silentTyping") == Some(&false)
            })
        }),
        "second rapid config edit was never loaded (last={:?})",
        *last_loaded.lock().unwrap()
    );

    // 3. Temp-file write + rename (`config.json.new` -> `config.json`) must load the new config.
    let mut cfg3 = cfg2.clone();
    cfg3.plugins.insert("textReplace".to_owned(), true);
    let staging = tmp.paths.root.join("config.json.new");
    fs::write(&staging, serde_json::to_string_pretty(&cfg3).unwrap()).unwrap();
    std::thread::sleep(Duration::from_millis(25));
    fs::rename(&staging, &tmp.paths.config_file).unwrap();

    assert!(
        wait_for(Duration::from_secs(3), || {
            last_loaded
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|c| c.plugins.get("textReplace") == Some(&true))
        }),
        "temp-file renamed config was never loaded (last={:?})",
        *last_loaded.lock().unwrap()
    );

    drop(watcher);
    handle.join().expect("watcher thread exit");
}

#[test]
fn real_filesystem_own_save_suppressed_and_rapid_external_edit_loaded() {
    let tmp = TempFsPaths::new("ownsave");
    let initial = PhencordConfig::default();
    initial.save(&tmp.paths.config_file).expect("write initial config");

    let (watcher, rx) = start_fs_watcher(&tmp.paths.root);
    std::thread::sleep(Duration::from_millis(400));

    let own = Arc::new(OwnWriteTracker::new());
    let reload_count = Arc::new(AtomicUsize::new(0));
    let last_loaded = Arc::new(Mutex::new(None::<PhencordConfig>));
    let count_bg = Arc::clone(&reload_count);
    let last_bg = Arc::clone(&last_loaded);
    let own_bg = Arc::clone(&own);
    let paths_bg = tmp.paths.clone();
    let handle = std::thread::spawn(move || {
        let cfg_file = paths_bg.config_file.clone();
        run_watcher_loop(&rx, &paths_bg, &own_bg, DEBOUNCE_QUIET, DEBOUNCE_MAX_DELAY, move || {
            count_bg.fetch_add(1, Ordering::AcqRel);
            if let Ok(cfg) = PhencordConfig::load_or_default(&cfg_file) {
                *last_bg.lock().unwrap() = Some(cfg);
            }
        });
    });

    std::thread::sleep(Duration::from_millis(250));
    let base = reload_count.load(Ordering::Acquire);

    // 1. Phencord's own `PhencordConfig::save` must produce zero hot-reloads.
    let mut own_cfg = initial.clone();
    own_cfg.plugins.insert("clearURLs".to_owned(), true);
    own.record_config(&own_cfg);
    own_cfg.save(&tmp.paths.config_file).expect("own save");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        reload_count.load(Ordering::Acquire),
        base,
        "own PhencordConfig::save triggered a hot-reload"
    );

    // 2. An external edit 10 ms after an own save must still be loaded.
    let mut own_cfg2 = own_cfg.clone();
    own_cfg2.plugins.insert("silentTyping".to_owned(), true);
    own.record_config(&own_cfg2);
    own_cfg2.save(&tmp.paths.config_file).expect("second own save");
    std::thread::sleep(Duration::from_millis(10));

    let mut ext_cfg = own_cfg2.clone();
    ext_cfg.plugins.insert("textReplace".to_owned(), true);
    fs::write(&tmp.paths.config_file, serde_json::to_string_pretty(&ext_cfg).unwrap()).unwrap();

    assert!(
        wait_for(Duration::from_secs(3), || {
            last_loaded
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|c| c.plugins.get("textReplace") == Some(&true))
        }),
        "external edit 10 ms after own save was dropped (last={:?})",
        *last_loaded.lock().unwrap()
    );

    drop(watcher);
    handle.join().expect("watcher thread exit");
}

#[test]
fn real_filesystem_deleted_config_then_restored_same_bytes_reloads() {
    let tmp = TempFsPaths::new("del_restore");
    let initial = PhencordConfig::default();
    initial.save(&tmp.paths.config_file).expect("write initial config");

    let (watcher, rx) = start_fs_watcher(&tmp.paths.root);
    std::thread::sleep(Duration::from_millis(400));

    let own = Arc::new(OwnWriteTracker::new());
    let reload_count = Arc::new(AtomicUsize::new(0));
    let last_loaded = Arc::new(Mutex::new(None::<PhencordConfig>));
    let count_bg = Arc::clone(&reload_count);
    let last_bg = Arc::clone(&last_loaded);
    let own_bg = Arc::clone(&own);
    let paths_bg = tmp.paths.clone();
    let handle = std::thread::spawn(move || {
        let cfg_file = paths_bg.config_file.clone();
        run_watcher_loop(&rx, &paths_bg, &own_bg, DEBOUNCE_QUIET, DEBOUNCE_MAX_DELAY, move || {
            count_bg.fetch_add(1, Ordering::AcqRel);
            if let Ok(cfg) = PhencordConfig::load_or_default(&cfg_file) {
                *last_bg.lock().unwrap() = Some(cfg);
            }
        });
    });

    std::thread::sleep(Duration::from_millis(250));
    let base = reload_count.load(Ordering::Acquire);

    // 1. Own save is suppressed.
    let mut own_cfg = initial.clone();
    own_cfg.plugins.insert("clearURLs".to_owned(), true);
    own.record_config(&own_cfg);
    own_cfg.save(&tmp.paths.config_file).expect("own save");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(reload_count.load(Ordering::Acquire), base);

    // 2. Delete config.json -> watcher reloads default config (clearURLs absent/false).
    let saved_bytes = fs::read(&tmp.paths.config_file).expect("read own-saved bytes");
    fs::remove_file(&tmp.paths.config_file).expect("delete config.json");
    assert!(
        wait_for(Duration::from_secs(3), || {
            reload_count.load(Ordering::Acquire) > base
                && last_loaded
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|c| c.plugins.get("clearURLs") != Some(&true))
        }),
        "deleting config.json did not reload defaults"
    );
    let after_delete = reload_count.load(Ordering::Acquire);

    // 3. Restore exact same bytes -> watcher must reload them instead of suppressing forever.
    fs::write(&tmp.paths.config_file, &saved_bytes).expect("restore identical bytes");
    assert!(
        wait_for(Duration::from_secs(3), || {
            reload_count.load(Ordering::Acquire) > after_delete
                && last_loaded
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|c| c.plugins.get("clearURLs") == Some(&true))
        }),
        "restoring byte-identical config.json after delete was suppressed (last={:?})",
        *last_loaded.lock().unwrap()
    );

    drop(watcher);
    handle.join().expect("watcher thread exit");
}
