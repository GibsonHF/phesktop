//! Deterministic virtual-clock tests for watcher path filtering, trailing debounce, burst
//! bounding, ignored-path isolation, and idle blocking (Bug B).

use std::cell::Cell;
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use notify::event::{CreateKind, ModifyKind, RenameMode};
use notify::{Event, EventKind};
use phencord_common::{PhencordConfig, PhencordPaths};

use crate::watcher::{
    is_ignored_watcher_path, run_watcher_loop_with_stream, EventStream, OwnWriteTracker,
    DEBOUNCE_MAX_DELAY, DEBOUNCE_QUIET,
};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) struct TempPaths {
    pub(crate) paths: PhencordPaths,
}

impl TempPaths {
    pub(crate) fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "phencord-watcher-unit-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let paths = PhencordPaths::from_root(root);
        paths.ensure_dirs().expect("create temp phencord dirs");
        Self { paths }
    }
}

impl Drop for TempPaths {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.paths.root);
    }
}

type StepHook = Box<dyn FnOnce()>;

struct ScheduledEvent {
    at: Duration,
    hook: Option<StepHook>,
    item: notify::Result<Event>,
}

pub(crate) struct FakeEventStream {
    base: Instant,
    elapsed: Duration,
    end_at: Duration,
    clock_ms: Rc<Cell<u64>>,
    queue: VecDeque<ScheduledEvent>,
    pub(crate) recv_calls: usize,
    pub(crate) recv_timeout_calls: usize,
}

impl FakeEventStream {
    pub(crate) fn new(end_at_ms: u64) -> Self {
        Self {
            base: Instant::now(),
            elapsed: Duration::ZERO,
            end_at: Duration::from_millis(end_at_ms),
            clock_ms: Rc::new(Cell::new(0)),
            queue: VecDeque::new(),
            recv_calls: 0,
            recv_timeout_calls: 0,
        }
    }

    pub(crate) fn clock(&self) -> Rc<Cell<u64>> {
        Rc::clone(&self.clock_ms)
    }

    fn advance_to(&mut self, next: Duration) {
        if next > self.elapsed {
            self.elapsed = next;
            self.clock_ms.set(self.elapsed.as_millis() as u64);
        }
    }

    pub(crate) fn push(&mut self, at_ms: u64, event: Event) {
        self.queue.push_back(ScheduledEvent {
            at: Duration::from_millis(at_ms),
            hook: None,
            item: Ok(event),
        });
    }

    pub(crate) fn push_with<F: FnOnce() + 'static>(&mut self, at_ms: u64, event: Event, hook: F) {
        self.queue.push_back(ScheduledEvent {
            at: Duration::from_millis(at_ms),
            hook: Some(Box::new(hook)),
            item: Ok(event),
        });
    }
}

impl EventStream for FakeEventStream {
    fn now(&self) -> Instant {
        self.base + self.elapsed
    }

    fn recv(&mut self) -> Result<notify::Result<Event>, RecvTimeoutError> {
        self.recv_calls += 1;
        let Some(next) = self.queue.pop_front() else {
            self.advance_to(self.end_at);
            return Err(RecvTimeoutError::Disconnected);
        };
        self.advance_to(next.at);
        if let Some(hook) = next.hook {
            hook();
        }
        Ok(next.item)
    }

    fn recv_timeout(&mut self, timeout: Duration) -> Result<notify::Result<Event>, RecvTimeoutError> {
        self.recv_timeout_calls += 1;
        let limit = self.elapsed + timeout;
        if let Some(next) = self.queue.pop_front() {
            if next.at <= limit {
                self.advance_to(next.at);
                if let Some(hook) = next.hook {
                    hook();
                }
                return Ok(next.item);
            }
            self.queue.push_front(next);
        }
        if self.queue.is_empty() && limit > self.end_at {
            self.advance_to(self.end_at);
            return Err(RecvTimeoutError::Disconnected);
        }
        self.advance_to(limit);
        Err(RecvTimeoutError::Timeout)
    }
}

pub(crate) fn path_event(kind: EventKind, path: PathBuf) -> Event {
    Event {
        kind,
        paths: vec![path],
        attrs: Default::default(),
    }
}

pub(crate) fn cfg_with_plugin(id: &str, enabled: bool) -> PhencordConfig {
    let mut cfg = PhencordConfig::default();
    cfg.plugins.insert(id.to_owned(), enabled);
    cfg
}

