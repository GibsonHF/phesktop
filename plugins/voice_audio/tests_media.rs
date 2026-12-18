use std::time::{Duration, Instant};

use phencord_common::PhencordConfig;
use serde_json::json;

use super::shared::MAX_WAVEFORM_SAMPLES;
use super::tests_calls::find_plugin;
use super::*;
use crate::plugins::api::PluginContext;

#[test]
fn voice_download_extracts_ogg_opus_urls_only_for_voice_messages() {
    let voice_msg = json!({
        "id": "999001",
        "flags": IS_VOICE_MESSAGE,
        "attachments": [
            {
                "id": "1",
                "filename": "voice-message.ogg",
                "content_type": "audio/ogg",
                "url": "https://cdn.discordapp.com/attachments/10/1/voice-message.ogg?ex=abc",
                "duration_secs": 4.25,
                "waveform": "AAAA"
            },
            {
                "id": "2",
                "filename": "note.opus",
                "content_type": "audio/opus",
                "proxy_url": "https://media.discordapp.net/attachments/10/2/note.opus"
            },
            {
                "id": "3",
                "filename": "bad.ogg",
                "content_type": "audio/ogg",
                "url": "javascript:alert(1)"
            }
        ]
    });

    let urls = extract_voice_download_urls(&voice_msg);
    assert_eq!(
        urls,
        vec![
            "https://cdn.discordapp.com/attachments/10/1/voice-message.ogg?ex=abc",
            "https://media.discordapp.net/attachments/10/2/note.opus",
        ]
    );

    // Regular message without IS_VOICE_MESSAGE flag must NOT match.
    let normal_msg = json!({
        "id": "999002",
        "flags": 0,
        "attachments": [
            {
                "id": "1",
                "filename": "song.ogg",
                "content_type": "audio/ogg",
                "url": "https://cdn.discordapp.com/attachments/10/1/song.ogg"
            }
        ]
    });
    assert!(extract_voice_download_urls(&normal_msg).is_empty());

    // Hook caches downloads safely without mutating Discord's incoming JSON schema.
    let plugin = find_plugin("voiceDownload");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(plugin.spec(), &cfg);
    let mut incoming = voice_msg;
    assert!(!plugin.on_incoming_message(&mut incoming, &ctx));
    assert_eq!(cached_voice_downloads("999001").len(), 2);
}

#[test]
fn voice_messages_handles_flag_waveform_duration_and_audio_settings() {
    // Waveform encode/decode roundtrip + downsampling > 256 samples.
    let samples = vec![0u8, 64, 128, 192, 255];
    let encoded = encode_waveform(&samples);
    assert_eq!(decode_waveform(&encoded), Some(samples.clone()));

    let long_samples = vec![120u8; 512];
    let compact_encoded = encode_waveform(&long_samples);
    let decoded_long = decode_waveform(&compact_encoded)
        .unwrap_or_else(|| panic!("expected valid downsampled waveform"));
    assert_eq!(decoded_long.len(), MAX_WAVEFORM_SAMPLES);
    assert!(decoded_long.iter().all(|&v| v == 120));
    assert_eq!(decode_waveform("!!!not-base64!!!"), None);

    // Recording needs a chat-bar button that does not exist yet, so an attached file is
    // sent as the file it is: no voice flag and no made-up waveform.
    let plugin = find_plugin("voiceMessages");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("voiceMessages", "noiseSuppression", json!(false));
    cfg.set_plugin_setting("voiceMessages", "echoCancellation", json!(true));
    let ctx = PluginContext::new(plugin.spec(), &cfg);

    let opts = VoiceCaptureOptions::from_ctx(&ctx);
    assert!(!opts.noise_suppression);
    assert!(opts.echo_cancellation);

    let mut outgoing = json!({
        "content": "",
        "attachments": [
            {
                "id": "0",
                "filename": "voice-message.ogg",
                "duration_secs": -5.0
            }
        ]
    });
    let before = outgoing.clone();
    assert!(!plugin.on_outgoing_message(&mut outgoing, &ctx));
    assert_eq!(outgoing, before);

    // Incoming voice message metadata extraction.
    let mut incoming = build_voice_message_payload("voice-message.ogg", 9.5, &samples);
    incoming["id"] = json!("555123");
    let meta = extract_voice_message_meta(&incoming)
        .unwrap_or_else(|| panic!("expected voice message metadata"));
    assert!((meta.duration_secs - 9.5).abs() < 1e-6);
    assert_eq!(meta.waveform_samples, samples);
    assert!(!plugin.on_incoming_message(&mut incoming, &ctx));
    assert_eq!(
        cached_voice_message_meta("555123").map(|m| m.waveform_samples),
        Some(samples)
    );
}

