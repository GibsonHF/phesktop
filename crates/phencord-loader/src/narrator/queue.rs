//! Pure-safe bounded FIFO speech queue, rate/volume mapping, and cancellation state for `VcNarrator`.

#[cfg(any(target_os = "macos", target_os = "windows", test))]
use std::collections::VecDeque;

use crate::plugins::voice_audio::NarratorUtterance;

/// Maximum pending narrator utterances buffered before dropping the oldest unannounced event.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) const MAX_QUEUED_UTTERANCES: usize = 16;

/// Whether `utterance` carries audible, non-blank speech text.
pub(crate) fn is_speakable(utterance: &NarratorUtterance) -> bool {
    !utterance.text.trim().is_empty() && utterance.volume.is_finite() && utterance.volume > 0.0
}

/// Maps `VcNarrator` speed (`0.1..=2.0`, default `1.0`) to `AVSpeechUtterance` rate (`0.0..=1.0`,
/// where `AVSpeechUtteranceDefaultSpeechRate = 0.5`).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn av_speech_rate(rate: f64) -> f32 {
    if !rate.is_finite() {
        return 0.5;
    }
    ((rate.clamp(0.1, 2.0) * 0.5) as f32).clamp(0.05, 1.0)
}

/// Maps `VcNarrator` volume (`0.0..=1.0`) to `AVSpeechUtterance` volume (`0.0..=1.0`).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn av_speech_volume(volume: f64) -> f32 {
    if !volume.is_finite() {
        return 0.0;
    }
    volume.clamp(0.0, 1.0) as f32
}

/// Bounded FIFO speech queue with monotonic cancellation and stop-synchronization generations.
///
/// Rapid announcements queue in arrival order instead of cutting each other off; [`cancel_all`]
/// empties pending items and bumps the generation so an in-flight drain immediately aborts
/// without speaking stale text, while `applied_stop_gen` ensures a queued `stop_on_main` never
/// cancels utterances enqueued after `stop()` if a drain already cleared pre-stop playback.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
#[derive(Debug)]
pub(crate) struct NarratorQueue {
    pending: VecDeque<(u64, NarratorUtterance)>,
    generation: u64,
    applied_stop_gen: u64,
    max_len: usize,
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
impl NarratorQueue {
    pub(crate) fn new(max_len: usize) -> Self {
        let cap = max_len.max(1);
        Self {
            pending: VecDeque::with_capacity(cap.min(MAX_QUEUED_UTTERANCES)),
            generation: 0,
            applied_stop_gen: 0,
            max_len: cap,
        }
    }

    pub(crate) fn enqueue(&mut self, utterance: NarratorUtterance) -> Option<u64> {
        if !is_speakable(&utterance) {
            return None;
        }
        while self.pending.len() >= self.max_len {
            self.pending.pop_front();
        }
        self.pending.push_back((self.generation, utterance));
        Some(self.generation)
    }

    /// Drains all live utterances belonging to the current generation in strict FIFO order.
    ///
    /// Returns `(batch_gen, need_stop_before_speak, batch)`. When non-empty utterances arrive for a
    /// generation whose stop has not yet been applied to the OS synthesizer, `need_stop_before_speak`
    /// is `true` and `applied_stop_gen` advances to `batch_gen` so the consumer stops pre-stop audio
    /// before speaking the new batch and any older queued stop becomes a no-op.
    pub(crate) fn drain_live(&mut self) -> (u64, bool, Vec<NarratorUtterance>) {
        let current = self.generation;
        let mut out = Vec::with_capacity(self.pending.len());
        while let Some((gen, utt)) = self.pending.pop_front() {
            if gen == current {
                out.push(utt);
            }
        }
        let need_stop_before_speak = if !out.is_empty() && self.applied_stop_gen < current {
            self.applied_stop_gen = current;
            true
        } else {
            false
        };
        (current, need_stop_before_speak, out)
    }

