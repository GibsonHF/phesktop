//! Native OS speech synthesis backend for `VcNarrator` (`vcNarrator`).
//!
//! Strictly lazy and non-blocking: zero threads or OS speech objects are created until
//! `VcNarrator` is enabled and actually speaks a voice-channel announcement.
//! - macOS: `AVFoundation` `AVSpeechSynthesizer` dispatched on `_dispatch_main_q`, queuing
//!   consecutive utterances in FIFO order without cutting off speech, and cancelling immediately
//!   via `stopSpeakingAtBoundary:AVSpeechBoundaryImmediate` on disable/stop.
//! - Windows: native SAPI 5 COM `ISpVoice` on a dedicated STA worker thread (zero console flash).

#[forbid(unsafe_code)]
mod queue;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(all(target_os = "windows", not(test)))]
mod windows;

use crate::plugins::voice_audio::NarratorUtterance;

/// Enqueues a `VcNarrator` utterance for asynchronous native OS speech playback.
#[cfg_attr(test, allow(dead_code))]
pub fn speak(utterance: NarratorUtterance) {
    if !queue::is_speakable(&utterance) {
        return;
    }
    #[cfg(test)]
    test_recorder::record_speak(utterance);
    #[cfg(all(target_os = "macos", not(test)))]
    macos::speak(utterance);
    #[cfg(all(target_os = "windows", not(test)))]
    windows::speak(utterance);
    #[cfg(all(target_os = "linux", not(test)))]
    linux::speak(utterance);
    #[cfg(all(not(any(target_os = "macos", target_os = "windows", target_os = "linux")), not(test)))]
    let _ = utterance;
}

/// Cancels any queued utterances and stops active speech playback immediately.
///
/// Strictly lazy: performs zero OS initialization if `speak()` was never called.
#[cfg_attr(test, allow(dead_code))]
pub fn stop() {
    #[cfg(test)]
    test_recorder::record_stop();
    #[cfg(all(target_os = "macos", not(test)))]
    macos::stop();
    #[cfg(all(target_os = "windows", not(test)))]
    windows::stop();
    #[cfg(all(target_os = "linux", not(test)))]
    linux::stop();
}

#[cfg(test)]
mod test_recorder {
    use std::sync::{LazyLock, Mutex, PoisonError};

    use super::NarratorUtterance;

    #[derive(Default)]
    struct Recorded {
        spoken: Vec<NarratorUtterance>,
        stops: usize,
    }

    static STATE: LazyLock<Mutex<Recorded>> = LazyLock::new(|| Mutex::new(Recorded::default()));

    pub(super) fn record_speak(utterance: NarratorUtterance) {
        STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .spoken
            .push(utterance);
    }

    pub(super) fn record_stop() {
        STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stops += 1;
    }

    pub(super) fn take_snapshot() -> (Vec<NarratorUtterance>, usize) {
        let mut guard = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        let spoken = std::mem::take(&mut guard.spoken);
        let stops = guard.stops;
        guard.stops = 0;
        (spoken, stops)
    }
}

#[cfg(test)]
mod tests {
    use phencord_common::PhencordConfig;
    use std::sync::{MutexGuard, PoisonError};

    use crate::plugins::voice_audio::NarratorUtterance;

    struct PluginTestGuard {
        _lock: MutexGuard<'static, ()>,
    }

    impl PluginTestGuard {
        fn new(platform: crate::plugins::TargetPlatform) -> Self {
            let lock = crate::plugins::api::THEME_TEST_LOCK
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            crate::plugins::reset_for_tests();
            crate::plugins::set_platform_for_tests(Some(platform));
            let _ = super::test_recorder::take_snapshot();
            Self { _lock: lock }
        }
    }

    impl Drop for PluginTestGuard {
        fn drop(&mut self) {
            let _ = super::test_recorder::take_snapshot();
            crate::plugins::reset_for_tests();
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_av_speech_synthesizer_classes_and_selectors_exist() {
        assert!(
            super::macos::verify_av_speech_runtime_available(),
            "AVSpeechSynthesizer queuing/cancellation selectors must resolve on macOS"
        );
    }

    #[test]
    fn speak_filters_blank_or_muted_utterances_and_forwards_valid_ones() {
        let _guard = PluginTestGuard::new(crate::plugins::TargetPlatform::MACOS_ARM64);
        super::speak(NarratorUtterance {
            text: "   \t\n ".to_owned(),
            voice: None,
            volume: 0.8,
            rate: 1.0,
        });
        super::speak(NarratorUtterance {
            text: "Silent".to_owned(),
            voice: None,
            volume: 0.0,
            rate: 1.0,
        });
        let (spoken, stops) = super::test_recorder::take_snapshot();
        assert!(
            spoken.is_empty(),
            "blank or muted utterances must be dropped before reaching backend"
        );
        assert_eq!(stops, 0);

        super::speak(NarratorUtterance {
            text: "Alice joined".to_owned(),
            voice: None,
            volume: 0.8,
            rate: 1.0,
        });
        let (spoken, _) = super::test_recorder::take_snapshot();
        assert_eq!(spoken.len(), 1);
        assert_eq!(spoken[0].text, "Alice joined");
    }

    #[test]
    fn disabling_vc_narrator_triggers_speech_stop() {
        let _guard = PluginTestGuard::new(crate::plugins::TargetPlatform::MACOS_ARM64);

        let mut cfg = PhencordConfig::default();
        cfg.plugins.insert("vcNarrator".to_owned(), true);
        crate::plugins::init_at_boot(&cfg);
        crate::plugins::apply_config(&cfg);
        let (_, stops_while_enabled) = super::test_recorder::take_snapshot();
        assert_eq!(stops_while_enabled, 0);

        cfg.plugins.insert("vcNarrator".to_owned(), false);
        crate::plugins::apply_config(&cfg);
        let (_, stops_after_disable) = super::test_recorder::take_snapshot();
        assert_eq!(
            stops_after_disable, 1,
            "disabling vcNarrator must cancel queued/active speech"
        );
    }
}
