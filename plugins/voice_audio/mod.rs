//! Native `voice_audio` plugin batch for Phencord (13 Vencord voice, audio & stream plugins).
//!
//! All 13 plugins match Vencord's exact IDs, names, descriptions, authors, tags, restart flags,
//! dependencies, and settings schemas, with `default_enabled: false` and strict lazy activation.

mod bigger_stream_preview;
mod call_guards;
mod call_timer;
mod narrator;
mod narrator_format;
mod shared;
mod sound_and_volume;
mod stream_and_pip;
#[cfg(test)]
mod tests_calls;
#[cfg(test)]
mod tests_media;
mod user_voice_show;
mod voice_download;
mod voice_messages;

use crate::plugins::api::NativePlugin;

use self::bigger_stream_preview::BiggerStreamPreviewPlugin;
use self::call_guards::{DisableCallIdlePlugin, VcDoubleClickPlugin};
use self::call_timer::CallTimerPlugin;
use self::narrator::VcNarratorPlugin;
use self::sound_and_volume::{NotificationVolumePlugin, SecretRingTonePlugin, VolumeBoosterPlugin};
use self::stream_and_pip::{PictureInPicturePlugin, StreamerModeOnStreamPlugin};
use self::user_voice_show::UserVoiceShowPlugin;
use self::voice_download::VoiceDownloadPlugin;
use self::voice_messages::VoiceMessagesPlugin;

#[allow(unused_imports)]
pub use self::call_guards::{
    CallIdlePolicy, VoiceDoubleClickGate, call_idle_policy, set_double_click_threshold_ms,
    should_disconnect_idle_dm_call, should_join_voice_channel_click, should_move_to_afk_channel,
    with_vc_double_click_gate,
};
#[allow(unused_imports)]
pub use self::call_timer::{
    CallTimerConfig, CallTimerFormat, CallTimerTracker, format_call_duration, with_call_timer,
};
#[allow(unused_imports)]
pub use self::narrator::active_vc_narrator_config;
#[allow(unused_imports)]
pub use self::narrator_format::{
    NarratorEvent, NarratorIdentity, NarratorUtterance, VcNarratorConfig,
    format_narrator_announcement, strip_non_latin,
};
#[allow(unused_imports)]
pub use self::shared::{
    DEFAULT_DISCORD_MAX_VOLUME_PCT, DEFAULT_DOUBLE_CLICK_MS, DM_CALL_IDLE_TIMEOUT_SECS,
    IS_VOICE_MESSAGE, MAX_VOLUME_MULTIPLIER, MIN_VOLUME_MULTIPLIER,
};
#[allow(unused_imports)]
pub use self::sound_and_volume::{
    NotificationVolumeState, SecretRingtoneState, VolumeBoosterState, boosted_max_gain_factor,
    boosted_max_volume_percent, clamp_notification_volume_percent, clamp_volume_multiplier,
    compute_boosted_gain, notification_volume_scalar_from_ctx, notification_volume_state,
    resolve_ringtone_sound, scale_notification_volume, secret_ringtone_state,
    volume_booster_state,
};
#[allow(unused_imports)]
pub use self::stream_and_pip::{
    PipState, StreamerModeTracker, apply_streamer_mode_request, is_pip_eligible_video, pip_state, set_pip_video,
    with_streamer_mode_tracker,
};
#[allow(unused_imports)]
pub use self::voice_download::{
    VoiceDownloadEntry, cached_voice_downloads, extract_voice_download_entries,
    extract_voice_download_urls, is_voice_message_json,
};
#[allow(unused_imports)]
pub use self::voice_messages::{
    VoiceCaptureOptions, VoiceMessageMeta, build_voice_message_payload, cached_voice_message_meta,
    decode_waveform, encode_waveform, extract_voice_message_meta, voice_capture_options,
};

/// Returns all 13 native plugins in the `voice_audio` batch.
pub fn plugins() -> Vec<Box<dyn NativePlugin>> {
    vec![
        Box::new(BiggerStreamPreviewPlugin),
        Box::new(CallTimerPlugin),
        Box::new(DisableCallIdlePlugin),
        Box::new(NotificationVolumePlugin),
        Box::new(PictureInPicturePlugin),
        Box::new(SecretRingTonePlugin),
        Box::new(StreamerModeOnStreamPlugin),
        Box::new(UserVoiceShowPlugin),
        Box::new(VcNarratorPlugin),
        Box::new(VcDoubleClickPlugin),
        Box::new(VoiceDownloadPlugin),
        Box::new(VoiceMessagesPlugin),
        Box::new(VolumeBoosterPlugin),
    ]
}