    /// Claims responsibility for stopping OS playback up to `target_gen`.
    ///
    /// Returns `true` only if `applied_stop_gen` has not yet reached `min(target_gen, generation)`,
    /// preventing an earlier queued stop callback from killing post-stop speech.
    pub(crate) fn consume_stop_up_to(&mut self, target_gen: u64) -> bool {
        let cap = target_gen.min(self.generation);
        if self.applied_stop_gen < cap {
            self.applied_stop_gen = cap;
            true
        } else {
            false
        }
    }

    /// Drops every pending utterance and advances the cancellation generation.
    pub(crate) fn cancel_all(&mut self) -> u64 {
        self.pending.clear();
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.pending.len()
    }
}

/// Abstract OS synthesizer sink used to keep batch delivery and cancellation logic unit-testable.
#[cfg(test)]
pub(crate) trait SpeechSink {
    fn enqueue_utterance(&mut self, utt: &NarratorUtterance, rate: f32, volume: f32);
    fn stop_immediate(&mut self);
}

#[cfg(test)]
pub(crate) fn deliver_batch<S: SpeechSink>(
    sink: &mut S,
    batch_gen: u64,
    batch: &[NarratorUtterance],
    mut current_gen: impl FnMut() -> u64,
) -> usize {
    let mut delivered = 0usize;
    for utt in batch {
        if current_gen() != batch_gen {
            break;
        }
        sink.enqueue_utterance(utt, av_speech_rate(utt.rate), av_speech_volume(utt.volume));
        delivered += 1;
    }
    delivered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeSynth {
        spoken: Vec<(String, f32, f32)>,
        stops: usize,
    }

    impl SpeechSink for FakeSynth {
        fn enqueue_utterance(&mut self, utt: &NarratorUtterance, rate: f32, volume: f32) {
            self.spoken.push((utt.text.clone(), rate, volume));
        }

        fn stop_immediate(&mut self) {
            self.stops += 1;
        }
    }

    fn utt(text: &str) -> NarratorUtterance {
        NarratorUtterance {
            text: text.to_owned(),
            voice: None,
            volume: 0.8,
            rate: 1.0,
        }
    }

    #[test]
    fn rapid_messages_queue_in_fifo_order_without_interrupting_previous_utterances() {
        let mut q = NarratorQueue::new(MAX_QUEUED_UTTERANCES);
        let g1 = q.enqueue(utt("Alice joined")).expect("first enqueued");
        let g2 = q.enqueue(utt("Bob joined")).expect("second enqueued");
        let g3 = q.enqueue(utt("Alice left")).expect("third enqueued");
        assert_eq!(g1, g2);
        assert_eq!(g2, g3);
        assert_eq!(q.len(), 3);

        let (batch_gen, need_stop, batch) = q.drain_live();
        assert_eq!(batch_gen, g1);
        assert!(!need_stop);
        assert_eq!(q.len(), 0);

        let mut synth = FakeSynth::default();
        let delivered = deliver_batch(&mut synth, batch_gen, &batch, || batch_gen);
        assert_eq!(delivered, 3);
        // Critical invariant: zero `stop_immediate()` calls between consecutive utterances.
        assert_eq!(synth.stops, 0);
        let texts: Vec<&str> = synth.spoken.iter().map(|(t, _, _)| t.as_str()).collect();
        assert_eq!(texts, vec!["Alice joined", "Bob joined", "Alice left"]);
    }

    #[test]
    fn cancel_clears_queued_items_and_aborts_in_flight_batch() {
        let mut q = NarratorQueue::new(8);
        let prev_gen = q.enqueue(utt("First")).expect("first enqueued");
        q.enqueue(utt("Second"));
        let next_gen = q.cancel_all();
        assert_ne!(
            next_gen, prev_gen,
            "cancel_all must advance generation to invalidate in-flight batches"
        );
        assert_eq!(q.len(), 0);
        let (drain_gen, need_stop, drained) = q.drain_live();
        assert_eq!(drain_gen, next_gen);
        assert!(!need_stop);
        assert!(drained.is_empty());

        // Subsequent utterances after cancel/re-enable queue cleanly on the new generation.
        let g = q.enqueue(utt("One")).unwrap();
        assert_eq!(g, next_gen);
        q.enqueue(utt("Two"));
        let (batch_gen, need_stop, batch) = q.drain_live();
        assert!(need_stop);

        // Simulate `stop()` cancelling the real queue after the first utterance in the batch.
        let mut synth = FakeSynth::default();
        let mut calls = 0usize;
        let mut active_gen = batch_gen;
        let delivered = deliver_batch(&mut synth, batch_gen, &batch, || {
            calls += 1;
            if calls == 2 {
                active_gen = q.cancel_all();
            }
            active_gen
        });
        assert_eq!(delivered, 1);
        assert_eq!(synth.spoken.len(), 1);
        assert_eq!(synth.spoken[0].0, "One");
        synth.stop_immediate();
        assert_eq!(synth.stops, 1);
    }

    #[test]
    fn drain_and_stop_ordering_never_cancels_post_stop_speech() {
        // Case 1: drain runs BEFORE stop(1) after stop(1) + re-enabled speak("After").
        let mut q = NarratorQueue::new(8);
        q.enqueue(utt("Before"));
        let stop1 = q.cancel_all();
        assert_eq!(stop1, 1);
        q.enqueue(utt("After"));

        let (batch_gen, need_stop, batch) = q.drain_live();
        assert_eq!(batch_gen, 1);
        assert!(
            need_stop,
            "drain ahead of stop_on_main must clear pre-stop playback before speaking"
        );
        assert_eq!(batch.len(), 1);
        // When queued stop_on_main(1) later runs, it must NOT kill "After".
        assert!(
            !q.consume_stop_up_to(stop1),
            "stale stop_on_main(1) must be a no-op once generation 1 already drained"
        );

        // A subsequent stop(2) MUST still stop generation 1's playback.
        let stop2 = q.cancel_all();
        assert_eq!(stop2, 2);
        assert!(!q.consume_stop_up_to(stop1));
        assert!(q.consume_stop_up_to(stop2));
        assert!(!q.consume_stop_up_to(stop2));

        // Case 2: stop_on_main runs BEFORE drain_on_main -> drain does not double-stop.
        let stop3 = q.cancel_all();
        assert!(q.consume_stop_up_to(stop3));
        q.enqueue(utt("Fresh"));
        let (g3, need_stop3, batch3) = q.drain_live();
        assert_eq!(g3, stop3);
        assert!(!need_stop3);
        assert_eq!(batch3.len(), 1);
    }

    #[test]
    fn queue_bounds_burst_and_rejects_silent_or_blank_utterances() {
        let mut q = NarratorQueue::new(2);
        assert_eq!(q.enqueue(utt("   ")), None);
        assert_eq!(
            q.enqueue(NarratorUtterance {
                text: "Muted".to_owned(),
                voice: None,
                volume: 0.0,
                rate: 1.0,
            }),
            None
        );
        q.enqueue(utt("A"));
        q.enqueue(utt("B"));
        q.enqueue(utt("C"));
        assert_eq!(q.len(), 2);
        let (_, _, drained) = q.drain_live();
        let texts: Vec<&str> = drained.iter().map(|u| u.text.as_str()).collect();
        assert_eq!(texts, vec!["B", "C"]);
    }

    #[test]
    fn av_speech_rate_and_volume_clamp_cleanly() {
        assert!((av_speech_rate(1.0) - 0.5).abs() < 1e-6);
        assert!((av_speech_rate(0.1) - 0.05).abs() < 1e-6);
        assert!((av_speech_rate(2.0) - 1.0).abs() < 1e-6);
        assert!((av_speech_rate(99.0) - 1.0).abs() < 1e-6);
        assert!((av_speech_rate(-5.0) - 0.05).abs() < 1e-6);
        assert!((av_speech_rate(f64::NAN) - 0.5).abs() < 1e-6);

        assert!((av_speech_volume(0.75) - 0.75).abs() < 1e-6);
        assert!((av_speech_volume(-1.0) - 0.0).abs() < 1e-6);
        assert!((av_speech_volume(2.5) - 1.0).abs() < 1e-6);
        assert!((av_speech_volume(f64::INFINITY) - 0.0).abs() < 1e-6);
    }
}
