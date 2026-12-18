//! Pure-safe unit tests for toast placement, layout geometry, prompt state machine, and lifecycle.

use super::*;

const HOST: ToastRect = ToastRect {
    x: 100.0,
    y: 120.0,
    width: 1280.0,
    height: 800.0,
};
const SCREEN: ToastRect = ToastRect {
    x: 0.0,
    y: 44.0,
    width: 1512.0,
    height: 910.0,
};

#[test]
fn placement_attaches_to_host_and_falls_back_to_screen() {
    let child =
        resolve_toast_placement_sized(false, Some(HOST), Some(SCREEN), TOAST_WIDTH, TOAST_HEIGHT)
            .unwrap();
    let expected_child_frame = ToastRect {
        x: 100.0 + 1280.0 - TOAST_WIDTH - TOAST_MARGIN,
        y: 120.0 + TOAST_MARGIN,
        width: TOAST_WIDTH,
        height: TOAST_HEIGHT,
    };
    assert_eq!(child, ToastPlacement::ChildOfHost { frame: expected_child_frame });
    assert_eq!(child.frame(), expected_child_frame);

    let hidden = resolve_toast_placement_sized(
        true,
        Some(HOST),
        Some(SCREEN),
        PROMPT_WIDTH,
        PROMPT_HEIGHT,
    )
    .unwrap();
    let expected_hidden_frame = ToastRect {
        x: 1512.0 - PROMPT_WIDTH - TOAST_MARGIN,
        y: 44.0 + TOAST_MARGIN,
        width: PROMPT_WIDTH,
        height: PROMPT_HEIGHT,
    };
    assert_eq!(
        hidden,
        ToastPlacement::StandaloneOnScreen {
            frame: expected_hidden_frame
        }
    );
    assert_eq!(hidden.frame(), expected_hidden_frame);
    assert_eq!(
        resolve_toast_placement_sized(false, None, None, PROMPT_WIDTH, PROMPT_HEIGHT),
        None
    );
}

#[test]
fn prompt_layout_rects_fit_card_bounds_without_button_overlap() {
    let l = PromptLayout::STANDARD;
    for (name, r) in [
        ("medallion", l.medallion),
        ("title", l.title),
        ("title_no_close", l.title_no_close),
        ("pills_row", l.pills_row),
        ("close_btn", l.close_btn),
        ("body", l.body),
        ("status_row", l.status_row),
        ("progress_track", l.progress_track),
        ("primary_btn", l.primary_btn),
        ("full_primary_btn", l.full_primary_btn),
        ("secondary_btn", l.secondary_btn),
    ] {
        assert!(r.width > 0.0 && r.height > 0.0, "{name} must have positive size");
        assert!(r.x >= 0.0 && r.y >= 0.0, "{name} must stay inside left/top");
        assert!(
            r.x + r.width <= PROMPT_WIDTH && r.y + r.height <= PROMPT_HEIGHT,
            "{name} must stay inside card bounds"
        );
    }
    assert!(
        l.primary_btn.x + l.primary_btn.width < l.secondary_btn.x,
        "primary and secondary buttons must have a visible gap"
    );
    assert!(
        l.title.x + l.title.width < l.close_btn.x,
        "title must not overlap close button"
    );
    assert!(
        l.progress_track.y + l.progress_track.height < l.primary_btn.y,
        "progress bar must sit cleanly above buttons"
    );
}

#[test]
fn prompt_layout_hit_testing_matches_buttons_in_both_coordinate_spaces() {
    let l = PromptLayout::STANDARD;
    // Primary button center (top-left and AppKit Y-up).
    assert_eq!(l.hit_test_top_left(130.0, 134.0), PromptHit::PrimaryButton);
    assert_eq!(l.hit_test_appkit(130.0, PROMPT_HEIGHT - 134.0), PromptHit::PrimaryButton);
    // Secondary button center.
    assert_eq!(l.hit_test_top_left(310.0, 134.0), PromptHit::SecondaryButton);
    assert_eq!(l.hit_test_appkit(310.0, PROMPT_HEIGHT - 134.0), PromptHit::SecondaryButton);
    // Close button center.
    assert_eq!(l.hit_test_top_left(354.0, 22.0), PromptHit::CloseButton);
    assert_eq!(l.hit_test_appkit(354.0, PROMPT_HEIGHT - 22.0), PromptHit::CloseButton);
    // Single-button mode spans full width and hides close button when requested.
    assert_eq!(l.hit_test_top_left_for(310.0, 134.0, true, false), PromptHit::PrimaryButton);
    assert_eq!(l.hit_test_top_left_for(354.0, 22.0, true, false), PromptHit::None);
    // Empty card area & button gap.
    assert_eq!(l.hit_test_top_left(254.0, 134.0), PromptHit::None);
    assert_eq!(l.hit_test_top_left(100.0, 75.0), PromptHit::None);
}

