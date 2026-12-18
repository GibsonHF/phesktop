use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookState {
    Pending,
    Active,
    Skipped,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubsystemStatus {
    pub state: HookState,
    pub detail: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HookHealth {
    pub binary_sha256: Option<String>,
    pub platform: String,
    pub arch: String,
    pub safe_mode: bool,
    pub subsystems: BTreeMap<String, SubsystemStatus>,
}

static GLOBAL_HEALTH: OnceLock<RwLock<HookHealth>> = OnceLock::new();

fn lock() -> &'static RwLock<HookHealth> {
    GLOBAL_HEALTH.get_or_init(|| {
        RwLock::new(HookHealth {
            binary_sha256: None,
            platform: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            safe_mode: false,
            subsystems: BTreeMap::new(),
        })
    })
}

pub fn set_binary_info(sha256: Option<String>, safe_mode: bool) {
    if let Ok(mut guard) = lock().write() {
        guard.binary_sha256 = sha256;
        guard.safe_mode = safe_mode;
    }
}

pub fn set_subsystem(name: impl Into<String>, state: HookState, detail: impl Into<String>) {
    if let Ok(mut guard) = lock().write() {
        guard.subsystems.insert(
            name.into(),
            SubsystemStatus {
                state,
                detail: detail.into(),
            },
        );
    }
}

pub fn remove_subsystem(name: &str) {
    if let Ok(mut guard) = lock().write() {
        guard.subsystems.remove(name);
    }
}

pub fn snapshot() -> HookHealth {
    lock()
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}
