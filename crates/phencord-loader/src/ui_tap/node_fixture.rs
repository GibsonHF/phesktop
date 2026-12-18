//! Safe test fixture constructing a live `UiNode` over fake `Div`, `Interactivity`,
//! `StyleRefinement`, and `GlobalElementId` buffers so `#[forbid(unsafe_code)]` plugins and core
//! `ui_tap` unit tests can exercise `background()`, `view_id()`, `on_click()`, etc. end-to-end.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr;

use phencord_sigscan::StyleOffsets;

use crate::plugins::api::{Ui, UiTarget};
use crate::theme_hook::rgba_u32_to_hsla;

use super::alloc::test_hooks::Guard as AllocGuard;
use super::node::UiNode;
use super::raw::{self, IdPath};
use super::TapSyms;

const STYLE_BG_OFF: usize = 0x150;
pub(crate) const STYLE_OPACITY_OFF: usize = 0x60;
pub(crate) const STYLE_PADDING_OFF: usize = 0xa8;
pub(crate) const STYLE_SIZE_OFF: usize = 0xd8;
const STYLE_OFFSETS: StyleOffsets = StyleOffsets {
    bytes: 0x290,
    font_weight: 0x20,
    font_size: 0x28,
    line_height: 0x30,
    text_color: 0x38,
    flex_grow: 0x50,
    flex_shrink: 0x58,
    opacity: STYLE_OPACITY_OFF,
    border_widths: 0x68,
    corner_radii: 0x88,
    background: STYLE_BG_OFF,
    padding: STYLE_PADDING_OFF,
    gap: 0xc8,
    size: STYLE_SIZE_OFF,
    min_size: 0xe8,
    max_size: 0xf8,
    margin: 0x108,
    inset: 0x128,
    border_color: 0x1a0,
    overflow: 0x1c0,
    position: 0x1c4,
    flex_wrap: 0x1c5,
    align_items: 0x1c6,
    justify_content: 0x1c7,
    mouse_cursor: 0x1c8,
    display: Some(0x277),
    flex_direction: None,
};
const INTER_ELEMENT_ID_OFF: usize = 0x390;
const INTER_STYLE_OFF: usize = 0x410;
const INTER_AUTOMATION_OFF: usize = 0xd0;
const INTER_CLICK_VEC_OFF: usize = 0x2e8;
const INTER_AUX_VEC_OFF: usize = 0x300;
const INTER_MD_VEC_OFF: usize = 0x198;
const INTER_MU_VEC_OFF: usize = 0x1b0;

unsafe extern "C" fn dummy_inter(_: *mut u8) -> *mut u8 {
    ptr::null_mut()
}

unsafe extern "C" fn dummy_hovered(_: *const c_void, _: *mut c_void) -> u8 {
    1
}

static NODE_TEST_SYMS: TapSyms = TapSyms {
    div_layout: 0,
    text_model: None,
    text_runs_off: 0xd8,
    div_interactivity: dummy_inter,
    element_id_off: INTER_ELEMENT_ID_OFF,
    style_off: INTER_STYLE_OFF,
    automation_id_off: Some(INTER_AUTOMATION_OFF),
    display_off: Some(0x277),
    background_off: Some(STYLE_BG_OFF),
    style: Some(STYLE_OFFSETS),
    mouse_down_vec_off: Some(INTER_MD_VEC_OFF),
    mouse_up_vec_off: Some(INTER_MU_VEC_OFF),
    click_vec_off: Some(INTER_CLICK_VEC_OFF),
    aux_click_vec_off: Some(INTER_AUX_VEC_OFF),
    app_propagate_off: Some(0x5f0),
    hitbox_is_hovered: Some(dummy_hovered),
    window_id_stack_off: None,
    occlude_off: None,
};

/// Describes a synthetic `ElementId` entry in a `GlobalElementId` path.
#[derive(Clone, Copy)]
pub(crate) enum TestPathEntry<'a> {
    View(u64),
    Name(&'a str),
    NamedInt(&'a str, u64),
}

/// Inputs for [`with_test_ui_node`].
pub(crate) struct TestNodeSpec<'a> {
    pub(crate) target: UiTarget,
    pub(crate) id_name: Option<&'a str>,
    pub(crate) id_number: Option<u64>,
    pub(crate) label: Option<&'a str>,
    pub(crate) background_rgb: Option<u32>,
    pub(crate) own_path: &'a [TestPathEntry<'a>],
    pub(crate) around_path: &'a [TestPathEntry<'a>],
    pub(crate) child_count: usize,
}

