#![cfg_attr(test, allow(dead_code))]

use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::NarratorUtterance;

const SPEAK_COMMAND: &str = "spd-say";

enum Request {
    Speak(NarratorUtterance),
    Stop,
}

static WORKER: OnceLock<Mutex<Sender<Request>>> = OnceLock::new();

fn spd_rate(rate: f64) -> i32 {
    if !rate.is_finite() {
        return 0;
    }
    let rate = rate.clamp(0.1, 2.0);
    let scaled = if rate >= 1.0 {
        (rate - 1.0) * 100.0
    } else {
        (rate - 1.0) / 0.9 * 100.0
    };
    scaled.round() as i32
}

fn spd_volume(volume: f64) -> i32 {
    if !volume.is_finite() {
        return 0;
    }
    (volume.clamp(0.0, 1.0) * 200.0 - 100.0).round() as i32
}

fn speak_args(utterance: &NarratorUtterance) -> Vec<String> {
    vec![
        "-r".to_owned(),
        spd_rate(utterance.rate).to_string(),
        "-i".to_owned(),
        spd_volume(utterance.volume).to_string(),
        "--".to_owned(),
        utterance.text.trim().to_owned(),
    ]
}

fn run(args: &[String]) -> bool {
    Command::new(SPEAK_COMMAND)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn worker() -> &'static Mutex<Sender<Request>> {
    WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Request>();
        let spawned = std::thread::Builder::new()
            .name("phencord-narrator".to_owned())
            .spawn(move || {
                let mut warned = false;
                while let Ok(request) = rx.recv() {
                    let args = match request {
                        Request::Speak(utterance) => speak_args(&utterance),
                        Request::Stop => vec!["-C".to_owned()],
                    };
                    if !run(&args) && !warned {
                        warned = true;
                        log::warn!(
                            "narrator: {SPEAK_COMMAND} failed, is speech-dispatcher installed?"
                        );
                    }
                }
            });
        if let Err(err) = spawned {
            log::warn!("narrator: could not start the speech thread: {err}");
        }
        Mutex::new(tx)
    })
}

fn submit(request: Request) {
    let _ = worker()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .send(request);
}

pub(super) fn speak(utterance: NarratorUtterance) {
    submit(Request::Speak(utterance));
}

pub(super) fn stop() {
    if WORKER.get().is_some() {
        submit(Request::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::{spd_rate, spd_volume, speak_args, NarratorUtterance};

    #[test]
    fn rate_maps_onto_the_speech_dispatcher_range() {
        assert_eq!(spd_rate(1.0), 0);
        assert_eq!(spd_rate(2.0), 100);
        assert_eq!(spd_rate(0.1), -100);
        assert_eq!(spd_rate(f64::NAN), 0);
        assert!(spd_rate(0.5) < 0 && spd_rate(1.5) > 0);
    }

    #[test]
    fn volume_maps_onto_the_speech_dispatcher_range() {
        assert_eq!(spd_volume(1.0), 100);
        assert_eq!(spd_volume(0.5), 0);
        assert_eq!(spd_volume(0.0), -100);
        assert_eq!(spd_volume(7.0), 100);
    }

    #[test]
    fn text_is_passed_after_the_option_terminator() {
        let utterance = NarratorUtterance {
            text: "  -rf joined  ".to_owned(),
            voice: None,
            volume: 1.0,
            rate: 1.0,
        };
        assert_eq!(
            speak_args(&utterance),
            ["-r", "0", "-i", "100", "--", "-rf joined"]
        );
    }
}
