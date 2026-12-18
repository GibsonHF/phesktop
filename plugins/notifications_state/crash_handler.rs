//! CrashHandler plugin.

use std::cell::Cell;
#[cfg(not(test))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::plugins::api::{
    HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind,
};

use super::helpers::{MAX_CACHE_ENTRIES, MAX_CRASH_ERROR_CHARS};

// ---------------------------------------------------------------------------
// 3. CrashHandler
// ---------------------------------------------------------------------------

static CRASH_HANDLER_SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "attemptToPreventCrashes",
        label: "Attempt To Prevent Crashes",
        description: "Whether to attempt to prevent Discord crashes.",
        kind: SettingKind::Bool { default: true },
        requires_restart: false,
    },
    SettingDef {
        key: "attemptToNavigateToHome",
        label: "Attempt To Navigate To Home",
        description: "Whether to attempt to navigate to the home when preventing Discord crashes.",
        kind: SettingKind::Bool { default: false },
        requires_restart: false,
    },
];

pub static CRASH_HANDLER_SPEC: PluginSpec = PluginSpec {
    id: "crashHandler",
    name: "CrashHandler",
    description: "Utility plugin for handling and possibly recovering from crashes without a restart",
    authors: &["GibsonHF"],
    tags: &["Utility", "Developers"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(HookCaps::NOTIFICATIONS.0 | HookCaps::LOCAL_STORE.0),
    settings: CRASH_HANDLER_SETTINGS,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrashRecoveryAction {
    Disabled,
    Recover {
        clear_modals: bool,
        navigate_home: bool,
    },
    AbortCrashLoop {
        recent_crashes: usize,
    },
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CrashIncident {
    pub timestamp_ms: u64,
    pub error: String,
    pub recovered: bool,
    pub navigated_home: bool,
}

#[derive(Default)]
struct CrashHandlerState {
    active: bool,
    attempt_to_prevent_crashes: bool,
    recent_timestamps_ms: Vec<u64>,
    last_incident: Option<CrashIncident>,
    total_recovered: u64,
    crash_loop_notified: bool,
}

static CRASH_HANDLER_STATE: LazyLock<Mutex<CrashHandlerState>> =
    LazyLock::new(|| Mutex::new(CrashHandlerState::default()));

fn sanitize_crash_error(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_CRASH_ERROR_CHARS));
    for ch in raw.chars().take(MAX_CRASH_ERROR_CHARS) {
        if ch.is_control() {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

/// Handles an unexpected UI/runtime crash boundary event, enforcing crash-loop protection
/// (>= 3 crashes within 10s aborts recovery) and honoring both `CrashHandler` settings.
pub fn crash_handler_handle_crash(
    error_summary: &str,
    now_ms: u64,
    ctx: &PluginContext<'_>,
) -> CrashRecoveryAction {
    if !ctx.bool("attemptToPreventCrashes") {
        return CrashRecoveryAction::Disabled;
    }
    let navigate_home = ctx.bool("attemptToNavigateToHome");
    let capped_error = sanitize_crash_error(error_summary);

    let (action, incident, should_emit) = {
        let mut st = CRASH_HANDLER_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        st.recent_timestamps_ms
            .retain(|&ts| now_ms.saturating_sub(ts) <= 10_000);
        if st.recent_timestamps_ms.len() < 3 {
            st.crash_loop_notified = false;
        }
        if st.recent_timestamps_ms.len() >= MAX_CACHE_ENTRIES {
            let excess = st.recent_timestamps_ms.len() - MAX_CACHE_ENTRIES + 1;
            st.recent_timestamps_ms.drain(0..excess);
        }
        st.recent_timestamps_ms.push(now_ms);

        let recent = st.recent_timestamps_ms.len();
        if recent >= 3 {
            let first_abort = !st.crash_loop_notified;
            st.crash_loop_notified = true;
            let inc = CrashIncident {
                timestamp_ms: now_ms,
                error: capped_error.clone(),
                recovered: false,
                navigated_home: false,
            };
            st.last_incident = Some(inc.clone());
            (
                CrashRecoveryAction::AbortCrashLoop {
                    recent_crashes: recent,
                },
                inc,
                first_abort,
            )
        } else {
            st.total_recovered = st.total_recovered.saturating_add(1);
            let inc = CrashIncident {
                timestamp_ms: now_ms,
                error: capped_error.clone(),
                recovered: true,
                navigated_home: navigate_home,
            };
            st.last_incident = Some(inc.clone());
            (
                CrashRecoveryAction::Recover {
                    clear_modals: true,
                    navigate_home,
                },
                inc,
                true,
            )
        }
    };

    if should_emit {
        if let Ok(val) = serde_json::to_value(&incident) {
            ctx.save_store(&val);
        }

        match &action {
            CrashRecoveryAction::Recover { navigate_home, .. } => {
                let suffix = if *navigate_home {
                    " and navigated home"
                } else {
                    ""
                };
                ctx.notify(
                    "CrashHandler",
                    &format!("Recovered from a Discord crash{suffix}: {capped_error}"),
                );
            }
            CrashRecoveryAction::AbortCrashLoop { recent_crashes } => {
                ctx.notify(
                    "CrashHandler",
                    &format!(
                        "Detected crash loop ({recent_crashes} crashes in 10s); skipping recovery."
                    ),
                );
            }
            CrashRecoveryAction::Disabled => {}
        }
    }

    action
}

/// Returns the most recent crash incident recorded by `CrashHandler`, if any.
pub fn crash_handler_last_incident() -> Option<CrashIncident> {
    CRASH_HANDLER_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .last_incident
        .clone()
}

/// Returns total crashes recovered by `CrashHandler` in this process.
pub fn crash_handler_total_recovered() -> u64 {
    CRASH_HANDLER_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .total_recovered
}

thread_local! {
    static IN_PANIC_HOOK: Cell<bool> = const { Cell::new(false) };
}

struct PanicHookReentrancyGuard;

impl PanicHookReentrancyGuard {
    fn enter() -> Option<Self> {
        IN_PANIC_HOOK.with(|flag| {
            if flag.get() {
                None
            } else {
                flag.set(true);
                Some(Self)
            }
        })
    }
}

impl Drop for PanicHookReentrancyGuard {
    fn drop(&mut self) {
        IN_PANIC_HOOK.with(|flag| flag.set(false));
    }
}

fn record_runtime_panic_for_hook(raw_msg: &str, now_ms: u64) -> Option<String> {
    let Ok(mut st) = CRASH_HANDLER_STATE.try_lock() else {
        return None;
    };
    if !st.active || !st.attempt_to_prevent_crashes {
        return None;
    }
    let msg = sanitize_crash_error(raw_msg);
    st.recent_timestamps_ms
        .retain(|&ts| now_ms.saturating_sub(ts) <= 10_000);
    if st.recent_timestamps_ms.len() < 3 {
        st.crash_loop_notified = false;
    }
    if st.recent_timestamps_ms.len() >= MAX_CACHE_ENTRIES {
        let excess = st.recent_timestamps_ms.len() - MAX_CACHE_ENTRIES + 1;
        st.recent_timestamps_ms.drain(0..excess);
    }
    st.recent_timestamps_ms.push(now_ms);

    let recent = st.recent_timestamps_ms.len();
    st.last_incident = Some(CrashIncident {
        timestamp_ms: now_ms,
        error: msg.clone(),
        recovered: false,
        navigated_home: false,
    });
    if recent >= 3 {
        if st.crash_loop_notified {
            return None;
        }
        st.crash_loop_notified = true;
        Some(format!(
            "Detected panic loop ({recent} panics in 10s); suppressing further alerts."
        ))
    } else {
        Some(format!("Observed runtime panic: {msg}"))
    }
}

pub(super) fn run_panic_hook_body(
    raw_msg: &str,
    now_ms: u64,
    on_notice: impl FnOnce(&str),
) -> Option<String> {
    let _guard = PanicHookReentrancyGuard::enter()?;
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let notice = record_runtime_panic_for_hook(raw_msg, now_ms)?;
        on_notice(&notice);
        Some(notice)
    }));
    res.ok().flatten()
}

#[cfg(test)]
pub(super) fn with_crash_handler_lock_held_for_test<R>(f: impl FnOnce() -> R) -> R {
    let _guard = CRASH_HANDLER_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    f()
}

#[cfg(not(test))]
static CRASH_PANIC_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);