/// Summary of mutations performed on a synthetic `UiNode`.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct TestNodeOutcome {
    pub(crate) click_listeners: usize,
    pub(crate) aux_click_listeners: usize,
    pub(crate) mouse_down_listeners: usize,
    pub(crate) mouse_up_listeners: usize,
    pub(crate) hidden: bool,
    pub(crate) child_count: usize,
    pub(crate) pushed_ui: Vec<(usize, Ui)>,
    pub(crate) style: Vec<u8>,
}

struct TestInsertState {
    div: *mut u8,
    flag: *mut usize,
    fail_push: bool,
    pushed_ui: Vec<(usize, Ui)>,
}

thread_local! {
    static TEST_INSERT: RefCell<Option<TestInsertState>> = const { RefCell::new(None) };
}

struct InsertGuard;

impl Drop for InsertGuard {
    fn drop(&mut self) {
        TEST_INSERT.with(|slot| *slot.borrow_mut() = None);
    }
}

/// Intercepts `UiNode::insert` while running inside [`with_test_ui_node`], mutating the synthetic
/// `Div`'s heap `SmallVec` children and recording the inserted [`Ui`] value.
pub(super) fn try_test_insert(div: *mut u8, index: usize, ui: &Ui) -> Option<bool> {
    TEST_INSERT.with(|slot| {
        let mut guard = slot.borrow_mut();
        let state = guard.as_mut()?;
        if state.div != div {
            return None;
        }
        if state.fail_push {
            return Some(false);
        }
        // SAFETY: `with_test_ui_node` backs `div`'s `SmallVec` at `+0x40` in heap mode with
        // capacity `cap > len` and a live 3-word validity flag at `state.flag`.
        unsafe {
            let sv = div.add(0x40);
            let cap = sv.add(0x40).cast::<usize>().read_unaligned();
            let data = sv.cast::<*mut [u8; 0x20]>().read_unaligned();
            let len = sv.add(8).cast::<usize>().read_unaligned();
            if data.is_null() || len >= cap {
                return Some(false);
            }
            let pos = index.min(len);
            let slice = std::slice::from_raw_parts_mut(data, len + 1);
            slice[len] = [0u8; 0x20];
            slice[len][0..8].copy_from_slice(&(state.flag as usize).to_ne_bytes());
            slice[pos..].rotate_right(1);
            sv.add(8).cast::<usize>().write_unaligned(len + 1);
            *state.flag += 1;
            state.pushed_ui.push((pos, ui.clone()));
        }
        Some(true)
    })
}

pub(super) fn try_test_wrap(div: *mut u8, index: usize, wrapper: &Ui) -> Option<bool> {
    let live = TEST_INSERT.with(|slot| slot.borrow().as_ref().is_some_and(|s| s.div == div));
    if !live {
        return None;
    }
    if unsafe { raw::take_child(div, index) }.is_none() {
        return Some(false);
    }
    try_test_insert(div, index, wrapper)
}

fn static_shared(s: &str) -> [u64; 3] {
    [0x18u64, s.as_ptr() as u64, s.len() as u64]
}

