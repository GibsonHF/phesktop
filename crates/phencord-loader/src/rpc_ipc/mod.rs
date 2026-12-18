//! Native Discord Local RPC IPC bridge (`discord-ipc-0..9`) for `CustomRPC` & `MusicRichPresence`.
//!
//! Strictly lazy: spawns zero threads and makes zero network or socket connections until at least
//! one RPC plugin (`CustomRPC` or `MusicRichPresence`) is enabled. Automatically clears the active
//! Discord activity, closes the IPC connection, and exits the worker thread when disabled.
//!
//! Compiled entirely under `#[forbid(unsafe_code)]`: Unix uses pure-safe `UnixStream` + `rustix`
//! (`transport_unix`), while Windows delegates overlapped pipe FFI to `crate::win_pipe`.

mod music;
mod protocol;
mod transport;
#[cfg(unix)]
mod transport_unix;
mod worker;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_server;
#[cfg(test)]
mod tests_transport;
#[cfg(test)]
mod tests_worker;

use std::sync::{Arc, LazyLock};

use serde_json::Value;

#[allow(unused_imports)]
pub use music::{
    is_safe_music_api_url, listenbrainz_api_base, music_activity_for, parse_lastfm_track,
    parse_listenbrainz_track,
};
#[allow(unused_imports)]
pub use protocol::{encode_ipc_frame, reply_error, to_ipc_activity_payload};

use worker::RpcController;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CustomRpcSnapshot {
    pub active: bool,
    pub app_id: String,
    pub activity: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MusicRpcSnapshot {
    pub active: bool,
    pub backend: String,
    pub username: String,
    pub api_key: String,
    pub custom_endpoint: String,
    pub app_id: String,
    pub hide_when_paused: bool,
    /// The configuration the activity is built from (`MusicRichPresence` settings).
    pub settings: Option<Arc<phencord_common::PhencordConfig>>,
}

static CONTROLLER: LazyLock<Arc<RpcController>> = LazyLock::new(RpcController::new_production);

/// Publishes updated `CustomRPC` configuration to the lazy local IPC worker.
pub fn update_custom_rpc(snapshot: CustomRpcSnapshot) {
    CONTROLLER.update_custom_rpc(snapshot);
}

/// Publishes updated `MusicRichPresence` configuration to the lazy local IPC worker.
pub fn update_music_rpc(snapshot: MusicRpcSnapshot) {
    CONTROLLER.update_music_rpc(snapshot);
}

/// Application ids of the activities Phencord itself publishes over RPC: `(CustomRPC, music)`.
pub fn own_rpc_app_ids() -> (Option<u64>, Option<u64>) {
    CONTROLLER.own_rpc_app_ids()
}
