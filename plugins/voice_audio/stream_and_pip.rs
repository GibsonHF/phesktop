use std::collections::{BTreeSet, VecDeque};
use std::sync::{LazyLock, Mutex, PoisonError, RwLock};

use serde_json::Value;

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec, SettingDef, SettingKind};

use super::shared::MAX_VOICE_STATE_ENTRIES;

// ===========================================================================
// 5. PictureInPicture (`pictureInPicture`)
// ===========================================================================

const PICTURE_IN_PICTURE_SETTINGS: &[SettingDef] = &[SettingDef {
    key: "loop",
    label: "Loop",
    description: "Whether to make the PiP video loop or not",
    kind: SettingKind::Bool { default: true },
    requires_restart: false,
}];

const PICTURE_IN_PICTURE_SPEC: PluginSpec = PluginSpec {
    id: "pictureInPicture",
    name: "PictureInPicture",
    description: "Adds picture in picture to videos (next to the Download button)",
    authors: &["GibsonHF"],
    tags: &["Media", "Utility"],
    required: false,
    hidden: false,
    requires_restart: true,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps::DYNAMIC_THEME,
    settings: PICTURE_IN_PICTURE_SETTINGS,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipState {
    pub enabled: bool,
    pub loop_video: bool,
    pub active_video_url: Option<String>,
}

impl Default for PipState {
    fn default() -> Self {
        Self {
            enabled: false,
            loop_video: true,
            active_video_url: None,
        }
    }
}

static PIP_STATE: LazyLock<RwLock<PipState>> = LazyLock::new(|| RwLock::new(PipState::default()));

/// Returns `true` if the given URL or MIME type represents a video eligible for Picture-in-Picture.
#[allow(dead_code)]
pub fn is_pip_eligible_video(url: &str, content_type: Option<&str>) -> bool {
    if let Some(ct) = content_type {
        if ct.trim().to_ascii_lowercase().starts_with("video/") {
            return true;
        }
    }
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    path.ends_with(".mp4")
        || path.ends_with(".webm")
        || path.ends_with(".mov")
        || path.ends_with(".m4v")
}

/// Returns the current Picture-in-Picture runtime state.
#[allow(dead_code)]
pub fn pip_state() -> PipState {
    PIP_STATE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Enters or updates the active Picture-in-Picture video URL when enabled.
#[allow(dead_code)]
pub fn set_pip_video(url: Option<&str>) -> bool {
    let mut st = PIP_STATE.write().unwrap_or_else(PoisonError::into_inner);
    if !st.enabled {
        return false;
    }
    match url {
        Some(u) if u.starts_with("https://") || u.starts_with("http://") => {
            st.active_video_url = Some(u.to_owned());
            true
        }
        None => {
            st.active_video_url = None;
            true
        }
        _ => false,
    }
}

pub(super) struct PictureInPicturePlugin;

impl NativePlugin for PictureInPicturePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &PICTURE_IN_PICTURE_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let should_loop = ctx.bool("loop");
        {
            let mut st = PIP_STATE.write().unwrap_or_else(PoisonError::into_inner);
            st.enabled = true;
            st.loop_video = should_loop;
        }
        self.sync_theme(ctx);
    }

    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        let should_loop = ctx.bool("loop");
        {
            let mut st = PIP_STATE.write().unwrap_or_else(PoisonError::into_inner);
            st.loop_video = should_loop;
        }
        self.sync_theme(ctx);
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        {
            let mut st = PIP_STATE.write().unwrap_or_else(PoisonError::into_inner);
            *st = PipState::default();
        }
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn dynamic_css(&self, ctx: &PluginContext<'_>) -> Option<String> {
        let should_loop = ctx.bool("loop");
        Some(format!(
            ":root {{\n\
               --phencord-pip-enabled: 1;\n\
               --phencord-pip-loop: {loop_flag};\n\
             }}\n\
             .vc-pip-button {{\n\
               display: inline-flex;\n\
               align-items: center;\n\
               justify-content: center;\n\
               cursor: pointer;\n\
             }}\n",
            loop_flag = u8::from(should_loop),
        ))
    }
}

// ===========================================================================
// 7. StreamerModeOnStream (`streamerModeOnStream`)
// ===========================================================================

