//! Unit tests for `UiText` (plain-color detection, run proportion spreading, id path,
//! ancestor divs, and per-run text colouring).

use super::{same_color, spread_runs, TextContext, UiText};
use super::{
    MODEL_RUNS_LEN_OFF, MODEL_RUNS_PTR_OFF, MODEL_TEXT_OFF, RUN_COLOR_OFF, RUN_LEN_OFF, RUN_SIZE,
};
use crate::plugins::api::UiColor;
use crate::theme_hook::rgba_u32_to_hsla;
use crate::ui_tap::TapSyms;

unsafe extern "C" fn no_interactivity(_: *mut u8) -> *mut u8 {
    std::ptr::null_mut()
}

static SYMS: TapSyms = TapSyms {
    div_layout: 0,
    text_model: None,
    text_runs_off: 0xd8,
    div_interactivity: no_interactivity,
    element_id_off: 0,
    style_off: 0,
    automation_id_off: None,
    display_off: None,
    background_off: None,
    style: None,
    mouse_down_vec_off: None,
    mouse_up_vec_off: None,
    click_vec_off: None,
    aux_click_vec_off: None,
    app_propagate_off: None,
    hitbox_is_hovered: None,
    window_id_stack_off: None,
    occlude_off: None,
};

static SYMS_SHIFTED: TapSyms = TapSyms {
    text_runs_off: 0xd0,
    ..SYMS
};

#[test]
fn model_offsets_follow_the_runs_offset_of_the_build() {
    let text_str = "typing";
    let mut buf = vec![0u8; RUN_SIZE];
    buf[RUN_LEN_OFF..RUN_LEN_OFF + 8].copy_from_slice(&text_str.len().to_ne_bytes());
    let mut model = [0u8; 0x100];
    let ptr = buf.as_mut_ptr() as usize;
    model[0xd0..0xd8].copy_from_slice(&ptr.to_ne_bytes());
    model[0xd8..0xe0].copy_from_slice(&1usize.to_ne_bytes());
    let ss = [0x18u64, text_str.as_ptr() as u64, text_str.len() as u64];
    for (k, w) in ss.into_iter().enumerate() {
        model[0xe0 + k * 8..0xe0 + k * 8 + 8].copy_from_slice(&w.to_ne_bytes());
    }
    // SAFETY: `buf` and `model` stay live across the checks.
    let text = unsafe {
        UiText::new(model.as_mut_ptr(), &SYMS_SHIFTED, &[], None, TextContext::default())
    };
    assert_eq!(text.text(), "typing");
    assert_eq!(text.runs(), 1);
    assert_eq!(text.run_range(0), Some(0..6));
}

/// `drawn_in(plain)` over a model whose runs are drawn in `runs`.
fn runs_in(runs: &[[f32; 4]], plain: &[[f32; 4]]) -> bool {
    let mut buf = vec![0u8; RUN_SIZE * runs.len()];
    for (i, c) in runs.iter().enumerate() {
        let at = i * RUN_SIZE + RUN_COLOR_OFF;
        for (k, part) in c.iter().enumerate() {
            buf[at + k * 4..at + k * 4 + 4].copy_from_slice(&part.to_ne_bytes());
        }
    }
    let mut model = vec![0u8; 0x100];
    let ptr = buf.as_mut_ptr() as usize;
    model[MODEL_RUNS_PTR_OFF..MODEL_RUNS_PTR_OFF + 8].copy_from_slice(&ptr.to_ne_bytes());
    model[MODEL_RUNS_LEN_OFF..MODEL_RUNS_LEN_OFF + 8].copy_from_slice(&runs.len().to_ne_bytes());
    // SAFETY: `model` holds `runs.len()` runs at `buf`, both live through the call.
    let text = unsafe { UiText::new(model.as_mut_ptr(), &SYMS, &[], None, TextContext::default()) };
    text.drawn_in(plain)
}

