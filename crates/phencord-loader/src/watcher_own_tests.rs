//! Deterministic virtual-clock tests for content-hash own-write suppression, Windows `.bak`
//! save sequences, rapid post-save external edits, and path-less rescan events (Bug B).

use std::rc::Rc;
use std::time::Duration;

use notify::event::{CreateKind, Flag, ModifyKind, RemoveKind, RenameMode};
use notify::{Event, EventKind};
use phencord_common::PhencordConfig;

use crate::watcher::{
    run_watcher_loop_with_stream, OwnWriteTracker, DEBOUNCE_MAX_DELAY, DEBOUNCE_QUIET,
};
use crate::watcher_tests::{cfg_with_plugin, path_event, FakeEventStream, TempPaths};

#[test]
fn own_write_windows_bak_sequence_and_mid_swap_never_reload() {
    let tmp = TempPaths::new("winbak");
    let own = Rc::new(OwnWriteTracker::new());
    let own_cfg = cfg_with_plugin("clearURLs", true);
    let tmp_file = tmp.paths.root.join("config.32.7.tmp");
    let bak_file = tmp.paths.root.join("config.32.7.bak");
    let cfg_file = tmp.paths.config_file.clone();

    let mut stream = FakeEventStream::new(1500);
    // Exact Windows RDCW save sequence including the window where `config.json` was renamed to
    // `.bak` and momentarily absent on disk before `tmp -> config.json` completes.
    let own1 = Rc::clone(&own);
    let c1 = own_cfg.clone();
    stream.push_with(10, path_event(EventKind::Create(CreateKind::Any), tmp_file.clone()), move || {
        own1.record_config(&c1);
    });
    stream.push(
        11,
        path_event(EventKind::Modify(ModifyKind::Name(RenameMode::From)), cfg_file.clone()),
    );
    stream.push(
        12,
        path_event(EventKind::Modify(ModifyKind::Name(RenameMode::To)), bak_file.clone()),
    );
    stream.push(
        13,
        path_event(EventKind::Modify(ModifyKind::Name(RenameMode::From)), tmp_file),
    );
    let c2 = own_cfg.clone();
    let p2 = cfg_file.clone();
    stream.push_with(
        14,
        path_event(EventKind::Modify(ModifyKind::Name(RenameMode::To)), cfg_file),
        move || c2.save(&p2).unwrap(),
    );
    stream.push(15, path_event(EventKind::Remove(RemoveKind::Any), bak_file));

    let mut reloads = 0usize;
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        DEBOUNCE_QUIET,
        DEBOUNCE_MAX_DELAY,
        || reloads += 1,
    );

    assert_eq!(reloads, 0, "own Windows .bak save sequence must never trigger a reload");
}

#[test]
fn own_writes_do_not_extend_pending_theme_reload() {
    let tmp = TempPaths::new("ownext");
    let own = OwnWriteTracker::new();
    let own_cfg = cfg_with_plugin("silentTyping", true);
    own.record_config(&own_cfg);
    own_cfg.save(&tmp.paths.config_file).unwrap();

    let mut stream = FakeEventStream::new(2500);
    let clock = stream.clock();
    stream.push(
        0,
        path_event(EventKind::Modify(ModifyKind::Any), tmp.paths.themes_dir.join("x.theme.css")),
    );
    for step in 1..=30u64 {
        stream.push(
            step * 15,
            path_event(EventKind::Modify(ModifyKind::Any), tmp.paths.config_file.clone()),
        );
    }

    let mut reload_times = Vec::new();
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        Duration::from_millis(100),
        Duration::from_millis(1500),
        || reload_times.push(clock.get()),
    );

    assert_eq!(
        reload_times,
        vec![100],
        "own config writes must not extend a pending theme reload"
    );
}

