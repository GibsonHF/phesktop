//! Windows toast unit tests covering active update-prompt protection without spawning a window.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::super::anim::ToastAnimState;
use super::super::layout::{
    PromptHit, PromptStateMachine, PROMPT_HEIGHT, PROMPT_WIDTH,
};
use super::super::{PromptHeaderMeta, PromptTone};
use super::{
    session_lock, show_update_toast, try_replace_with_plain_toast, WinContent, WinSession,
};

static WIN_TOAST_TEST_LOCK: Mutex<()> = Mutex::new(());

fn sample_prompt_session() -> WinSession {
    WinSession {
        content: WinContent::Prompt {
            tone: PromptTone::Update,
            header_meta: PromptHeaderMeta::VersionTransition {
                current: "v1.0.1".to_owned(),
                target: "v0.1.0 · Beta".to_owned(),
            },
            secondary_label: Some("Later".to_owned()),
            primary_dismisses: false,
            sm: Box::new(PromptStateMachine::new(
                "Phencord Update Available".to_owned(),
                Some("Updating Phencord".to_owned()),
                Some("Update Ready".to_owned()),
                "Ready".to_owned(),
                "Update & Restart".to_owned(),
                Some("Updating...".to_owned()),
            )),
            on_update: Arc::new(|| {}),
            on_dismiss: Arc::new(|_| {}),
        },
        anim: ToastAnimState::new_entering(Instant::now()),
        hover: PromptHit::None,
        pressed: PromptHit::None,
        tracking_mouse: false,
        resting_x: 0,
        resting_y: 0,
        width_px: PROMPT_WIDTH as i32,
        height_px: PROMPT_HEIGHT as i32,
        dpi: 96,
    }
}

#[test]
fn windows_show_update_toast_does_not_clobber_active_prompt_and_resumes_after_exit() {
    let _serial = WIN_TOAST_TEST_LOCK.lock().unwrap();

    // 1. Direct `show_update_toast` must return early without overwriting an active prompt
    //    (and without spawning the Win32 worker thread).
    *session_lock().lock().unwrap() = Some(sample_prompt_session());
    show_update_toast("Friend online", "Someone joined");
    {
        let guard = session_lock().lock().unwrap();
        let sess = guard.as_ref().expect("active prompt must remain installed");
        assert!(
            sess.is_interactive(),
            "transient show_update_toast must not clobber an active UpdatePrompt"
        );
    }

    // 2. Helper rejects plain toast while prompt is active, then accepts once prompt is exiting.
    let mut slot = Some(sample_prompt_session());
    assert!(
        !try_replace_with_plain_toast(&mut slot, "Alert", "Body"),
        "non-exiting prompt must block transient plain toast"
    );
    assert!(slot.as_ref().unwrap().is_interactive());

    assert!(slot.as_mut().unwrap().anim.start_exit(Instant::now()));
    assert!(
        try_replace_with_plain_toast(&mut slot, "Alert", "Body"),
        "exiting prompt must allow subsequent plain toast"
    );
    assert!(!slot.as_ref().unwrap().is_interactive());

    *session_lock().lock().unwrap() = None;
}
