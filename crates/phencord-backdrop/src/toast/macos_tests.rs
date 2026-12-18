//! macOS runtime unit tests for custom flipped `PhencordToastView`, non-activating `NSPanel`,
//! and offscreen 2x Retina PNG visual proof rendering (NEVER opens a visible window on screen).

use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use super::super::anim::ToastAnimState;
use super::super::layout::{
    PromptHit, PromptLayout, PromptStateMachine, ToastPlacement, ToastRect, PROMPT_HEIGHT,
    PROMPT_WIDTH, TOAST_HEIGHT, TOAST_WIDTH,
};
use super::super::macos_classes::{render_view_to_retina_png, toast_view_class};
use super::super::macos_draw_card::RenderMode;
use super::super::macos_events::{dispatch_click_for_window, toast_view_mouse_down, view_callbacks};
use super::super::macos_objc::{
    class_getMethodImplementation, cls, msg_send, sel, AutoreleasePool, CGPoint, CGRect, Id, Sel,
};
use super::super::macos_window::{
    toast_window_spec, NS_WINDOW_STYLE_BORDERLESS, NS_WINDOW_STYLE_NONACTIVATING_PANEL,
};
use super::super::{DismissKind, PromptHeaderMeta, PromptProgress, PromptTone};
use super::{
    show_update_toast, ActiveContent, ActiveSession, ACTIVE_SESSION, TEST_RENDER_OVERRIDE,
    TOAST_LIFECYCLE,
};

static MACOS_TOAST_TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn macos_toast_view_overrides_flipped_first_mouse_and_mouse_down() {
    // SAFETY: Registers `PhencordToastView` and inspects IMPs on offscreen views without any window.
    unsafe {
        let _pool = AutoreleasePool::new();
        let ns_view_cls = cls(c"NSView");
        assert!(!ns_view_cls.is_null(), "NSView class must exist");
        let view_cls = toast_view_class(view_callbacks());
        assert!(!view_cls.is_null(), "PhencordToastView must register");

        let sel_first = sel(c"acceptsFirstMouse:");
        let sel_down = sel(c"mouseDown:");
        let sel_flip = sel(c"isFlipped");

        assert_ne!(
            class_getMethodImplementation(view_cls, sel_first),
            class_getMethodImplementation(ns_view_cls, sel_first),
            "PhencordToastView must override acceptsFirstMouse:"
        );
        assert_eq!(
            class_getMethodImplementation(view_cls, sel_down),
            toast_view_mouse_down as *const c_void,
            "PhencordToastView mouseDown: must invoke toast_view_mouse_down"
        );

        let frame = CGRect::new(0.0, 0.0, PROMPT_WIDTH, PROMPT_HEIGHT);
        let alloc: Id = msg_send!(view_cls, sel(c"alloc") => Id);
        let view: Id = msg_send!(alloc, sel(c"initWithFrame:"); (frame, CGRect) => Id);
        assert!(!view.is_null());

        let flipped: i8 = msg_send!(view, sel_flip => i8);
        assert_ne!(flipped, 0, "PhencordToastView must be top-left flipped");
        let accepts: i8 = msg_send!(view, sel_first; (ptr::null_mut(), Id) => i8);
        assert_ne!(accepts, 0, "PhencordToastView must accept first mouse click");

        // Exercise `[super updateTrackingAreas]` + NSTrackingArea setup cleanly on an offscreen view.
        msg_send!(view, sel(c"updateTrackingAreas") => ());

        // Unattached mouseDown: handles null window cleanly.
        msg_send!(view, sel_down; (ptr::null_mut(), Id) => ());
        msg_send!(view, sel(c"release") => ());
    }
}