#[test]
fn external_edit_10ms_and_1300ms_after_own_write_and_revert_all_load() {
    let tmp = TempPaths::new("ext_after_own");
    let own = Rc::new(OwnWriteTracker::new());
    let cfg_file = tmp.paths.config_file.clone();

    let own_b = cfg_with_plugin("silentTyping", true);
    let ext_c = cfg_with_plugin("clearURLs", true);
    let own_d = cfg_with_plugin("experiments", true);
    let ext_e = cfg_with_plugin("textReplace", true);

    let mut stream = FakeEventStream::new(4000);
    // t = 0: own save B (must not reload).
    let (o1, p1, b1) = (Rc::clone(&own), cfg_file.clone(), own_b.clone());
    stream.push_with(0, path_event(EventKind::Modify(ModifyKind::Any), cfg_file.clone()), move || {
        o1.record_config(&b1);
        b1.save(&p1).unwrap();
    });
    // t = 10: external edit C just 10 ms later (must NOT be swallowed by a time window).
    let (p2, c2) = (cfg_file.clone(), ext_c.clone());
    stream.push_with(10, path_event(EventKind::Modify(ModifyKind::Any), cfg_file.clone()), move || {
        c2.save(&p2).unwrap();
    });
    // t = 1000: second own save D (must not reload).
    let (o3, p3, d3) = (Rc::clone(&own), cfg_file.clone(), own_d.clone());
    stream.push_with(1000, path_event(EventKind::Modify(ModifyKind::Any), cfg_file.clone()), move || {
        o3.record_config(&d3);
        d3.save(&p3).unwrap();
    });
    // t = 2300 (1.3 s later): external edit E (must NOT be swallowed by a stale generation).
    let (p4, e4) = (cfg_file.clone(), ext_e.clone());
    stream.push_with(2300, path_event(EventKind::Modify(ModifyKind::Any), cfg_file.clone()), move || {
        e4.save(&p4).unwrap();
    });
    // t = 3000: external revert back to D's exact bytes (must reload because E cleared D's hash).
    let (p5, d5) = (cfg_file.clone(), own_d.clone());
    stream.push_with(3000, path_event(EventKind::Modify(ModifyKind::Any), cfg_file.clone()), move || {
        d5.save(&p5).unwrap();
    });

    let mut loaded: Vec<Vec<String>> = Vec::new();
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        DEBOUNCE_QUIET,
        DEBOUNCE_MAX_DELAY,
        || {
            let cfg = PhencordConfig::load_or_default(&cfg_file).unwrap();
            let mut active: Vec<String> = cfg
                .plugins
                .into_iter()
                .filter_map(|(k, v)| (v && k != "no-telemetry").then_some(k))
                .collect();
            active.sort();
            loaded.push(active);
        },
    );

    assert_eq!(
        loaded,
        vec![
            vec!["clearURLs".to_owned()],
            vec!["textReplace".to_owned()],
            vec!["experiments".to_owned()],
        ]
    );
}

#[test]
fn failed_save_restore_does_not_suppress_subsequent_external_edit() {
    let tmp = TempPaths::new("restore");
    let own = OwnWriteTracker::new();
    let target = cfg_with_plugin("clearURLs", true);

    // Simulate a failed save that recorded `target` and restored `None`, followed by an external
    // write of `target`: it must reload instead of being suppressed.
    let prev = own.record_config(&target);
    own.restore(prev);
    target.save(&tmp.paths.config_file).unwrap();

    let mut stream = FakeEventStream::new(1000);
    stream.push(
        50,
        path_event(EventKind::Modify(ModifyKind::Any), tmp.paths.config_file.clone()),
    );

    let mut reloads = 0usize;
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        DEBOUNCE_QUIET,
        DEBOUNCE_MAX_DELAY,
        || reloads += 1,
    );

    assert_eq!(reloads, 1);
}

#[test]
fn rescan_event_without_paths_triggers_reload_even_after_own_write() {
    let tmp = TempPaths::new("rescan");
    let own = OwnWriteTracker::new();
    let cfg = cfg_with_plugin("clearURLs", true);
    own.record_config(&cfg);
    cfg.save(&tmp.paths.config_file).unwrap();

    let mut stream = FakeEventStream::new(1000);
    stream.push(100, Event::new(EventKind::Other).set_flag(Flag::Rescan));

    let mut reloads = 0usize;
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        DEBOUNCE_QUIET,
        DEBOUNCE_MAX_DELAY,
        || reloads += 1,
    );

    assert_eq!(reloads, 1, "path-less Flag::Rescan (inotify overflow) must trigger a reload");
}