#[test]
fn watcher_ignores_atomic_temps_backups_and_plugin_data() {
    let paths = PhencordPaths::from_root(PathBuf::from("/tmp/phencord-watcher-test"));
    let plugin_data = paths.root.join("plugin-data");
    let config_tmp = paths.config_file.with_extension("json.tmp");

    for ignored in [
        paths.root.join("config.12345.7.tmp"),
        paths.root.join("config.12345.7.bak"),
        config_tmp.clone(),
        plugin_data.join("messageLogger.json"),
        paths.logs_dir.join("phencord.log"),
        paths.cache_dir.join("sigscan.json"),
        paths.shadow_dir.join("copy.bin"),
    ] {
        assert!(
            is_ignored_watcher_path(&ignored, &paths, &plugin_data, &config_tmp),
            "expected {} to be ignored",
            ignored.display()
        );
    }

    for watched in [
        paths.config_file.clone(),
        paths.themes_dir.join("custom.theme.css"),
        paths.root.join("config.json.new"),
    ] {
        assert!(
            !is_ignored_watcher_path(&watched, &paths, &plugin_data, &config_tmp),
            "expected {} to be watched",
            watched.display()
        );
    }
}

#[test]
fn trailing_debounce_extends_deadline_and_loads_last_edit() {
    let tmp = TempPaths::new("trailing");
    let own = OwnWriteTracker::new();
    let mut stream = FakeEventStream::new(2000);
    let clock = stream.clock();
    let version = Rc::new(Cell::new(0usize));

    // Six edits spaced 40 ms apart with quiet = 100 ms: every event extends the deadline, so
    // zero reloads fire mid-burst and one reload fires at t = 200 + 100 = 300 ms with version 6.
    for i in 1..=6usize {
        let v = Rc::clone(&version);
        stream.push_with(
            ((i - 1) * 40) as u64,
            path_event(EventKind::Modify(ModifyKind::Any), tmp.paths.config_file.clone()),
            move || v.set(i),
        );
    }

    let mut reloads = Vec::new();
    let v_read = Rc::clone(&version);
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        Duration::from_millis(100),
        Duration::from_millis(2000),
        || reloads.push((clock.get(), v_read.get())),
    );

    assert_eq!(reloads, vec![(300, 6)], "burst must coalesce to one trailing reload at 300 ms");
}

#[test]
fn two_step_partial_write_and_temp_rename_load_final_valid_json() {
    let tmp = TempPaths::new("twostep");
    let own = OwnWriteTracker::new();
    let cfg_path = tmp.paths.config_file.clone();
    let new_path = tmp.paths.root.join("config.json.new");

    let mut stream = FakeEventStream::new(1000);
    let clock = stream.clock();

    let p1 = cfg_path.clone();
    stream.push_with(0, path_event(EventKind::Modify(ModifyKind::Any), cfg_path.clone()), move || {
        fs::write(&p1, "{\"plugins\":{").unwrap();
    });
    let np1 = new_path.clone();
    stream.push_with(60, path_event(EventKind::Create(CreateKind::Any), new_path.clone()), move || {
        let cfg = cfg_with_plugin("textReplace", true);
        fs::write(&np1, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();
    });
    let np2 = new_path.clone();
    let p2 = cfg_path.clone();
    stream.push_with(
        110,
        path_event(EventKind::Modify(ModifyKind::Name(RenameMode::Any)), cfg_path.clone()),
        move || fs::rename(&np2, &p2).unwrap(),
    );

    let mut reloads = Vec::new();
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        DEBOUNCE_QUIET,
        DEBOUNCE_MAX_DELAY,
        || {
            let raw = fs::read_to_string(&cfg_path).unwrap();
            let parsed: PhencordConfig = serde_json::from_str(&raw).expect("valid final JSON");
            reloads.push((clock.get(), parsed.plugins.get("textReplace").copied()));
        },
    );

    assert_eq!(reloads, vec![(260, Some(true))]);
}