#[test]
fn macos_click_dispatch_routes_update_later_close_and_blocks_plain_toast_clobber() {
    let _serial = MACOS_TOAST_TEST_LOCK.lock().unwrap();
    let l = PromptLayout::STANDARD;
    let fake_win = 0xDEAD_BEEFusize;

    let setup_prompt = |win_id: usize| {
        let update_hits = Arc::new(AtomicUsize::new(0));
        let (dismiss_tx, dismiss_rx) = mpsc::channel::<DismissKind>();
        let (upd_tx, upd_rx) = mpsc::channel::<()>();

        let mut lc = TOAST_LIFECYCLE.lock().unwrap();
        let gen = lc.begin_show_prompt();
        lc.clear_active_window();
        assert!(lc.mark_shown(gen, win_id, true));
        drop(lc);

        let uh = Arc::clone(&update_hits);
        *ACTIVE_SESSION.lock().unwrap() = Some(ActiveSession {
            gen,
            content: ActiveContent::Prompt {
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
                on_update: Arc::new(move || {
                    uh.fetch_add(1, Ordering::SeqCst);
                    let _ = upd_tx.send(());
                }),
                on_dismiss: Arc::new(move |kind| {
                    let _ = dismiss_tx.send(kind);
                }),
            },
            anim: ToastAnimState::new_entering(Instant::now()),
            hover: PromptHit::None,
            resting_frame: ToastRect {
                x: 0.0,
                y: 0.0,
                width: PROMPT_WIDTH,
                height: PROMPT_HEIGHT,
            },
            is_interactive: true,
        });
        (gen, update_hits, upd_rx, dismiss_rx)
    };

    // 1. Primary click fires `on_update` once; double-click is ignored while busy.
    //    Transient `show_update_toast` MUST NOT advance generation or replace the active prompt.
    let (gen1, update_hits, upd_rx, dismiss_rx) = setup_prompt(fake_win);
    show_update_toast("Friend online", "Someone joined");
    assert_eq!(
        TOAST_LIFECYCLE.lock().unwrap().current_gen(),
        gen1,
        "transient show_update_toast must not clobber an active UpdatePrompt"
    );
    let pri_pt = CGPoint {
        x: l.primary_btn.x + l.primary_btn.width * 0.5,
        y: l.primary_btn.y + l.primary_btn.height * 0.5,
    };
    // SAFETY: Null view skips AppKit `setNeedsDisplay:` while exercising live click routing.
    unsafe {
        dispatch_click_for_window(fake_win, ptr::null_mut(), pri_pt);
        dispatch_click_for_window(fake_win, ptr::null_mut(), pri_pt);
    }
    upd_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("on_update callback must fire on Update & Restart click");
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(update_hits.load(Ordering::SeqCst), 1, "double-click must be ignored");

    // 2. Clicking Later fires `on_dismiss(DismissKind::Later)` once; second click is ignored.
    let later_pt = CGPoint {
        x: l.secondary_btn.x + l.secondary_btn.width * 0.5,
        y: l.secondary_btn.y + l.secondary_btn.height * 0.5,
    };
    // SAFETY: Null view tests pure callback & lifecycle routing without opening a window.
    unsafe {
        dispatch_click_for_window(fake_win, ptr::null_mut(), later_pt);
        dispatch_click_for_window(fake_win, ptr::null_mut(), later_pt);
    }
    assert_eq!(
        dismiss_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("on_dismiss(Later) must fire"),
        DismissKind::Later
    );
    assert!(
        dismiss_rx.recv_timeout(Duration::from_millis(60)).is_err(),
        "second Later click must be idempotently ignored"
    );

    // 3. Clicking top-right `×` fires `on_dismiss(DismissKind::Close)` once.
    let (_gen2, _uh2, _urx2, dismiss_rx2) = setup_prompt(fake_win + 1);
    let close_pt = CGPoint {
        x: l.close_btn.x + l.close_btn.width * 0.5,
        y: l.close_btn.y + l.close_btn.height * 0.5,
    };
    // SAFETY: Null view tests `×` close-button callback routing cleanly.
    unsafe {
        dispatch_click_for_window(fake_win + 1, ptr::null_mut(), close_pt);
    }
    assert_eq!(
        dismiss_rx2
            .recv_timeout(Duration::from_secs(2))
            .expect("on_dismiss(Close) must fire"),
        DismissKind::Close
    );

    *ACTIVE_SESSION.lock().unwrap() = None;
    TOAST_LIFECYCLE.lock().unwrap().clear_active_window();
}