#[test]
fn prompt_state_machine_blocks_double_click_and_allows_retry_after_error() {
    let mut sm = PromptStateMachine::new(
        "Phencord Update Available".to_owned(),
        Some("Updating Phencord".to_owned()),
        Some("Update Ready".to_owned()),
        "Ready to update.".to_owned(),
        "Update & Restart".to_owned(),
        Some("Updating...".to_owned()),
    );
    assert!(!sm.is_busy());
    assert!(!sm.is_error());
    assert_eq!(sm.title_text(), "Phencord Update Available");
    assert_eq!(sm.primary_label(), "Update & Restart");
    assert!(sm.show_close());
    assert!(!sm.is_single_button(true));

    // First click transitions Ready -> Busy.
    assert!(sm.on_primary_click());
    assert!(sm.is_busy());
    assert_eq!(sm.title_text(), "Updating Phencord");
    assert_eq!(sm.primary_label(), "Updating...");
    assert_eq!(*sm.progress(), PromptProgress::Indeterminate);

    // Double click while busy MUST be ignored.
    assert!(!sm.on_primary_click());

    // Determinate download update.
    sm.apply_status(
        "Downloading v1.0.2...",
        PromptProgress::Determinate {
            fraction: 0.65,
            meta: Some("65% · 4.2 / 6.5 MB".to_owned()),
        },
        false,
        true,
    );
    assert!(sm.is_busy());
    assert_eq!(sm.body_text(), "Downloading v1.0.2...");

    // Failure transitions to Error and re-enables Retry.
    sm.apply_status("SHA-256 mismatch", PromptProgress::Hidden, true, false);
    assert!(!sm.is_busy());
    assert!(sm.is_error());
    assert_eq!(sm.title_text(), "Phencord Update Available");
    assert_eq!(sm.primary_label(), "Retry Update");
    assert_eq!(sm.body_text(), "SHA-256 mismatch");

    // Retry succeeds and transitions back to Busy -> Complete.
    assert!(sm.on_primary_click());
    assert!(sm.is_busy());
    sm.apply_status("Verified. Restarting Discord...", PromptProgress::Complete, false, true);
    assert!(sm.is_complete());
    assert_eq!(sm.title_text(), "Update Ready");
    assert_eq!(sm.effective_tone(PromptTone::Update), PromptTone::Success);
    assert!(!sm.show_close());
    assert!(sm.is_single_button(true));
    assert_eq!(sm.primary_label(), "Restarting Discord...");
}

#[test]
fn lifecycle_coalesces_plain_toasts_and_protects_active_update_prompt() {
    let mut lc = ToastLifecycle::new();
    let g1 = lc.begin_show_plain().unwrap();
    let g2 = lc.begin_show_plain().unwrap();
    assert_eq!(lc.current_gen(), g2);
    assert!(!lc.should_present(g1));
    assert!(lc.should_present(g2));
    assert!(!lc.should_teardown_for_gen(g1));
    assert!(lc.should_teardown_for_gen(g2));
    assert!(lc.mark_shown(g2, 0x2002, false));
    assert_eq!(lc.active_window(), Some(0x2002));

    // Starting an interactive UpdatePrompt takes priority and blocks transient plain toasts
    // even across `clear_active_window()` tearing down the previous window during `show_on_main`.
    let g_prompt = lc.begin_show_prompt();
    assert_eq!(lc.current_gen(), g_prompt);
    assert_eq!(
        lc.begin_show_plain(),
        None,
        "transient show_update_toast must not clobber a pending UpdatePrompt"
    );
    lc.clear_active_window();
    assert_eq!(
        lc.begin_show_plain(),
        None,
        "tearing down old window during show_on_main must not drop prompt protection"
    );
    assert!(lc.mark_shown(g_prompt, 0x3003, true));
    assert_eq!(
        lc.begin_show_plain(),
        None,
        "transient show_update_toast must not clobber a visible UpdatePrompt"
    );

    // Tearing down the active prompt window itself re-enables plain toasts cleanly.
    lc.clear_active_window();
    assert_eq!(lc.active_window(), None);
    let g_after_teardown = lc
        .begin_show_plain()
        .expect("plain toast allowed after active prompt window is torn down");
    assert!(g_after_teardown > g_prompt);

    // Also test exact fresh-prompt sequence: begin_prompt -> clear_active_window -> mark_shown -> plain rejected -> clear -> plain allowed.
    let g_fresh = lc.begin_show_prompt();
    lc.clear_active_window();
    assert!(lc.mark_shown(g_fresh, 0x4004, true));
    assert_eq!(
        lc.begin_show_plain(),
        None,
        "fresh prompt must remain protected after show_on_main teardown + mark_shown"
    );
    assert_eq!(lc.request_click_dismiss(0x4004), Some(g_fresh));
    assert_eq!(lc.request_click_dismiss(0x4004), None);
    assert!(lc.begin_show_plain().is_some());

    // Explicit mark_prompt_dismissing also releases prompt protection.
    let g_prompt2 = lc.begin_show_prompt();
    assert_eq!(lc.begin_show_plain(), None);
    lc.mark_prompt_dismissing(g_prompt2);
    assert!(lc.begin_show_plain().is_some());

    lc.clear_active_window();
    assert_eq!(lc.active_window(), None);
}