const STREAMER_MODE_ON_STREAM_SPEC: PluginSpec = PluginSpec {
    id: "streamerModeOnStream",
    name: "StreamerModeOnStream",
    description: "Automatically enables streamer mode when you start streaming in Discord",
    authors: &["GibsonHF"],
    tags: &["Privacy", "Utility"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &[],
    capabilities: HookCaps(
        HookCaps::GATEWAY.0 | HookCaps::NOTIFICATIONS.0 | HookCaps::STREAMER_MODE.0,
    ),
    settings: &[],
};

/// State machine handling Discord `STREAM_CREATE` and `STREAM_DELETE` transitions.
#[derive(Debug, Default)]
pub struct StreamerModeTracker {
    plugin_enabled: bool,
    active_streams: BTreeSet<String>,
    stream_order: VecDeque<String>,
    previous_streamer_mode: Option<bool>,
    streamer_mode_active: bool,
}

#[allow(dead_code)]
impl StreamerModeTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_plugin_enabled(&mut self, enabled: bool) {
        self.plugin_enabled = enabled;
        if !enabled {
            self.active_streams.clear();
            self.stream_order.clear();
            self.previous_streamer_mode = None;
            self.streamer_mode_active = false;
        }
    }

    /// Handles a `STREAM_CREATE` event. Returns `Some(true)` when streamer mode should be enabled.
    pub fn on_stream_create(
        &mut self,
        stream_key: &str,
        is_self_stream: bool,
        current_streamer_mode: bool,
    ) -> Option<bool> {
        if !self.plugin_enabled || !is_self_stream || stream_key.trim().is_empty() {
            return None;
        }
        let was_empty = self.active_streams.is_empty();
        if !self.active_streams.contains(stream_key) {
            while self.active_streams.len() >= MAX_VOICE_STATE_ENTRIES {
                let Some(oldest) = self.stream_order.pop_front() else {
                    break;
                };
                self.active_streams.remove(&oldest);
            }
            let key = stream_key.to_owned();
            self.stream_order.push_back(key.clone());
            self.active_streams.insert(key);
        }
        if was_empty {
            self.previous_streamer_mode = Some(current_streamer_mode);
            self.streamer_mode_active = true;
            return Some(true);
        }
        None
    }

    /// Handles a `STREAM_DELETE` event. Returns `Some(desired_enabled)` when the last self stream ends.
    pub fn on_stream_delete(&mut self, stream_key: &str, is_self_stream: bool) -> Option<bool> {
        if !self.plugin_enabled || !is_self_stream {
            return None;
        }
        if !self.active_streams.remove(stream_key) {
            return None;
        }
        if let Some(pos) = self.stream_order.iter().position(|k| k == stream_key) {
            self.stream_order.remove(pos);
        }
        if self.active_streams.is_empty() {
            let restore = self.previous_streamer_mode.take().unwrap_or(false);
            self.streamer_mode_active = restore;
            return Some(restore);
        }
        None
    }

    pub fn is_streamer_mode_active(&self) -> bool {
        self.streamer_mode_active
    }

    pub fn active_stream_count(&self) -> usize {
        self.active_streams.len()
    }
}

static STREAMER_MODE_STATE: LazyLock<Mutex<StreamerModeTracker>> =
    LazyLock::new(|| Mutex::new(StreamerModeTracker::new()));

#[allow(dead_code)]
pub fn with_streamer_mode_tracker<R>(f: impl FnOnce(&mut StreamerModeTracker) -> R) -> R {
    let mut guard = STREAMER_MODE_STATE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    f(&mut guard)
}

/// Streamer mode change waiting for the UI thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamerModeRequest {
    /// The own stream started: switch streamer mode on.
    Enable,
    /// The last own stream ended: switch it off again if this plugin switched it on.
    Restore,
}

#[derive(Debug, Default)]
struct StreamerModeSwitch {
    pending: Option<StreamerModeRequest>,
    switched_on_by_us: bool,
}

static STREAMER_MODE_SWITCH: Mutex<StreamerModeSwitch> = Mutex::new(StreamerModeSwitch {
    pending: None,
    switched_on_by_us: false,
});

fn request_streamer_mode(request: StreamerModeRequest) {
    STREAMER_MODE_SWITCH
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .pending = Some(request);
}

/// Applies a pending streamer mode change from the UI thread. `set(enabled)` switches Discord's
/// streamer mode when it differs and returns whether it was on before.
pub fn apply_streamer_mode_request(set: impl FnOnce(bool) -> bool) {
    let mut sw = STREAMER_MODE_SWITCH
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    match sw.pending.take() {
        Some(StreamerModeRequest::Enable) => {
            let was_on = set(true);
            sw.switched_on_by_us = sw.switched_on_by_us || !was_on;
            log::info!("streamerModeOnStream: own stream started, streamer mode on (was on: {was_on})");
        }
        Some(StreamerModeRequest::Restore) if sw.switched_on_by_us => {
            sw.switched_on_by_us = false;
            set(false);
            log::info!("streamerModeOnStream: own stream ended, streamer mode off");
        }
        Some(StreamerModeRequest::Restore) | None => {}
    }
}

pub(super) struct StreamerModeOnStreamPlugin;

impl NativePlugin for StreamerModeOnStreamPlugin {
    fn spec(&self) -> &'static PluginSpec {
        &STREAMER_MODE_ON_STREAM_SPEC
    }

    fn on_enable(&self, _ctx: &PluginContext<'_>) {
        with_streamer_mode_tracker(|t| t.set_plugin_enabled(true));
    }

    fn on_disable(&self, ctx: &PluginContext<'_>) {
        with_streamer_mode_tracker(|t| t.set_plugin_enabled(false));
        *STREAMER_MODE_SWITCH
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = StreamerModeSwitch::default();
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    fn on_gateway_event(&self, event: &str, data: &Value, _ctx: &PluginContext<'_>) {
        if !matches!(event, "STREAM_CREATE" | "STREAM_DELETE") {
            return;
        }
        let Some(self_id) = crate::plugins::api::current_user_id() else {
            return;
        };
        let Some(key) = data.get("stream_key").and_then(Value::as_str) else {
            return;
        };
        let is_self = key.ends_with(&format!(":{self_id}"));
        if event == "STREAM_CREATE" {
            let started = with_streamer_mode_tracker(|t| {
                let cur = t.is_streamer_mode_active();
                t.on_stream_create(key, is_self, cur)
            });
            if started.is_some() {
                request_streamer_mode(StreamerModeRequest::Enable);
            }
        } else if with_streamer_mode_tracker(|t| t.on_stream_delete(key, is_self)).is_some() {
            request_streamer_mode(StreamerModeRequest::Restore);
        }
    }
}