#[test]
fn macos_standalone_toast_uses_nonactivating_nspanel() {
    let rect = ToastRect {
        x: 0.0,
        y: 0.0,
        width: TOAST_WIDTH,
        height: TOAST_HEIGHT,
    };
    assert_eq!(
        toast_window_spec(ToastPlacement::ChildOfHost { frame: rect }),
        (c"NSWindow", NS_WINDOW_STYLE_BORDERLESS, false)
    );
    assert_eq!(
        toast_window_spec(ToastPlacement::StandaloneOnScreen { frame: rect }),
        (c"NSPanel", NS_WINDOW_STYLE_NONACTIVATING_PANEL, true)
    );
    assert_eq!(NS_WINDOW_STYLE_NONACTIVATING_PANEL, 1 << 7);

    // SAFETY: Read-only AppKit class hierarchy and selector queries inside an autorelease pool.
    unsafe {
        let _pool = AutoreleasePool::new();
        let panel_cls = cls(c"NSPanel");
        let win_cls = cls(c"NSWindow");
        assert!(!panel_cls.is_null() && !win_cls.is_null());
        let is_sub: i8 = msg_send!(panel_cls, sel(c"isSubclassOfClass:"); (win_cls, Id) => i8);
        assert_ne!(is_sub, 0, "NSPanel must be an NSWindow subclass");
        let responds: i8 = msg_send!(
            panel_cls,
            sel(c"instancesRespondToSelector:");
            (sel(c"setBecomesKeyOnlyIfNeeded:"), Sel)
            => i8
        );
        assert_ne!(
            responds, 0,
            "NSPanel must respond to setBecomesKeyOnlyIfNeeded:"
        );
    }
}