#[test]
fn deleted_config_then_restored_same_bytes_reloads() {
    let tmp = TempPaths::new("del_restore");
    let own = Rc::new(OwnWriteTracker::new());
    let cfg_file = tmp.paths.config_file.clone();
    let own_cfg = cfg_with_plugin("clearURLs", true);

    own.record_config(&own_cfg);
    own_cfg.save(&cfg_file).unwrap();
    let saved_bytes = std::fs::read(&cfg_file).unwrap();

    let mut stream = FakeEventStream::new(2500);
    // t = 50: own-save event (must be suppressed).
    stream.push(50, path_event(EventKind::Modify(ModifyKind::Any), cfg_file.clone()));
    // t = 500: config.json is deleted externally -> reload applies PhencordConfig::default().
    let p_del = cfg_file.clone();
    stream.push_with(500, path_event(EventKind::Remove(RemoveKind::Any), cfg_file.clone()), move || {
        std::fs::remove_file(&p_del).unwrap();
    });
    // t = 1200: user restores the exact same bytes -> must reload instead of being suppressed.
    let p_rest = cfg_file.clone();
    stream.push_with(
        1200,
        path_event(EventKind::Create(CreateKind::Any), cfg_file.clone()),
        move || std::fs::write(&p_rest, &saved_bytes).unwrap(),
    );

    let mut clear_urls_states = Vec::new();
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        DEBOUNCE_QUIET,
        DEBOUNCE_MAX_DELAY,
        || {
            let cfg = PhencordConfig::load_or_default(&cfg_file).unwrap();
            clear_urls_states.push(cfg.plugins.get("clearURLs").copied().unwrap_or(false));
        },
    );

    assert_eq!(
        clear_urls_states,
        vec![false, true],
        "deleting config.json must clear own-write suppression so restoring identical bytes reloads"
    );
}

#[test]
fn theme_coalesced_with_mid_swap_config_event_still_reloads() {
    let tmp = TempPaths::new("theme_midswap");
    let own = Rc::new(OwnWriteTracker::new());
    let own_cfg = cfg_with_plugin("clearURLs", true);
    let cfg_file = tmp.paths.config_file.clone();

    let mut stream = FakeEventStream::new(1500);
    // t = 0: theme file changes (NonConfig).
    stream.push(
        0,
        path_event(EventKind::Modify(ModifyKind::Any), tmp.paths.themes_dir.join("x.theme.css")),
    );
    // t = 10: Windows own-save RenameFrom while config.json is absent -> classifies as ConfigOnly.
    let own1 = Rc::clone(&own);
    let c1 = own_cfg.clone();
    stream.push_with(
        10,
        path_event(EventKind::Modify(ModifyKind::Name(RenameMode::From)), cfg_file.clone()),
        move || {
            own1.record_config(&c1);
        },
    );
    // t = 14: own-save completes, placing bytes matching `own` at config.json before flush.
    let c2 = own_cfg.clone();
    let p2 = cfg_file.clone();
    stream.push_with(
        14,
        path_event(EventKind::Modify(ModifyKind::Name(RenameMode::To)), cfg_file),
        move || c2.save(&p2).unwrap(),
    );

    let mut reloads = 0usize;
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        DEBOUNCE_QUIET,
        DEBOUNCE_MAX_DELAY,
        || reloads += 1,
    );

    assert_eq!(
        reloads, 1,
        "a ConfigOnly mid-swap event must not overwrite NonConfig on an already-pending theme reload"
    );
}

#[test]
fn root_directory_event_after_own_write_does_not_reload() {
    let tmp = TempPaths::new("root_own");
    let own = OwnWriteTracker::new();
    let own_cfg = cfg_with_plugin("clearURLs", true);
    own.record_config(&own_cfg);
    own_cfg.save(&tmp.paths.config_file).unwrap();

    let mut stream = FakeEventStream::new(1000);
    stream.push(50, path_event(EventKind::Modify(ModifyKind::Any), tmp.paths.root.clone()));

    let mut reloads = 0usize;
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        DEBOUNCE_QUIET,
        DEBOUNCE_MAX_DELAY,
        || reloads += 1,
    );

    assert_eq!(
        reloads, 0,
        "parent-directory event on paths.root after an own save must be treated as ConfigOnly"
    );
}

#[test]
fn clear_if_matches_does_not_clobber_newer_own_write() {
    let own = OwnWriteTracker::new();
    let cfg_a = cfg_with_plugin("clearURLs", true);
    let cfg_b = cfg_with_plugin("textReplace", true);

    own.record_config(&cfg_a);
    let hash_a = own.current().expect("recorded hash_a");
    own.record_config(&cfg_b);
    let hash_b = own.current().expect("recorded hash_b");
    assert_ne!(hash_a, hash_b);

    // Clearing the stale snapshot must preserve the newer recorded write.
    own.clear_if_matches(hash_a);
    assert_eq!(own.current(), Some(hash_b));

    // Clearing the current snapshot resets the tracker.
    own.clear_if_matches(hash_b);
    assert_eq!(own.current(), None);
}
