#![cfg_attr(not(target_os = "windows"), forbid(unsafe_code))]

#[forbid(unsafe_code)]
pub mod config;
#[forbid(unsafe_code)]
pub mod health;
#[forbid(unsafe_code)]
pub mod local_time;
#[forbid(unsafe_code)]
pub mod logging;
#[forbid(unsafe_code)]
pub mod paths;
pub mod windows_shell;

pub use config::{BackdropConfig, BackdropFit, PanelConfig, PhencordConfig, UpdateConfig};
pub use health::{HookHealth, HookState, SubsystemStatus};
pub use paths::PhencordPaths;