#[test]
fn macos_offscreen_renders_discord_update_popup_ready_and_progress_pngs() {
    let _serial = MACOS_TOAST_TEST_LOCK.lock().unwrap();
    // Render both Ready and Active-Progress states completely offscreen via `cacheDisplayInRect:toBitmapImageRep:`
    // so NO window ever appears on screen. Optionally writes PNGs when PHENCORD_CAPTURE_POPUP_DIR is set.
    let capture_dir = std::env::var_os("PHENCORD_CAPTURE_POPUP_DIR").map(PathBuf::from);
    if let Some(ref dir) = capture_dir {
        let _ = fs::create_dir_all(dir);
    }

    let ready_mode = RenderMode::InteractivePrompt {
        tone: PromptTone::Update,
        title: "Phencord Update Available".to_owned(),
        header_meta: PromptHeaderMeta::VersionTransition {
            current: "v1.0.2".to_owned(),
            target: "v0.1.0 · Beta".to_owned(),
        },
        body: "Download the verified update in place and restart Discord automatically.".to_owned(),
        primary_label: "Update & Restart".to_owned(),
        secondary_label: Some("Later".to_owned()),
        single_button: false,
        show_close: true,
        progress: PromptProgress::Hidden,
        is_busy: false,
        is_error: false,
        is_complete: false,
        hover: PromptHit::None,
        displayed_progress: 0.0,
        shimmer_pos: 0.0,
        icon_bob_px: 0.0,
        medallion_pulse: 0.0,
    };

    let prog_state = PromptProgress::Determinate {
        fraction: 0.65,
        meta: Some("65% · 4.2 / 6.5 MB".to_owned()),
    };
    let anim = ToastAnimState::settled(&prog_state);
    let progress_mode = RenderMode::InteractivePrompt {
        tone: PromptTone::Update,
        title: "Updating Phencord".to_owned(),
        header_meta: PromptHeaderMeta::VersionTransition {
            current: "v1.0.2".to_owned(),
            target: "v0.1.0 · Beta".to_owned(),
        },
        body: "Downloading verified update...".to_owned(),
        primary_label: "Updating...".to_owned(),
        secondary_label: Some("Later".to_owned()),
        single_button: false,
        show_close: true,
        progress: prog_state,
        is_busy: true,
        is_error: false,
        is_complete: false,
        hover: PromptHit::None,
        displayed_progress: anim.displayed_progress,
        shimmer_pos: anim.shimmer_pos,
        icon_bob_px: 0.8,
        medallion_pulse: 0.6,
    };

    let complete_mode = RenderMode::InteractivePrompt {
        tone: PromptTone::Success,
        title: "Update Ready".to_owned(),
        header_meta: PromptHeaderMeta::VersionTransition {
            current: "v1.0.2".to_owned(),
            target: "v0.1.0 · Beta".to_owned(),
        },
        body: "Verified. Restarting Discord...".to_owned(),
        primary_label: "Restarting Discord...".to_owned(),
        secondary_label: None,
        single_button: true,
        show_close: false,
        progress: PromptProgress::Complete,
        is_busy: true,
        is_error: false,
        is_complete: true,
        hover: PromptHit::None,
        displayed_progress: 1.0,
        shimmer_pos: 0.0,
        icon_bob_px: 0.0,
        medallion_pulse: 0.0,
    };

    let warning_mode = RenderMode::InteractivePrompt {
        tone: PromptTone::Warning,
        title: "Discord Phoenix Updated".to_owned(),
        header_meta: PromptHeaderMeta::StatusBadges {
            subject: "Phoenix 2.0.101686".to_owned(),
            status: "No patch yet".to_owned(),
        },
        body: "Some hooks did not apply (Access Gate). No Phencord patch is out yet.".to_owned(),
        primary_label: "Check Again".to_owned(),
        secondary_label: Some("Got it".to_owned()),
        single_button: false,
        show_close: true,
        progress: PromptProgress::Hidden,
        is_busy: false,
        is_error: false,
        is_complete: false,
        hover: PromptHit::None,
        displayed_progress: 0.0,
        shimmer_pos: 0.0,
        icon_bob_px: 0.0,
        medallion_pulse: 0.0,
    };

    let all_good_mode = RenderMode::InteractivePrompt {
        tone: PromptTone::Success,
        title: "Discord 2.0.101686 Supported".to_owned(),
        header_meta: PromptHeaderMeta::StatusBadges {
            subject: "Phoenix 2.0.101686".to_owned(),
            status: "All hooks active".to_owned(),
        },
        body: "All 7 Phencord hooks loaded cleanly on this Discord build.".to_owned(),
        primary_label: "Got it".to_owned(),
        secondary_label: None,
        single_button: true,
        show_close: true,
        progress: PromptProgress::Hidden,
        is_busy: false,
        is_error: false,
        is_complete: false,
        hover: PromptHit::None,
        displayed_progress: 0.0,
        shimmer_pos: 0.0,
        icon_bob_px: 0.0,
        medallion_pulse: 0.0,
    };

    let pre_wait_mode = RenderMode::InteractivePrompt {
        tone: PromptTone::Warning,
        title: "New Discord Build Out".to_owned(),
        header_meta: PromptHeaderMeta::StatusBadges {
            subject: "Phoenix 2.0.102000".to_owned(),
            status: "Wait for patch".to_owned(),
        },
        body: "Discord 2.0.102000 is available, but no Phencord patch supports it yet. Hold off updating Discord."
            .to_owned(),
        primary_label: "Check Again".to_owned(),
        secondary_label: Some("Got it".to_owned()),
        single_button: false,
        show_close: true,
        progress: PromptProgress::Hidden,
        is_busy: false,
        is_error: false,
        is_complete: false,
        hover: PromptHit::None,
        displayed_progress: 0.0,
        shimmer_pos: 0.0,
        icon_bob_px: 0.0,
        medallion_pulse: 0.0,
    };

    // SAFETY: Offscreen `NSView` + `NSBitmapImageRep` capture inside an autorelease pool; zero windows opened.
    unsafe {
        let _pool = AutoreleasePool::new();
        let view_cls = toast_view_class(view_callbacks());
        let frame = CGRect::new(0.0, 0.0, PROMPT_WIDTH, PROMPT_HEIGHT);
        let alloc: Id = msg_send!(view_cls, sel(c"alloc") => Id);
        let view: Id = msg_send!(alloc, sel(c"initWithFrame:"); (frame, CGRect) => Id);
        assert!(!view.is_null());

        for (fname, mode) in [
            ("update-popup-ready.png", ready_mode),
            ("update-popup-progress.png", progress_mode),
            ("update-popup-complete.png", complete_mode),
            ("update-popup-warning.png", warning_mode),
            ("update-popup-all-good.png", all_good_mode),
            ("update-popup-pre-wait.png", pre_wait_mode),
        ] {
            *TEST_RENDER_OVERRIDE.lock().unwrap() = Some(mode);
            let png = render_view_to_retina_png(view, PROMPT_WIDTH, PROMPT_HEIGHT)
                .expect("offscreen Retina PNG render must succeed");
            assert!(png.len() > 2048, "PNG {fname} unexpectedly tiny ({} bytes)", png.len());
            assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n", "{fname} must be valid PNG");
            // Check 2x Retina IHDR dimensions: 376*2 = 752, 164*2 = 328.
            let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
            let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
            assert_eq!((w, h), (752, 328), "expected 2x Retina dimensions for {fname}");
            if let Some(ref dir) = capture_dir {
                fs::write(dir.join(fname), &png).unwrap();
            }
        }
        *TEST_RENDER_OVERRIDE.lock().unwrap() = None;
        msg_send!(view, sel(c"release") => ());
    }
}