#[test]
fn remaining_voice_audio_helpers_honor_settings_and_state() {
    // NotificationVolume scaling.
    assert!((scale_notification_volume(0.8, 50.0) - 0.4).abs() < 1e-6);
    assert!((scale_notification_volume(1.0, 0.0) - 0.0).abs() < 1e-6);
    assert!((scale_notification_volume(1.0, 150.0) - 1.0).abs() < 1e-6);

    // SecretRingToneEnabler selection.
    assert_eq!(
        resolve_ringtone_sound("call_ringing", false),
        "call_ringing_beat"
    );
    assert_eq!(
        resolve_ringtone_sound("call_ringing_halloween", false),
        "call_ringing_halloween"
    );
    assert_eq!(
        resolve_ringtone_sound("call_ringing_halloween", true),
        "call_ringing_snow_halation"
    );

    // StreamerModeOnStream transitions.
    let mut sm = StreamerModeTracker::new();
    sm.set_plugin_enabled(true);
    assert_eq!(sm.on_stream_create("g:c:other", false, false), None);
    assert_eq!(sm.on_stream_create("g:c:me", true, false), Some(true));
    assert!(sm.is_streamer_mode_active());
    assert_eq!(sm.on_stream_delete("g:c:me", true), Some(false));
    assert!(!sm.is_streamer_mode_active());

    // VoiceChatDoubleClick gate.
    let mut gate = VoiceDoubleClickGate::new(Duration::from_millis(400));
    gate.set_enabled(true);
    let t0 = Instant::now();
    assert!(!gate.register_click_at("vc-a", t0));
    assert!(!gate.register_click_at("vc-b", t0 + Duration::from_millis(100)));
    assert!(gate.register_click_at("vc-b", t0 + Duration::from_millis(250)));

    // PictureInPicture loop CSS & video detection.
    let pip = find_plugin("pictureInPicture");
    let mut cfg = PhencordConfig::default();
    cfg.set_plugin_setting("pictureInPicture", "loop", json!(false));
    let pip_ctx = PluginContext::new(pip.spec(), &cfg);
    assert!(pip
        .dynamic_css(&pip_ctx)
        .unwrap_or_default()
        .contains("--phencord-pip-loop: 0"));
    assert!(is_pip_eligible_video(
        "https://cdn.discordapp.com/clip.mp4?ex=1",
        None
    ));
}

#[test]
fn voice_messages_ignores_null_waveform_and_rejects_oversized_base64() {
    let vm = find_plugin("voiceMessages");
    let cfg = PhencordConfig::default();
    let ctx = PluginContext::new(vm.spec(), &cfg);

    // Normal image attachment carrying explicit `"waveform": null` / `"duration_secs": null`
    // must NOT be misclassified or corrupted as a voice message.
    let mut incoming = json!({
        "id": "500001",
        "flags": 0,
        "attachments": [{
            "id": "att_img_1",
            "filename": "photo.png",
            "content_type": "image/png",
            "waveform": null,
            "duration_secs": null,
            "url": "https://cdn.discordapp.com/attachments/1/2/photo.png"
        }]
    });
    assert!(!vm.on_incoming_message(&mut incoming, &ctx));
    assert_eq!(incoming["flags"], json!(0));
    assert_eq!(incoming["attachments"][0]["content_type"], json!("image/png"));

    let mut outgoing = incoming.clone();
    assert!(!vm.on_outgoing_message(&mut outgoing, &ctx));
    assert_eq!(outgoing["flags"], json!(0));

    // Base64 waveforms > 1024 bytes must be rejected at entry to `decode_waveform`.
    let oversized = "AAAA".repeat(300); // 1200 bytes > 1024
    assert!(oversized.len() > 1024);
    assert!(decode_waveform(&oversized).is_none());
}
