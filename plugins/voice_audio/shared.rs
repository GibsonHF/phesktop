use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, PoisonError, RwLock};

use serde_json::Value;

/// Discord `MessageFlags::IS_VOICE_MESSAGE` bit (`1 << 13` = `8192`).
pub const IS_VOICE_MESSAGE: u64 = 1 << 13;

/// Discord's default maximum per-user / stream volume slider percentage (200%).
pub const DEFAULT_DISCORD_MAX_VOLUME_PCT: f64 = 200.0;

/// Minimum and maximum `VolumeBooster` multiplier bounds (1x = 200% .. 5x = 1000%).
pub const MIN_VOLUME_MULTIPLIER: f64 = 1.0;
pub const MAX_VOLUME_MULTIPLIER: f64 = 5.0;

/// Default DM voice call idle kick timeout in Discord (3 minutes = 180 seconds).
#[allow(dead_code)]
pub const DM_CALL_IDLE_TIMEOUT_SECS: u64 = 180;

/// Default double-click threshold for `VoiceChatDoubleClick`.
#[allow(dead_code)]
pub const DEFAULT_DOUBLE_CLICK_MS: u64 = 500;

/// Maximum Discord voice message waveform samples (Discord enforces up to 256 byte samples).
pub(super) const MAX_WAVEFORM_SAMPLES: usize = 256;

/// Maximum accepted base64 length for an incoming waveform string before decoding.
pub(super) const MAX_WAVEFORM_BASE64_LEN: usize = 1024;

/// Maximum Discord voice message duration in seconds (20 minutes).
pub(super) const MAX_VOICE_MESSAGE_DURATION_SECS: f64 = 1_200.0;

/// Upper bound on cached incoming voice metadata/download entries to keep memory bounded.
pub(super) const MAX_VOICE_CACHE_ENTRIES: usize = 512;

/// Upper bound on tracked voice participants / streams / presence entries.
pub(super) const MAX_VOICE_STATE_ENTRIES: usize = 1024;

#[derive(Debug)]
pub(super) struct BoundedVoiceCache<V> {
    map: HashMap<String, V>,
    order: VecDeque<String>,
    cap: usize,
}

impl<V> BoundedVoiceCache<V> {
    pub(super) fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    pub(super) fn insert(&mut self, key: String, val: V) {
        if !self.map.contains_key(&key) {
            self.order.push_back(key.clone());
            while self.order.len() > self.cap {
                if let Some(oldest) = self.order.pop_front() {
                    self.map.remove(&oldest);
                }
            }
        }
        self.map.insert(key, val);
    }

    #[allow(dead_code)]
    pub(super) fn get(&self, key: &str) -> Option<&V> {
        self.map.get(key)
    }

    pub(super) fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

static CHANNEL_NAMES: LazyLock<RwLock<BoundedVoiceCache<String>>> =
    LazyLock::new(|| RwLock::new(BoundedVoiceCache::new(MAX_VOICE_STATE_ENTRIES)));

pub(super) fn json_id_str(v: Option<&Value>) -> Option<String> {
    let v = v?;
    if let Some(s) = v.as_str() {
        let t = s.trim();
        (!t.is_empty()).then(|| t.to_owned())
    } else {
        v.as_u64().map(|n| n.to_string())
    }
}

pub(super) fn record_gateway_channel_names(event: &str, data: &Value) {
    let mut cache = CHANNEL_NAMES
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    match event {
        "READY" => {
            if let Some(guilds) = data.get("guilds").and_then(Value::as_array) {
                for g in guilds {
                    // Guilds sent in partial mode carry only changed channels, under `partial_updates`.
                    let partial = g.get("partial_updates").and_then(|p| p.get("channels"));
                    for channels in [g.get("channels"), partial]
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_array)
                    {
                        for ch in channels {
                            if let (Some(id), Some(name)) = (
                                json_id_str(ch.get("id")),
                                ch.get("name").and_then(Value::as_str),
                            ) {
                                if !name.trim().is_empty() {
                                    cache.insert(id, name.trim().to_owned());
                                }
                            }
                        }
                    }
                }
            }
        }
        "GUILD_CREATE" => {
            if let Some(channels) = data.get("channels").and_then(Value::as_array) {
                for ch in channels {
                    if let (Some(id), Some(name)) = (
                        json_id_str(ch.get("id")),
                        ch.get("name").and_then(Value::as_str),
                    ) {
                        if !name.trim().is_empty() {
                            cache.insert(id, name.trim().to_owned());
                        }
                    }
                }
            }
        }
        "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
            if let (Some(id), Some(name)) = (
                json_id_str(data.get("id")),
                data.get("name").and_then(Value::as_str),
            ) {
                if !name.trim().is_empty() {
                    cache.insert(id, name.trim().to_owned());
                }
            }
        }
        _ => {}
    }
}

pub(super) fn lookup_channel_name(channel_id: &str) -> Option<String> {
    CHANNEL_NAMES
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(channel_id)
        .cloned()
}