fn build_multi_run_model(text: &str, run_lens: &[usize], initial_color: [f32; 4]) -> (Vec<u8>, [u8; 0x100]) {
    let mut buf = vec![0u8; RUN_SIZE * run_lens.len()];
    for (i, &len) in run_lens.iter().enumerate() {
        let at = i * RUN_SIZE;
        for (k, part) in initial_color.iter().enumerate() {
            buf[at + RUN_COLOR_OFF + k * 4..at + RUN_COLOR_OFF + k * 4 + 4]
                .copy_from_slice(&part.to_ne_bytes());
        }
        buf[at + RUN_LEN_OFF..at + RUN_LEN_OFF + 8].copy_from_slice(&len.to_ne_bytes());
    }
    let mut model = [0u8; 0x100];
    let ptr = buf.as_mut_ptr() as usize;
    model[MODEL_RUNS_PTR_OFF..MODEL_RUNS_PTR_OFF + 8].copy_from_slice(&ptr.to_ne_bytes());
    model[MODEL_RUNS_LEN_OFF..MODEL_RUNS_LEN_OFF + 8].copy_from_slice(&run_lens.len().to_ne_bytes());
    let ss = [0x18u64, text.as_ptr() as u64, text.len() as u64];
    for (k, w) in ss.into_iter().enumerate() {
        model[MODEL_TEXT_OFF + k * 8..MODEL_TEXT_OFF + k * 8 + 8]
            .copy_from_slice(&w.to_ne_bytes());
    }
    (buf, model)
}

fn read_run_color(buf: &[u8], i: usize) -> [f32; 4] {
    let at = i * RUN_SIZE + RUN_COLOR_OFF;
    // SAFETY: `buf` holds at least `i + 1` runs of `RUN_SIZE`.
    unsafe { buf.as_ptr().add(at).cast::<[f32; 4]>().read_unaligned() }
}

#[test]
fn per_run_color_reads_ranges_and_mutates_only_selected_run() {
    let text_str = "Ally and Bob are typing...";
    let lens = [4usize, 5, 3, 14]; // "Ally", " and ", "Bob", " are typing..."
    let init = [0.0, 0.0, 0.9, 1.0];
    let (mut buf, mut model) = build_multi_run_model(text_str, &lens, init);
    // Point model runs at `buf` after move.
    let ptr = buf.as_mut_ptr() as usize;
    model[MODEL_RUNS_PTR_OFF..MODEL_RUNS_PTR_OFF + 8].copy_from_slice(&ptr.to_ne_bytes());

    {
        // SAFETY: `buf` and `model` stay live across `ui_text`.
        let mut ui_text =
            unsafe { UiText::new(model.as_mut_ptr(), &SYMS, &[], None, TextContext::default()) };
        assert_eq!(ui_text.runs(), 4);
        assert_eq!(ui_text.run_range(0), Some(0..4));
        assert_eq!(ui_text.run_range(1), Some(4..9));
        assert_eq!(ui_text.run_range(2), Some(9..12));
        assert_eq!(ui_text.run_range(3), Some(12..26));
        assert_eq!(ui_text.run_range(4), None);
        assert_eq!(&ui_text.text()[ui_text.run_range(0).unwrap()], "Ally");
        assert_eq!(&ui_text.text()[ui_text.run_range(2).unwrap()], "Bob");

        assert!(ui_text.set_run_color(0, UiColor::Rgb(0x2ecc71)));
        assert!(ui_text.set_run_color(2, UiColor::Rgb(0x3498db)));
        assert!(!ui_text.set_run_color(4, UiColor::Rgb(0xe74c3c)));
    }

    assert!(same_color(read_run_color(&buf, 0), rgba_u32_to_hsla(0x2ecc_71ff)));
    assert!(same_color(read_run_color(&buf, 1), init));
    assert!(same_color(read_run_color(&buf, 2), rgba_u32_to_hsla(0x3498_dbff)));
    assert!(same_color(read_run_color(&buf, 3), init));
}

