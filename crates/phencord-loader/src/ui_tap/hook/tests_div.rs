//! Real-`Div` byte-buffer tests for `before_div_with`: raw `SmallVec` children count wiring and
//! per-ordinal `element_key` separation for learned `ParentOf` containers.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use super::text_hook::text_ancestors;
use super::{before_div_with, PopGuard, LOCAL, STACK};
use crate::plugins::api::UiTarget;
use crate::plugins::UiPlugin;
use crate::ui_tap::table::{id_key, path_key, Table};
use crate::ui_tap::{TapSyms, GENERATION, TABLE};

unsafe extern "C" fn embedded_inter(div: *mut u8) -> *mut u8 {
    // SAFETY: test `Div` buffers store their fake `Interactivity` at `+0x90`.
    unsafe { div.add(0x90) }
}

static SYMS: TapSyms = TapSyms {
    div_layout: 0,
    text_model: None,
    text_runs_off: 0xd8,
    div_interactivity: embedded_inter,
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

fn make_div(name: Option<&str>, label: Option<&str>, children: usize) -> [u8; 0x100] {
    let mut buf = [0u8; 0x100];
    // SmallVec<[AnyElement; 2]> at +0x40: inline cap at +0x80 (<= 2), or heap len at +0x48 with cap > 2.
    // SAFETY: `buf` is 0x100 bytes; all writes stay inside `+0x40..+0xf0`.
    unsafe {
        if children <= 2 {
            buf.as_mut_ptr().add(0x80).cast::<usize>().write_unaligned(children);
        } else {
            buf.as_mut_ptr().add(0x80).cast::<usize>().write_unaligned(8);
            buf.as_mut_ptr().add(0x48).cast::<usize>().write_unaligned(children);
        }
        let inter = buf.as_mut_ptr().add(0x90);
        *inter = 0xff;
        *inter.add(0x28) = 0xff;
        *inter.add(0x40) = 0xff;
        if let Some(n) = name {
            let words = inter.cast::<u64>();
            words.write_unaligned(2); // ElementId::Name
            words.add(1).write_unaligned(0x18);
            words.add(2).write_unaligned(n.as_ptr() as u64);
            words.add(3).write_unaligned(n.len() as u64);
        }
        if let Some(l) = label {
            let words = inter.add(0x40).cast::<u64>();
            words.write_unaligned(0x18);
            words.add(1).write_unaligned(l.as_ptr() as u64);
            words.add(2).write_unaligned(l.len() as u64);
        }
    }
    buf
}

fn enter(div: &mut [u8; 0x100]) -> PopGuard {
    let closure = [div.as_mut_ptr() as usize, 0, 0];
    // SAFETY: `div` holds a valid test `Div` + `Interactivity` and `closure` has null global id.
    let pushed = unsafe { before_div_with(ptr::null_mut::<c_void>(), closure.as_ptr(), &SYMS) };
    assert!(pushed);
    PopGuard
}

#[test]
fn before_div_and_text_ancestors_wire_raw_children_len_into_text_context() {
    let _g = crate::ui_tap::refresh::tests::setup(Some(true), Some(true));
    let plugins = vec![UiPlugin {
        index: 1,
        id: "irc",
        targets: &[],
        text_scopes: &[UiTarget::Id("el"), UiTarget::Id("member")],
    }];
    *TABLE.write().unwrap_or_else(PoisonError::into_inner) =
        Some(Arc::new(Table::new(plugins, Arc::default())));
    GENERATION.fetch_add(1, Ordering::AcqRel);
    STACK.with_borrow_mut(Vec::clear);

    // Compact attachment reply: 5-child author at ordinal 2 matches, 1-child button does not.
    let mut body = make_div(Some("el"), None, 5);
    let _g_body = enter(&mut body);
    let mut bg = make_div(None, None, 0);
    drop(enter(&mut bg));
    let mut erin = make_div(Some("el"), Some("Erin"), 5);
    {
        let _g_erin = enter(&mut erin);
        let (_, _, ctx) = text_ancestors();
        assert!(ctx.is_reply_author && ctx.div_ordinal == 2 && ctx.text_ordinal == 1);
    }
    drop(_g_body);

    // Grouped empty-content button (1 child at ordinal 2) must NOT be flagged as reply author.
    let mut body2 = make_div(Some("el"), None, 2);
    let _g_body2 = enter(&mut body2);
    let mut bg2 = make_div(None, None, 0);
    drop(enter(&mut bg2));
    let mut btn = make_div(Some("el"), Some("EmptyBtn1"), 1);
    {
        let _g_btn = enter(&mut btn);
        let (_, _, ctx) = text_ancestors();
        assert!(!ctx.is_reply_author && ctx.div_ordinal == 2);
    }
    drop(_g_body2);

    // Compact text reply: 0-child spine at ordinal 2 followed by 5-child author at ordinal 3.
    let mut body3 = make_div(Some("el"), None, 3);
    let _g_body3 = enter(&mut body3);
    let mut bg3 = make_div(None, None, 0);
    drop(enter(&mut bg3));
    let mut spine = make_div(Some("el"), Some("Jump To Reply"), 0);
    drop(enter(&mut spine));
    let mut ally = make_div(Some("el"), Some("@Ally"), 5);
    {
        let _g_ally = enter(&mut ally);
        let (_, _, ctx) = text_ancestors();
        assert!(ctx.is_reply_author && ctx.div_ordinal == 3);
    }
    drop(_g_body3);
}

/// Catches H11: `before_div_with` must pass `meta.ordinal` (not `0`) into `element_key` so a
/// `ParentOf` container learned under unnamed child ordinal 2 does not collide with ordinal 1.
#[test]
fn before_div_distinguishes_unnamed_siblings_by_ordinal_for_learned_containers() {
    const INNER: UiTarget = UiTarget::Id("target-child");
    const CONTAINER: UiTarget = UiTarget::ParentOf(&INNER);

    let _g = crate::ui_tap::refresh::tests::setup(Some(true), Some(true));
    let plugins = vec![UiPlugin {
        index: 1,
        id: "parent-of-test",
        targets: &[CONTAINER],
        text_scopes: &[],
    }];
    *TABLE.write().unwrap_or_else(PoisonError::into_inner) =
        Some(Arc::new(Table::new(plugins, Arc::default())));
    GENERATION.fetch_add(1, Ordering::AcqRel);
    STACK.with_borrow_mut(Vec::clear);
    LOCAL.with_borrow_mut(|l| l.learned = Default::default());

    let mut root = make_div(Some("root"), None, 2);
    let _g_root = enter(&mut root);
    let mut first = make_div(None, None, 0);
    drop(enter(&mut first));
    let mut second = make_div(None, None, 1);
    {
        let _g_second = enter(&mut second);
        let mut target = make_div(Some("target-child"), None, 0);
        drop(enter(&mut target));
    }
    drop(_g_root);

    let root_key = id_key("root", None);
    let (ord0, ord1, ord2) = LOCAL.with_borrow(|l| {
        (
            l.learned.get(path_key(root_key, 0)).is_some(),
            l.learned.get(path_key(root_key, 1)).is_some(),
            l.learned.get(path_key(root_key, 2)).is_some(),
        )
    });
    assert!(!ord0, "ordinal 0 must not be learned for child 2");
    assert!(!ord1, "unnamed sibling at ordinal 1 must not inherit ordinal 2's learned hit");
    assert!(ord2, "unnamed container at ordinal 2 must be learned under its own ordinal");
}

#[test]
fn window_id_stack_reads_inline_and_heap_smallvec_and_rejects_corrupt_len() {
    use crate::ui_tap::raw::IdPath;

    let name = "leyline::hosted::role_dot::RoleDot";
    // Inline SmallVec<[ElementId; 32]> at offset 0x40 inside fake Window buffer.
    let mut win = vec![0u8; 0x600];
    let sv = win.as_mut_ptr().wrapping_add(0x40);
    // SAFETY: `win` is 0x600 bytes; writing 2 ElementIds (0x50 bytes) + cap=2 at +0x500 stays inside.
    unsafe {
        let e0 = sv.cast::<u64>();
        e0.write_unaligned(5); // ElementId::NamedInteger("el", 42)
        e0.add(1).write_unaligned(42);
        e0.add(2).write_unaligned(0x18);
        e0.add(3).write_unaligned("el".as_ptr() as u64);
        e0.add(4).write_unaligned(2);

        let e1 = sv.add(0x28).cast::<u64>();
        e1.write_unaligned(2); // ElementId::Name(name)
        e1.add(1).write_unaligned(0x18);
        e1.add(2).write_unaligned(name.as_ptr() as u64);
        e1.add(3).write_unaligned(name.len() as u64);

        sv.add(0x500).cast::<usize>().write_unaligned(2);
    }
    // SAFETY: `win` holds a valid fake SmallVec at offset 0x40.
    let path = unsafe { IdPath::from_window_stack(win.as_ptr(), 0x40) }.expect("inline stack");
    assert_eq!(path.len(), 2);
    // SAFETY: `win` outlives `path`.
    let got = unsafe { path.get(1) }.expect("entry 1");
    assert_eq!(got.name, name);

    // Heap mode (`cap = 64 > 32`) with valid `len <= cap`, then corrupt `len > cap`.
    let mut heap_buf = vec![0u8; 0x50];
    // SAFETY: copying the 2 synthetic ElementId entries into `heap_buf`.
    unsafe {
        ptr::copy_nonoverlapping(sv, heap_buf.as_mut_ptr(), 0x50);
        sv.cast::<*const u8>().write_unaligned(heap_buf.as_ptr());
        sv.add(8).cast::<usize>().write_unaligned(2);
        sv.add(0x500).cast::<usize>().write_unaligned(64);
    }
    // SAFETY: `win` and `heap_buf` are live.
    let heap_path = unsafe { IdPath::from_window_stack(win.as_ptr(), 0x40) }.expect("heap stack");
    assert_eq!(heap_path.len(), 2);
    // SAFETY: `heap_buf` outlives `heap_path`.
    assert_eq!(unsafe { heap_path.get(1) }.map(|e| e.name), Some(name));

    // Corrupt `len > cap` must be rejected.
    // SAFETY: writing `len = 99 > cap = 64` at `+8`.
    unsafe { sv.add(8).cast::<usize>().write_unaligned(99) };
    // SAFETY: `win` is live.
    assert!(unsafe { IdPath::from_window_stack(win.as_ptr(), 0x40) }.is_none());
}

fn write_name_id(dst: *mut u8, name: &str) {
    // SAFETY: caller provides a 40-byte `ElementId` slot at `dst`.
    unsafe {
        let w = dst.cast::<u64>();
        w.write_unaligned(2); // ElementId::Name
        w.add(1).write_unaligned(0x18);
        w.add(2).write_unaligned(name.as_ptr() as u64);
        w.add(3).write_unaligned(name.len() as u64);
    }
}

fn build_gid_arc(names: &[&str]) -> Vec<u64> {
    let mut inner = vec![0u64; 2 + names.len() * 5];
    for (idx, name) in names.iter().enumerate() {
        write_name_id(inner[2 + idx * 5..].as_mut_ptr().cast(), name);
    }
    inner
}

/// Regression test for wrapper-depth deduplication across an anonymous `Div` + named child `Div`,
/// and for `UiTarget::Within` inheritance onto anonymous descendant `Div`s.
#[test]
fn wrapper_component_matches_anonymous_div_once_and_within_propagates_to_anonymous_children() {
    static SYMS_WITH_STACK: TapSyms = TapSyms {
        window_id_stack_off: Some(0x40),
        ..SYMS
    };
    const WRAPPER: UiTarget = UiTarget::Id("HostedWrapper");
    const PARENT_OF_WRAPPER: UiTarget = UiTarget::ParentOf(&WRAPPER);
    const WITHIN_WRAPPER: UiTarget = UiTarget::Within(&WRAPPER);

    let _g = crate::ui_tap::refresh::tests::setup(Some(true), Some(true));
    let plugins = vec![UiPlugin {
        index: 1,
        id: "wrapper-test",
        targets: &[PARENT_OF_WRAPPER, WITHIN_WRAPPER],
        text_scopes: &[],
    }];
    *TABLE.write().unwrap_or_else(PoisonError::into_inner) =
        Some(Arc::new(Table::new(plugins, Arc::default())));
    GENERATION.fetch_add(1, Ordering::AcqRel);
    STACK.with_borrow_mut(Vec::clear);
    LOCAL.with_borrow_mut(|l| l.learned = Default::default());

    let mut win = vec![0u8; 0x600];
    let sv = win.as_mut_ptr().wrapping_add(0x40);
    // Window stack holds `["outer", "HostedWrapper"]` while anonymous `B` is laid out.
    write_name_id(sv, "outer");
    write_name_id(sv.wrapping_add(0x28), "HostedWrapper");
    // SAFETY: `win` is 0x600 bytes; `+0x40 + 0x500` is the inline cap field.
    unsafe { sv.add(0x500).cast::<usize>().write_unaligned(2) };

    // 1. Named `outer` Div (path = ["outer"], len = 1).
    let outer_arc = build_gid_arc(&["outer"]);
    let outer_gid = [outer_arc.as_ptr() as u64, 1];
    let outer_gid_ptr = outer_gid.as_ptr() as usize;
    let mut div_outer = make_div(Some("outer"), None, 1);
    let cl_outer = [div_outer.as_mut_ptr() as usize, 0, (&raw const outer_gid_ptr) as usize];
    // SAFETY: test buffers live across the `before_div_with` call.
    assert!(unsafe { before_div_with(win.as_mut_ptr().cast(), cl_outer.as_ptr(), &SYMS_WITH_STACK) });
    let _g_outer = PopGuard;

    // 2. Anonymous `B` inside `HostedWrapper`: matches `HostedWrapper` via `window_id_stack`,
    //    learns `ParentOf(HostedWrapper)` on `outer`, and enters `Within(HostedWrapper)`.
    let mut div_anon = make_div(None, None, 1);
    let cl_anon = [div_anon.as_mut_ptr() as usize, 0, 0];
    // SAFETY: test buffers live across the call.
    assert!(unsafe { before_div_with(win.as_mut_ptr().cast(), cl_anon.as_ptr(), &SYMS_WITH_STACK) });
    let _g_anon = PopGuard;
    let anon_key = path_key(id_key("outer", None), 1);

    // 3. Named child `inner` inside anonymous `B` (path = ["outer", "HostedWrapper", "inner"]).
    //    Because `outer` and `outer_stack` are combined (`max(1, 2) = 2`), `HostedWrapper` MUST
    //    NOT match a second time on `inner` (so `div_anon` must NOT be learned as `ParentOf`).
    let inner_arc = build_gid_arc(&["outer", "HostedWrapper", "inner"]);
    let inner_gid = [inner_arc.as_ptr() as u64, 3];
    let inner_gid_ptr = inner_gid.as_ptr() as usize;
    let mut div_inner = make_div(Some("inner"), None, 1);
    let cl_inner = [div_inner.as_mut_ptr() as usize, 0, (&raw const inner_gid_ptr) as usize];
    // SAFETY: test buffers live across the call.
    assert!(unsafe { before_div_with(win.as_mut_ptr().cast(), cl_inner.as_ptr(), &SYMS_WITH_STACK) });
    let _g_inner = PopGuard;

    // 4. Anonymous leaf `dot` inside `inner`: inherits `Within(HostedWrapper)` bit `1`!
    let mut div_dot = make_div(None, None, 0);
    let cl_dot = [div_dot.as_mut_ptr() as usize, 0, 0];
    // SAFETY: test buffers live across the call.
    assert!(unsafe { before_div_with(win.as_mut_ptr().cast(), cl_dot.as_ptr(), &SYMS_WITH_STACK) });
    let _g_dot = PopGuard;
    let dot_within = STACK.with_borrow(|s| s.last().map(|f| f.meta.within));
    assert_eq!(dot_within, Some(1), "anonymous descendant must inherit Within bit");

    drop(_g_dot);
    drop(_g_inner);
    drop(_g_anon);
    drop(_g_outer);

    let (outer_learned, anon_learned) = LOCAL.with_borrow(|l| {
        (
            l.learned.get(id_key("outer", None)).is_some(),
            l.learned.get(anon_key).is_some(),
        )
    });
    assert!(outer_learned, "outer Div must learn ParentOf(HostedWrapper) from anonymous child");
    assert!(
        !anon_learned,
        "anonymous Div must NOT spuriously learn ParentOf(HostedWrapper) from its named child"
    );
}

#[test]
fn better_search_target_matches_named_integer_search_result_row() {
    use crate::plugins::api::NativePlugin;
    use crate::plugins::ui_rendering_a::BetterSearchPlugin;
    use crate::ui_tap::node::{self, UiNode};

    const MSG_ID: u64 = 1_582_329_324_558_614_603;
    let mut div = make_div(None, None, 1);
    let name = "search-result-row";
    // SAFETY: `div + 0x90` is fake `Interactivity`; writing 40-byte `ElementId::NamedInteger`
    // (`tag = 5`, `number @ +0x08`, `SharedString @ +0x10`) stays within `+0x90..+0xb8`.
    unsafe {
        let inter = div.as_mut_ptr().add(0x90);
        *inter = 5; // ID_NAMED_INTEGER
        inter.add(8).cast::<u64>().write_unaligned(MSG_ID);
        let ss = inter.add(0x10).cast::<u64>();
        ss.write_unaligned(0x18); // SharedString static tag
        ss.add(1).write_unaligned(name.as_ptr() as u64);
        ss.add(2).write_unaligned(name.len() as u64);
        // Clear automation/label slots beyond the 40-byte NamedInteger.
        *inter.add(0x28) = 0xff;
        *inter.add(0x40) = 0xff;
    }

    let plugin = BetterSearchPlugin;
    let targets = plugin.ui_targets();
    assert_eq!(targets, &[UiTarget::Id("search-result-row")]);

    // SAFETY: `div + 0x90` holds a valid `ElementId::NamedInteger` for the duration of this test.
    let (id, auto, label) = unsafe { node::names_of(div.as_ptr().add(0x90), &SYMS) };
    assert!(
        targets.iter().any(|&t| node::matches(t, id, auto, label)),
        "BetterSearchPlugin target must match ElementId::NamedInteger(\"search-result-row\", id)"
    );
    assert!(
        !node::matches(UiTarget::Id("search-result-row#{}"), id, auto, label),
        "literal `#{{}}` target must NOT match NamedInteger"
    );

    // Also prove the fast `Table::direct` lookup used by `before_div_with` matches `NamedInteger`.
    let table = Table::new(
        vec![UiPlugin {
            index: 0,
            id: "betterSearch",
            targets,
            text_scopes: &[],
        }],
        Arc::default(),
    );
    let mut hits = Vec::new();
    table.direct.find(
        crate::ui_tap::table::Names {
            id: id.map(|i| i.name),
            automation: auto,
            label,
        },
        &mut hits,
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].slot, 0);
    assert_eq!(hits[0].target, 0);

    // SAFETY: `div` and its embedded `Interactivity` remain alive for `ui_node`.
    let ui_node = unsafe {
        UiNode::new(
            div.as_mut_ptr(),
            div.as_mut_ptr().add(0x90),
            targets[0],
            0,
            &SYMS,
            &[],
            None,
            None,
        )
    };
    assert_eq!(ui_node.id_name(), Some("search-result-row"));
    assert_eq!(ui_node.id_number(), Some(MSG_ID));
    assert_eq!(ui_node.len(), 1);
}

mod parent_of;