fn ensure_panic_hook_installed() {
    #[cfg(not(test))]
    {
        if CRASH_PANIC_HOOK_INSTALLED.swap(true, Ordering::AcqRel) {
            return;
        }
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let raw_msg = info.to_string();
            let _ = run_panic_hook_body(&raw_msg, now_ms, |notice| {
                log::error!("crashHandler: {notice}");
                phencord_backdrop::toast::show_update_toast("CrashHandler", notice);
            });
            prev(info);
        }));
    }
}

pub(super) struct CrashHandlerPlugin;

impl NativePlugin for CrashHandlerPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &CRASH_HANDLER_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        ensure_panic_hook_installed();
        let attempt = ctx.bool("attemptToPreventCrashes");
        // Read persisted store before acquiring lock.
        let loaded = serde_json::from_value::<CrashIncident>(ctx.load_store())
            .ok()
            .map(|mut inc| {
                inc.error = sanitize_crash_error(&inc.error);
                inc
            });
        let mut st = CRASH_HANDLER_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        st.active = true;
        st.attempt_to_prevent_crashes = attempt;
        st.crash_loop_notified = false;
        if let Some(inc) = loaded {
            st.last_incident = Some(inc);
        }
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let attempt = ctx.bool("attemptToPreventCrashes");
        let mut st = CRASH_HANDLER_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        st.attempt_to_prevent_crashes = attempt;
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        let mut st = CRASH_HANDLER_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        st.active = false;
        st.attempt_to_prevent_crashes = false;
        st.recent_timestamps_ms.clear();
        st.last_incident = None;
        st.total_recovered = 0;
        st.crash_loop_notified = false;
    }
}