#[test]
fn run_range_rejects_non_char_boundaries_and_overflow() {
    // "é" is 2 UTF-8 bytes; splitting at byte 1 is not a valid char boundary.
    let text_str = "éx";
    let (mut buf, mut model) = build_multi_run_model(text_str, &[1, 2], [0.0; 4]);
    let ptr = buf.as_mut_ptr() as usize;
    model[MODEL_RUNS_PTR_OFF..MODEL_RUNS_PTR_OFF + 8].copy_from_slice(&ptr.to_ne_bytes());
    // SAFETY: `buf` and `model` stay live across `ui_text`.
    let ui_text =
        unsafe { UiText::new(model.as_mut_ptr(), &SYMS, &[], None, TextContext::default()) };
    assert_eq!(ui_text.run_range(0), None);
    assert_eq!(ui_text.run_range(1), None);

    // Run lengths exceeding text length must return `None`.
    let (mut buf2, mut model2) = build_multi_run_model("hi", &[1, 5], [0.0; 4]);
    let ptr2 = buf2.as_mut_ptr() as usize;
    model2[MODEL_RUNS_PTR_OFF..MODEL_RUNS_PTR_OFF + 8].copy_from_slice(&ptr2.to_ne_bytes());
    // SAFETY: `buf2` and `model2` stay live across `ui_text2`.
    let ui_text2 =
        unsafe { UiText::new(model2.as_mut_ptr(), &SYMS, &[], None, TextContext::default()) };
    assert_eq!(ui_text2.run_range(0), Some(0..1));
    assert_eq!(ui_text2.run_range(1), None);
}

#[test]
fn a_text_is_plain_only_when_every_run_has_a_plain_colour() {
    let (white, grey) = ([0.0, 0.0, 1.0, 1.0], [0.6458, 0.0408, 0.6157, 1.0]);
    let role = [0.0156, 0.7808, 0.5706, 1.0];
    let plain = [white, grey];
    assert!(runs_in(&[white], &plain));
    assert!(runs_in(&[grey, white], &plain));
    assert!(!runs_in(&[role], &plain));
    assert!(!runs_in(&[white, role], &plain));
    assert!(!runs_in(&[role, grey], &plain));
    assert!(!runs_in(&[], &plain));
    assert!(!runs_in(&[white], &[]));
}

#[test]
fn colours_match_up_to_rounding() {
    let grey = [0.667, 0.043, 0.955, 1.0];
    assert!(same_color(grey, [0.6671, 0.0431, 0.9549, 1.0]));
    assert!(same_color([0.0, 0.0, 0.5, 1.0], [0.7, 0.001, 0.5, 1.0]));
    assert!(same_color([0.0005, 0.6, 0.5, 1.0], [0.9995, 0.6, 0.5, 1.0]));
    assert!(!same_color(grey, [0.404, 0.632, 0.490, 1.0]));
    assert!(!same_color(grey, [0.667, 0.043, 0.955, 0.5]));
    assert!(!same_color([0.2, 0.6, 0.5, 1.0], [0.25, 0.6, 0.5, 1.0]));
    assert!(!same_color([0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.0, 1.0]));
    assert!(!same_color(grey, [0.667, 0.8, 0.955, 1.0]));
}

#[test]
fn single_run_takes_the_whole_text() {
    assert_eq!(spread_runs(&[5], "longer text"), Some(vec![11]));
    assert_eq!(spread_runs(&[5], ""), Some(vec![0]));
}

#[test]
fn several_runs_keep_proportions_on_char_boundaries() {
    assert_eq!(spread_runs(&[2, 2], "abcdef"), Some(vec![3, 3]));
    let lens = spread_runs(&[1, 3], "привет").unwrap();
    assert_eq!(lens.iter().sum::<usize>(), "привет".len());
    let mut at = 0;
    for len in &lens {
        assert!(*len > 0);
        at += len;
        assert!("привет".is_char_boundary(at));
    }
}

#[test]
fn refuses_when_runs_cannot_each_get_a_character() {
    assert_eq!(spread_runs(&[1, 1, 1], "ab"), None);
    assert_eq!(spread_runs(&[], "ab"), None);
    assert_eq!(spread_runs(&[0, 0], "ab"), None);
}

