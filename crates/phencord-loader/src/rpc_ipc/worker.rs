//! Local RPC IPC worker lifecycle, exponential reconnect backoff, and clean shutdown.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

#[cfg(not(test))]
use super::music::poll_music_now_playing;
use super::protocol::{send_set_activity, to_ipc_activity_payload, IpcConn};
use super::transport::{CancelSignal, ConnectError, RpcEndpoint, RpcTimeouts};
use super::{CustomRpcSnapshot, MusicRpcSnapshot};

/// Backoff and polling intervals for the RPC IPC worker.
#[derive(Clone, Copy, Debug)]
pub(super) struct BackoffConfig {
    /// Delay after the first transport failure or timeout (doubles each failure up to `max`).
    pub initial: Duration,
    /// Steady-state cap between reconnects (> Discord's 30 s per-app throttle refill).
    pub max: Duration,
    /// Minimum delay before retrying an application ID Discord explicitly refused (`CLOSE`).
    pub refused_retry: Duration,
    /// Keepalive ping / loop interval while connected.
    pub poll_interval: Duration,
    /// External API polling interval for `MusicRichPresence`.
    pub music_poll_interval: Duration,
}

impl BackoffConfig {
    pub(super) const PRODUCTION: Self = Self {
        initial: Duration::from_secs(5),
        max: Duration::from_secs(60),
        refused_retry: Duration::from_secs(30),
        poll_interval: Duration::from_secs(5),
        music_poll_interval: Duration::from_secs(15),
    };
}

/// Combined transport deadlines and reconnect backoff settings.
#[derive(Clone, Copy, Debug)]
pub(super) struct RpcTiming {
    pub timeouts: RpcTimeouts,
    pub backoff: BackoffConfig,
}

impl RpcTiming {
    pub(super) const PRODUCTION: Self = Self {
        timeouts: RpcTimeouts::PRODUCTION,
        backoff: BackoffConfig::PRODUCTION,
    };
}

/// Exponential reconnect backoff that avoids hammering Discord's per-app throttle (burst 2, 1/30 s).
#[derive(Debug, Default)]
pub(super) struct ReconnectBackoff {
    failures: u32,
    next_attempt_at: Option<Instant>,
}

impl ReconnectBackoff {
    pub(super) fn reset(&mut self) {
        self.failures = 0;
        self.next_attempt_at = None;
    }

    pub(super) fn record_transport_failure(
        &mut self,
        now: Instant,
        cfg: &BackoffConfig,
    ) -> Duration {
        let delay = self.delay_for_failure(self.failures, cfg);
        self.failures = self.failures.saturating_add(1);
        self.next_attempt_at = Some(now + delay);
        delay
    }

    pub(super) fn record_refused(&mut self, now: Instant, cfg: &BackoffConfig) -> Duration {
        let exp = self.delay_for_failure(self.failures, cfg);
        let delay = exp.max(cfg.refused_retry);
        self.failures = self.failures.saturating_add(1);
        self.next_attempt_at = Some(now + delay);
        delay
    }

    pub(super) fn remaining(&self, now: Instant) -> Option<Duration> {
        self.next_attempt_at
            .and_then(|at| at.checked_duration_since(now))
            .filter(|d| !d.is_zero())
    }

    fn delay_for_failure(&self, failures: u32, cfg: &BackoffConfig) -> Duration {
        let mult = 1u32 << failures.min(16);
        cfg.initial.saturating_mul(mult).min(cfg.max)
    }
}

struct RpcState {
    custom_rpc: CustomRpcSnapshot,
    music_rpc: MusicRpcSnapshot,
    generation: u64,
    worker_running: bool,
    spawning: bool,
    cancel: Arc<CancelSignal>,
    #[cfg(test)]
    worker_handle: Option<std::thread::JoinHandle<()>>,
}

impl RpcState {
    fn new() -> Self {
        Self {
            custom_rpc: CustomRpcSnapshot::default(),
            music_rpc: MusicRpcSnapshot::default(),
            generation: 0,
            worker_running: false,
            spawning: false,
            cancel: Arc::new(CancelSignal::new()),
            #[cfg(test)]
            worker_handle: None,
        }
    }

    fn active_app_id(&self) -> Option<&str> {
        if self.custom_rpc.active && !self.custom_rpc.app_id.is_empty() {
            Some(self.custom_rpc.app_id.as_str())
        } else if self.music_rpc.active && !self.music_rpc.username.is_empty() {
            Some(self.music_rpc.app_id.as_str())
        } else {
            None
        }
    }
}

/// Manages the lazy RPC IPC worker thread and its shared desired presence state.
pub(super) struct RpcController {
    state: Mutex<RpcState>,
    cv: Condvar,
    endpoint: RpcEndpoint,
    timing: RpcTiming,
    allow_spawn: bool,
    notify_toasts: bool,
}