#[test]
fn continuous_100_event_burst_flushes_at_max_delay_and_loads_final_state() {
    let tmp = TempPaths::new("burst100");
    let own = OwnWriteTracker::new();
    let mut stream = FakeEventStream::new(5000);
    let clock = stream.clock();
    let version = Rc::new(Cell::new(0usize));

    // 100 edits spaced 20 ms apart across 2 s (t = 0..1980 ms).
    for i in 1..=100usize {
        let v = Rc::clone(&version);
        stream.push_with(
            ((i - 1) * 20) as u64,
            path_event(EventKind::Modify(ModifyKind::Any), tmp.paths.config_file.clone()),
            move || v.set(i),
        );
    }

    let mut seen = Vec::new();
    let v_read = Rc::clone(&version);
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        DEBOUNCE_QUIET,
        DEBOUNCE_MAX_DELAY,
        || seen.push((clock.get(), v_read.get())),
    );

    assert_eq!(
        seen,
        vec![(600, 31), (1220, 62), (1840, 93), (2130, 100)],
        "burst must flush at 600 ms max_delay intervals and finish on edit 100"
    );
}

#[test]
fn plugin_data_and_ignored_paths_never_trigger_or_delay_reload() {
    let tmp = TempPaths::new("ignored");
    let own = OwnWriteTracker::new();
    let mut stream = FakeEventStream::new(3000);
    let clock = stream.clock();

    // Phase 1 (t = 0..200): ignored paths alone must produce 0 reloads.
    let ignored_paths = [
        tmp.paths.root.join("plugin-data").join("messageLogger.json"),
        tmp.paths.logs_dir.join("phencord.log"),
        tmp.paths.cache_dir.join("sigscan.json"),
        tmp.paths.shadow_dir.join("copy.bin"),
        tmp.paths.root.join("config.99.1.tmp"),
        tmp.paths.root.join("config.99.1.bak"),
    ];
    for (idx, p) in ignored_paths.into_iter().enumerate() {
        stream.push((idx as u64) * 30, path_event(EventKind::Modify(ModifyKind::Any), p));
    }

    // Phase 2 (t = 1000): one config edit followed by continuous plugin-data spam every 20 ms.
    // Reload must fire at t = 1150 ms (1000 + quiet), NOT be delayed by plugin-data events.
    stream.push(
        1000,
        path_event(EventKind::Modify(ModifyKind::Any), tmp.paths.config_file.clone()),
    );
    for step in 1..=30u64 {
        stream.push(
            1000 + step * 20,
            path_event(
                EventKind::Modify(ModifyKind::Any),
                tmp.paths.root.join("plugin-data").join("spam.json"),
            ),
        );
    }

    let mut reload_times = Vec::new();
    run_watcher_loop_with_stream(
        &mut stream,
        &tmp.paths,
        &own,
        DEBOUNCE_QUIET,
        DEBOUNCE_MAX_DELAY,
        || reload_times.push(clock.get()),
    );

    assert_eq!(
        reload_times,
        vec![1150],
        "ignored plugin-data events must not trigger or delay a pending reload"
    );
}

#[test]
fn idle_loop_blocks_instead_of_polling() {
    let tmp = TempPaths::new("idle");
    let own = OwnWriteTracker::new();
    let mut stream = FakeEventStream::new(3000);
    stream.push(
        0,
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
    assert_eq!(stream.recv_calls, 2, "idle loop must block on recv() (1 event + 1 EOF)");
    assert_eq!(
        stream.recv_timeout_calls, 1,
        "idle loop must never poll with recv_timeout when no reload is pending"
    );

    // Also verify on a real mpsc::Receiver idling with zero events for 120 ms.
    struct CountingChannel<'a> {
        rx: &'a Receiver<notify::Result<Event>>,
        recv_calls: usize,
        timeout_calls: usize,
    }
    impl EventStream for CountingChannel<'_> {
        fn now(&self) -> Instant {
            Instant::now()
        }
        fn recv(&mut self) -> Result<notify::Result<Event>, RecvTimeoutError> {
            self.recv_calls += 1;
            self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        }
        fn recv_timeout(
            &mut self,
            timeout: Duration,
        ) -> Result<notify::Result<Event>, RecvTimeoutError> {
            self.timeout_calls += 1;
            self.rx.recv_timeout(timeout)
        }
    }

    let (tx, rx) = std::sync::mpsc::channel();
    let dropper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        drop(tx);
    });
    let mut real = CountingChannel {
        rx: &rx,
        recv_calls: 0,
        timeout_calls: 0,
    };
    run_watcher_loop_with_stream(
        &mut real,
        &tmp.paths,
        &own,
        DEBOUNCE_QUIET,
        DEBOUNCE_MAX_DELAY,
        || {},
    );
    dropper.join().unwrap();
    assert_eq!(real.recv_calls, 1);
    assert_eq!(real.timeout_calls, 0);
}