#[test]
fn id_path_yields_names_and_preserves_unnamed_entries_in_both_directions() {
    let shared = |s: &str| [0x18u64, s.as_ptr() as u64, s.len() as u64];
    let mut inner = [0u64; 2 + 4 * 5];
    let set_named_int = |buf: &mut [u64], idx: usize, name: &str, num: u64| {
        let at = 2 + idx * 5;
        buf[at] = 5;
        buf[at + 1] = num;
        buf[at + 2..at + 5].copy_from_slice(&shared(name));
    };
    set_named_int(&mut inner, 0, "{}/reveal", 1);
    set_named_int(&mut inner, 1, "el", 1);
    set_named_int(&mut inner, 3, "el", 2);
    let gid = [inner.as_ptr() as u64, 4];
    let mut model = [0u8; 0x100];
    // SAFETY: `gid` points to a valid `Arc<[ElementId]>` over `inner`, live through the test.
    let path = unsafe { crate::ui_tap::raw::IdPath::read(gid.as_ptr().cast()) };
    // SAFETY: `model` is a live buffer; `id_path` only reads `path`.
    let text = unsafe { UiText::new(model.as_mut_ptr(), &SYMS, &[], path, TextContext::default()) };
    let expected = [Some("{}/reveal"), Some("el"), None, Some("el")];
    assert_eq!(text.id_path().len(), 4);
    assert_eq!(text.id_path().collect::<Vec<_>>(), expected);
    assert_eq!(
        text.id_path().rev().collect::<Vec<_>>(),
        expected.into_iter().rev().collect::<Vec<_>>()
    );
    // SAFETY: `model` is a live buffer and there is no id path.
    let empty = unsafe { UiText::new(model.as_mut_ptr(), &SYMS, &[], None, TextContext::default()) };
    assert_eq!(empty.id_path().len(), 0);
    assert_eq!(empty.id_path().next_back(), None);
}

#[test]
fn ancestor_divs_yields_id_names_and_labels_nearest_first() {
    static LABEL_SYMS: TapSyms = TapSyms {
        div_layout: 0,
        text_model: None,
        text_runs_off: 0xd8,
        div_interactivity: no_interactivity,
        element_id_off: 0,
        style_off: 0,
        automation_id_off: Some(0x28),
        display_off: None,
        background_off: None,
        style: None,
        mouse_down_vec_off: None,
        mouse_up_vec_off: None,
        click_vec_off: None,
        aux_click_vec_off: None,
        app_propagate_off: None,
        hitbox_is_hovered: None,
        window_id_stack_off: None,
        occlude_off: None,
    };
    let shared = |s: &str| [0x18u64, s.as_ptr() as u64, s.len() as u64];
    let make_inter = |name: Option<&str>, label: Option<&str>| {
        let mut buf = [0u8; 0x60];
        buf[0] = 0xff;
        buf[0x28] = 0xff;
        buf[0x40] = 0xff;
        if let Some(n) = name {
            let words = buf.as_mut_ptr().cast::<u64>();
            // SAFETY: `buf` is 0x60 bytes, writing 40-byte NamedInteger at 0.
            unsafe {
                words.write_unaligned(5);
                words.add(1).write_unaligned(42);
                let ss = shared(n);
                for (k, w) in ss.into_iter().enumerate() {
                    words.add(2 + k).write_unaligned(w);
                }
            }
        }
        if let Some(l) = label {
            let ss = shared(l);
            // SAFETY: `buf` is 0x60 bytes, writing 24-byte SharedString at 0x40.
            unsafe {
                let words = buf.as_mut_ptr().add(0x40).cast::<u64>();
                for (k, w) in ss.into_iter().enumerate() {
                    words.add(k).write_unaligned(w);
                }
            }
        }
        buf
    };
    let mut inner_unnamed = make_inter(None, None);
    let mut el_named = make_inter(Some("el"), Some("Bob"));
    let mut body_el = make_inter(Some("el"), None);
    let inters = [
        inner_unnamed.as_mut_ptr(),
        el_named.as_mut_ptr(),
        body_el.as_mut_ptr(),
    ];
    let mut model = [0u8; 0x100];
    // SAFETY: `model` and `inters` are live valid buffers for the call.
    let text = unsafe {
        UiText::new(
            model.as_mut_ptr(),
            &LABEL_SYMS,
            &inters,
            None,
            TextContext::default(),
        )
    };
    assert_eq!(
        text.ancestor_divs().collect::<Vec<_>>(),
        vec![(None, None), (Some("el"), Some("Bob")), (Some("el"), None)]
    );
}