impl RpcController {
    pub(super) fn new_production() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(RpcState::new()),
            cv: Condvar::new(),
            endpoint: RpcEndpoint::DefaultSlots,
            timing: RpcTiming::PRODUCTION,
            allow_spawn: !cfg!(test),
            notify_toasts: !cfg!(test),
        })
    }

    #[cfg(test)]
    pub(super) fn new_for_test(endpoint: RpcEndpoint, timing: RpcTiming) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(RpcState::new()),
            cv: Condvar::new(),
            endpoint,
            timing,
            allow_spawn: true,
            notify_toasts: false,
        })
    }

    pub(super) fn update_custom_rpc(self: &Arc<Self>, snapshot: CustomRpcSnapshot) {
        self.apply_update(|st| st.custom_rpc = snapshot);
    }

    pub(super) fn update_music_rpc(self: &Arc<Self>, snapshot: MusicRpcSnapshot) {
        self.apply_update(|st| st.music_rpc = snapshot);
    }

    pub(super) fn own_rpc_app_ids(&self) -> (Option<u64>, Option<u64>) {
        let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let id = |active: bool, app_id: &str| active.then(|| app_id.parse::<u64>().ok()).flatten();
        (
            id(st.custom_rpc.active, &st.custom_rpc.app_id),
            id(st.music_rpc.active, &st.music_rpc.app_id),
        )
    }

    #[cfg(test)]
    pub(super) fn wait_worker_stopped(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let handle = {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            while st.worker_running || st.spawning {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                if rem.is_zero() {
                    return false;
                }
                let (guard, _) = self
                    .cv
                    .wait_timeout(st, rem)
                    .unwrap_or_else(PoisonError::into_inner);
                st = guard;
            }
            st.worker_handle.take()
        };
        if let Some(h) = handle {
            let _ = h.join();
        }
        true
    }

    fn apply_update(self: &Arc<Self>, mutate: impl FnOnce(&mut RpcState)) {
        let spawn_now = {
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let prev_app = st.active_app_id().map(str::to_owned);
            mutate(&mut st);
            let next_app = st.active_app_id().map(str::to_owned);
            st.generation = st.generation.wrapping_add(1);

            match (&prev_app, &next_app) {
                (_, None) => st.cancel.cancel(),
                (Some(old), Some(new)) if old != new => {
                    st.cancel.cancel();
                    st.cancel = Arc::new(CancelSignal::new());
                }
                (_, Some(_)) if st.cancel.is_cancelled() => {
                    st.cancel = Arc::new(CancelSignal::new());
                }
                _ => {}
            }

            let need_spawn = self.allow_spawn && next_app.is_some() && !st.worker_running;
            if need_spawn {
                st.worker_running = true;
                st.spawning = true;
            }
            need_spawn
        };
        self.cv.notify_all();

        if spawn_now {
            let ctrl = Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name("phencord-rpc-ipc".to_owned())
                .spawn(move || ctrl.worker_loop());
            let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            st.spawning = false;
            match spawned {
                Ok(_handle) => {
                    #[cfg(test)]
                    {
                        st.worker_handle = Some(_handle);
                    }
                }
                Err(err) => {
                    log::warn!("rpc_ipc: failed to spawn worker thread: {err}");
                    st.worker_running = false;
                }
            }
            self.cv.notify_all();
        }
    }

    fn notice(&self, last: &mut String, text: String) {
        if *last != text {
            log::warn!("rpc_ipc: {text}");
            if self.notify_toasts {
                phencord_backdrop::toast::show_update_toast("Rich Presence", &text);
            }
            *last = text;
        }
    }

    fn worker_loop(&self) {
        let mut conn: Option<IpcConn> = None;
        let mut connected_app_id = String::new();
        let mut last_attempted_app_id = String::new();
        let mut backoff = ReconnectBackoff::default();
        let mut last_notice = String::new();
        let mut last_gen = u64::MAX;
        let mut last_sent_json = String::new();
        let mut nonce_counter = 1u64;
        let mut last_music_poll = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .unwrap_or_else(Instant::now);
        let mut cached_music_activity: Option<Value> = None;

        loop {
            let (cur_gen, custom, music, op_cancel) = {
                let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                (
                    st.generation,
                    st.custom_rpc.clone(),
                    st.music_rpc.clone(),
                    Arc::clone(&st.cancel),
                )
            };

            let gen_changed = cur_gen != last_gen;
            if gen_changed {
                last_gen = cur_gen;
                cached_music_activity = None;
            }

            // Priority: CustomRPC (if active with valid app_id), else MusicRichPresence.
            let desired_target: Option<(String, Option<Value>)> =
                if custom.active && !custom.app_id.is_empty() {
                    let act = custom.activity.as_ref().map(to_ipc_activity_payload);
                    Some((custom.app_id.clone(), act))
                } else if music.active && !music.username.is_empty() {
                    if gen_changed
                        || last_music_poll.elapsed() >= self.timing.backoff.music_poll_interval
                    {
                        last_music_poll = Instant::now();
                        #[cfg(not(test))]
                        {
                            cached_music_activity = poll_music_now_playing(&music);
                        }
                        #[cfg(test)]
                        {
                            cached_music_activity = None;
                        }
                    }
                    Some((music.app_id.clone(), cached_music_activity.clone()))
                } else {
                    None
                };

            match desired_target {
                None => {
                    if let Some(c) = conn.take() {
                        c.close_gracefully(&mut nonce_counter, self.timing.timeouts.close);
                    }
                    connected_app_id.clear();
                    last_sent_json.clear();

                    // Re-check under the lock before exiting so a concurrent re-enable never misses a worker.
                    let mut st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    if st.active_app_id().is_none() {
                        st.worker_running = false;
                        self.cv.notify_all();
                        return;
                    }
                    continue;
                }
                Some((app_id, activity)) => {
                    if gen_changed || last_attempted_app_id != app_id {
                        backoff.reset();
                        last_attempted_app_id = app_id.clone();
                    }

                    if conn.is_none() || connected_app_id != app_id {
                        if let Some(old) = conn.take() {
                            old.close_gracefully(&mut nonce_counter, self.timing.timeouts.close);
                        }
                        connected_app_id.clear();
                        last_sent_json.clear();

                        if backoff.remaining(Instant::now()).is_none() {
                            match IpcConn::connect_and_handshake(
                                &self.endpoint,
                                &app_id,
                                &self.timing.timeouts,
                                &op_cancel,
                            ) {
                                Ok(new_conn) => {
                                    connected_app_id = app_id;
                                    conn = Some(new_conn);
                                }
                                Err(ConnectError::Refused(reason)) => {
                                    let delay = backoff
                                        .record_refused(Instant::now(), &self.timing.backoff);
                                    let text = format!(
                                        "Discord refused application ID {app_id}: {reason}"
                                    );
                                    self.notice(&mut last_notice, text);
                                    log::info!(
                                        "rpc_ipc: retrying refused app {app_id} in {:.1}s",
                                        delay.as_secs_f32()
                                    );
                                }
                                Err(ConnectError::Cancelled) => continue,
                                Err(ConnectError::Transport(err)) => {
                                    let delay = backoff.record_transport_failure(
                                        Instant::now(),
                                        &self.timing.backoff,
                                    );
                                    log::warn!(
                                        "rpc_ipc: IPC connect/handshake failed ({err}); retrying in {:.1}s",
                                        delay.as_secs_f32()
                                    );
                                }
                            }
                        }
                    }

                    if let Some(ref mut c) = conn {
                        let next_sig = serde_json::to_string(&activity).unwrap_or_default();
                        let alive = if next_sig != last_sent_json {
                            match send_set_activity(
                                c,
                                activity.as_ref(),
                                &mut nonce_counter,
                                &self.timing.timeouts,
                                &op_cancel,
                            ) {
                                Ok(None) => {
                                    last_sent_json = next_sig;
                                    last_notice.clear();
                                    backoff.reset();
                                    true
                                }
                                Ok(Some(reason)) => {
                                    last_sent_json = next_sig;
                                    let text =
                                        format!("Discord did not accept the activity: {reason}");
                                    self.notice(&mut last_notice, text);
                                    // Discord keeps the previous activity after a rejected one.
                                    let cleared = send_set_activity(
                                        c,
                                        None,
                                        &mut nonce_counter,
                                        &self.timing.timeouts,
                                        &op_cancel,
                                    )
                                    .is_ok();
                                    if cleared {
                                        backoff.reset();
                                    }
                                    cleared
                                }
                                Err(_) => false,
                            }
                        } else {
                            // Discord closes the connection on sign-out; reconnect and send again.
                            let ok = c.ping(&self.timing.timeouts, &op_cancel).is_ok();
                            if ok {
                                backoff.reset();
                            }
                            ok
                        };
                        if !alive {
                            if let Some(old) = conn.take() {
                                old.close();
                            }
                            connected_app_id.clear();
                            last_sent_json.clear();
                            if op_cancel.is_cancelled() {
                                continue;
                            }
                            let delay = backoff
                                .record_transport_failure(Instant::now(), &self.timing.backoff);
                            log::warn!(
                                "rpc_ipc: IPC connection lost or timed out; reconnecting in {:.1}s",
                                delay.as_secs_f32()
                            );
                        }
                    }
                }
            }

            let wait_for = if conn.is_some() {
                self.timing.backoff.poll_interval
            } else {
                backoff
                    .remaining(Instant::now())
                    .unwrap_or(self.timing.backoff.poll_interval)
            };

            let st = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if st.generation == last_gen {
                let _ = self
                    .cv
                    .wait_timeout(st, wait_for)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
    }
}