fn build_path_buf(entries: &[TestPathEntry<'_>]) -> Vec<u64> {
    let mut buf = vec![0u64; 2 + entries.len() * 5];
    for (idx, entry) in entries.iter().enumerate() {
        let at = 2 + idx * 5;
        match *entry {
            TestPathEntry::View(entity_id) => {
                // Tag 0 at byte +0, unaligned `u64` `EntityId` at byte +4.
                let bytes = buf[at..at + 5].as_mut_ptr().cast::<u8>();
                // SAFETY: `at..at + 5` is 40 bytes (`0x28`), writing byte 0 and u64 at +4.
                unsafe {
                    *bytes = 0;
                    bytes.add(4).cast::<u64>().write_unaligned(entity_id);
                }
            }
            TestPathEntry::Name(name) => {
                buf[at] = 2;
                buf[at + 1..at + 4].copy_from_slice(&static_shared(name));
            }
            TestPathEntry::NamedInt(name, num) => {
                buf[at] = 5;
                buf[at + 1] = num;
                buf[at + 2..at + 5].copy_from_slice(&static_shared(name));
            }
        }
    }
    buf
}

fn write_element_id(buf: &mut [u8], off: usize, name: Option<&str>, num: Option<u64>) {
    buf[off] = 0xff;
    if let Some(n) = name {
        let ss = static_shared(n);
        // SAFETY: caller provides `off + 40 <= buf.len()`.
        unsafe {
            let words = buf.as_mut_ptr().add(off).cast::<u64>();
            if let Some(id_num) = num {
                words.write_unaligned(5);
                words.add(1).write_unaligned(id_num);
                for (k, w) in ss.into_iter().enumerate() {
                    words.add(2 + k).write_unaligned(w);
                }
            } else {
                words.write_unaligned(2);
                for (k, w) in ss.into_iter().enumerate() {
                    words.add(1 + k).write_unaligned(w);
                }
            }
        }
    }
}

/// Runs `f` with a synthetic `UiNode` backed by real byte-accurate GPUI buffers and a tracked
/// thread-local allocator. All allocations are cleaned up on exit.
pub(crate) fn with_test_ui_node(
    spec: &TestNodeSpec<'_>,
    f: impl FnOnce(&mut UiNode<'_>),
) -> TestNodeOutcome {
    run_test_ui_node(spec, false, f)
}

/// Variant of [`with_test_ui_node`] where every `UiNode::insert` / `UiNode::push` returns `false`,
/// verifying plugins do not remove existing children if building the replacement fails.
pub(crate) fn with_test_ui_node_failing_push(
    spec: &TestNodeSpec<'_>,
    f: impl FnOnce(&mut UiNode<'_>),
) -> TestNodeOutcome {
    run_test_ui_node(spec, true, f)
}

fn run_test_ui_node(
    spec: &TestNodeSpec<'_>,
    fail_push: bool,
    f: impl FnOnce(&mut UiNode<'_>),
) -> TestNodeOutcome {
    let _alloc = AllocGuard::install();
    let mut div = [0u8; 0x90];
    // Synthetic arena validity flag: `[strong >= 2, weak == 1, alive == 1]`.
    let mut flag = [spec.child_count + 2, 1usize, 1usize];
    let heap_cap = spec.child_count.max(4) + 8;
    let mut children = vec![[0u8; 0x20]; heap_cap];
    for elem in children.iter_mut().take(spec.child_count) {
        elem[0..8].copy_from_slice(&(flag.as_mut_ptr() as usize).to_ne_bytes());
    }
    // Heap-mode `SmallVec<[AnyElement; 2]>` at `+0x40`: `(ptr @0x40, len @0x48, cap @0x80 > 2)`.
    div[0x40..0x48].copy_from_slice(&(children.as_mut_ptr() as usize).to_ne_bytes());
    div[0x48..0x50].copy_from_slice(&spec.child_count.to_ne_bytes());
    div[0x80..0x88].copy_from_slice(&heap_cap.to_ne_bytes());

    let mut style = vec![0u8; 0x290];
    // Default `background`: non-zero padding at +0, tag 2 (None) at +4 to catch padding bugs!
    style[STYLE_BG_OFF..STYLE_BG_OFF + 4].copy_from_slice(&0xdead_beefu32.to_ne_bytes());
    style[STYLE_BG_OFF + 4..STYLE_BG_OFF + 8].copy_from_slice(&2u32.to_ne_bytes());
    if let Some(rgb) = spec.background_rgb {
        let hsla = rgba_u32_to_hsla((rgb << 8) | 0xff);
        style[STYLE_BG_OFF + 4..STYLE_BG_OFF + 8].copy_from_slice(&0u32.to_ne_bytes());
        for (k, part) in hsla.iter().enumerate() {
            let at = STYLE_BG_OFF + 8 + k * 4;
            style[at..at + 4].copy_from_slice(&part.to_ne_bytes());
        }
    }

    style[0x1c0] = 2;
    style[0x1c1] = 2;
    let mut inter = vec![0u8; 0x440];
    for off in [
        INTER_MD_VEC_OFF,
        INTER_MU_VEC_OFF,
        INTER_CLICK_VEC_OFF,
        INTER_AUX_VEC_OFF,
    ] {
        inter[off + 8..off + 16].copy_from_slice(&8usize.to_ne_bytes());
    }
    inter[INTER_AUTOMATION_OFF] = 0xff;
    inter[INTER_AUTOMATION_OFF + 0x18] = 0xff;
    if let Some(l) = spec.label {
        let ss = static_shared(l);
        for (k, w) in ss.into_iter().enumerate() {
            let at = INTER_AUTOMATION_OFF + 0x18 + k * 8;
            inter[at..at + 8].copy_from_slice(&w.to_ne_bytes());
        }
    }
    write_element_id(&mut inter, INTER_ELEMENT_ID_OFF, spec.id_name, spec.id_number);
    let style_ptr = style.as_mut_ptr() as usize;
    inter[INTER_STYLE_OFF..INTER_STYLE_OFF + 8].copy_from_slice(&style_ptr.to_ne_bytes());

    let own_buf = build_path_buf(spec.own_path);
    let around_buf = build_path_buf(spec.around_path);
    let own_gid = [own_buf.as_ptr() as u64, spec.own_path.len() as u64];
    let around_gid = [around_buf.as_ptr() as u64, spec.around_path.len() as u64];
    // SAFETY: `own_gid` and `around_gid` point to valid `Arc<[ElementId]>` buffers live across `f`.
    let own_path = (!spec.own_path.is_empty())
        .then(|| unsafe { IdPath::read(own_gid.as_ptr().cast()) })
        .flatten();
    let around_path = (!spec.around_path.is_empty())
        .then(|| unsafe { IdPath::read(around_gid.as_ptr().cast()) })
        .flatten();

    TEST_INSERT.with(|slot| {
        *slot.borrow_mut() = Some(TestInsertState {
            div: div.as_mut_ptr(),
            flag: flag.as_mut_ptr(),
            fail_push,
            pushed_ui: Vec::new(),
        });
    });
    let _insert_guard = InsertGuard;

    // SAFETY: all buffers remain live and unaliased for the duration of `f`.
    let mut node = unsafe {
        UiNode::new(
            div.as_mut_ptr(),
            inter.as_mut_ptr(),
            spec.target,
            1,
            &NODE_TEST_SYMS,
            &[],
            own_path,
            around_path,
        )
    };
    f(&mut node);

    let pushed_ui = TEST_INSERT.with(|slot| {
        slot.borrow_mut()
            .as_mut()
            .map(|s| std::mem::take(&mut s.pushed_ui))
            .unwrap_or_default()
    });
    // SAFETY: `div` is still live until the end of this function.
    let child_count = unsafe { raw::children_len(div.as_mut_ptr()) };
    let vec_len = |off: usize| usize::from_ne_bytes(inter[off + 16..off + 24].try_into().unwrap());
    TestNodeOutcome {
        click_listeners: vec_len(INTER_CLICK_VEC_OFF),
        aux_click_listeners: vec_len(INTER_AUX_VEC_OFF),
        mouse_down_listeners: vec_len(INTER_MD_VEC_OFF),
        mouse_up_listeners: vec_len(INTER_MU_VEC_OFF),
        hidden: style[0x277] == 3,
        child_count,
        pushed_ui,
        style,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::api::UiAction;

    #[test]
    fn background_reads_solid_fill_and_ignores_none_with_dirty_padding() {
        let mut got_some = None;
        with_test_ui_node(
            &TestNodeSpec {
                target: UiTarget::IdPrefix("role-dot-"),
                id_name: Some("role-dot-1"),
                id_number: None,
                label: None,
                background_rgb: Some(0x2ecc71),
                own_path: &[],
                around_path: &[],
                child_count: 0,
            },
            |node| {
                got_some = node.background();
                assert!(node.on_click(UiAction::new(1, 0x2ecc71)));
            },
        );
        assert_eq!(got_some, Some(0x2ecc71));

        let mut got_none = Some(0);
        with_test_ui_node(
            &TestNodeSpec {
                target: UiTarget::IdPrefix("role-dot-"),
                id_name: Some("role-dot-1"),
                id_number: None,
                label: None,
                background_rgb: None,
                own_path: &[],
                around_path: &[],
                child_count: 0,
            },
            |node| got_none = node.background(),
        );
        assert_eq!(got_none, None);
    }

    #[test]
    fn view_id_reads_nearest_tag0_from_own_path_and_never_falls_back_to_ancestors() {
        let outer_view = (156u64 << 32) | 1u64;
        let inner_view = (622u64 << 32) | 3u64;
        let mut own_view = None;
        with_test_ui_node(
            &TestNodeSpec {
                target: UiTarget::Id("el"),
                id_name: Some("el"),
                id_number: Some(42),
                label: None,
                background_rgb: None,
                own_path: &[
                    TestPathEntry::View(outer_view),
                    TestPathEntry::Name("channel-list-box"),
                    TestPathEntry::View(inner_view),
                    TestPathEntry::NamedInt("el", 42),
                ],
                around_path: &[TestPathEntry::View(outer_view)],
                child_count: 0,
            },
            |node| own_view = node.view_id(),
        );
        assert_eq!(own_view, Some(inner_view));

        // When the Div has NO own_path, `view_id()` MUST return `None` even if `around_path` has a View!
        let mut fallback_view = Some(999);
        with_test_ui_node(
            &TestNodeSpec {
                target: UiTarget::Id("el"),
                id_name: None,
                id_number: None,
                label: None,
                background_rgb: None,
                own_path: &[],
                around_path: &[TestPathEntry::View(outer_view)],
                child_count: 0,
            },
            |node| fallback_view = node.view_id(),
        );
        assert_eq!(fallback_view, None);
    }
}
