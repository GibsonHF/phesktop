//! The two detours of the UI tap and the per-thread stack of `Div`s being laid out.

use std::cell::RefCell;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

mod frames;
mod reply;
mod text_hook;

use frames::{FrameMeta, HasMeta};
pub(super) use text_hook::text_model_detour;

use super::node::{names_of, UiNode};
use super::raw::IdPath;
use super::table::{id_key, path_key, scoped_key, Hit, Learned, Names, Table, MAX_PARENT_LEVELS};
use super::{TapSyms, ACTIVE, GENERATION, SYMS, TABLE};

pub(super) static ORIG_DIV_LAYOUT: AtomicUsize = AtomicUsize::new(0);
pub(super) static ORIG_TEXT_MODEL: AtomicUsize = AtomicUsize::new(0);

/// `Window::with_image_cache(window, &image_cache, &mut closure) -> LayoutId` for a `Div`.
type DivLayoutFn = unsafe extern "C-unwind" fn(*mut c_void, *const c_void, *const usize) -> u64;

/// Words of the closure `with_image_cache` gets: `&mut Div` and `&Option<&GlobalElementId>` (the
/// others are the children, the inspector id, `cx` and the output slot).
const CLOSURE_DIV: usize = 0;
const CLOSURE_GLOBAL_ID: usize = 2;

/// A `Div` whose layout is in progress on this thread.
struct Frame {
    inter: *mut u8,
    /// The `Div`'s `GlobalElementId`, live while its layout runs; `None` without an element id.
    path: Option<IdPath>,
    /// Depth of `Window::element_id_stack` at this `Div`, so anonymous children only match newly
    /// pushed wrapper components between this `Div` and themselves.
    stack_len: Option<usize>,
    /// Identity across frames, for `ParentOf` (see [`element_key`]).
    key: u64,
    /// Like `key`, without the numbers of the ids around, so `msg#1` and `msg#2` share one shape.
    shape: u64,
    meta: FrameMeta,
    children: usize,
}

impl HasMeta for Frame {
    fn meta(&self) -> &FrameMeta {
        &self.meta
    }

    fn meta_mut(&mut self) -> &mut FrameMeta {
        &mut self.meta
    }
}

/// Snapshot of the global table for this thread, plus what was learned with it.
#[derive(Default)]
struct Local {
    generation: u64,
    table: Option<Arc<Table>>,
    learned: Learned,
    scratch: Vec<Hit>,
}

thread_local! {
    static STACK: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
    static LOCAL: RefCell<Local> = RefCell::new(Local::default());
}

fn table() -> Option<Arc<Table>> {
    let generation = GENERATION.load(Ordering::Acquire);
    LOCAL.with_borrow_mut(|l| {
        if l.generation != generation || l.table.is_none() {
            let table = TABLE
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            // Learned hits name plugin slots and targets, which stay while the plugins do.
            let both = l.table.as_deref().zip(table.as_deref());
            if !both.is_some_and(|(old, new)| old.same_plugins(&new.plugins)) {
                l.learned.clear();
            }
            l.table = table;
            l.generation = generation;
        }
        l.table.clone()
    })
}

/// Pops the frame pushed for a `Div` once its layout returned (or unwound).
struct PopGuard;

impl Drop for PopGuard {
    fn drop(&mut self) {
        STACK.with_borrow_mut(|s| {
            s.pop();
        });
    }
}

pub(super) unsafe extern "C-unwind" fn div_layout_detour(
    window: *mut c_void,
    image_cache: *const c_void,
    closure: *const usize,
) -> u64 {
    // SAFETY: `ORIG_DIV_LAYOUT` holds the trampoline, published before the hook went live.
    let orig: DivLayoutFn = unsafe { std::mem::transmute(ORIG_DIV_LAYOUT.load(Ordering::Acquire)) };
    if !ACTIVE.load(Ordering::Relaxed) || closure.is_null() {
        // SAFETY: unchanged call of the original.
        return unsafe { orig(window, image_cache, closure) };
    }
    // SAFETY: Discord calls this on its UI thread with a live window and the closure described
    // at `CLOSURE_DIV`, before the `Div` is laid out.
    let pushed =
        catch_unwind(AssertUnwindSafe(|| unsafe { before_div(window, closure) })).unwrap_or(false);
    let _pop = pushed.then_some(PopGuard);
    // SAFETY: unchanged call of the original.
    unsafe { orig(window, image_cache, closure) }
}

/// Matches the `Div` against the plugins, calls them, and pushes its frame. Returns whether a
/// frame was pushed.
unsafe fn before_div(window: *mut c_void, closure: *const usize) -> bool {
    let Some(syms) = SYMS.get() else {
        return false;
    };
    // SAFETY: forwarded contract with the verified live `TapSyms`.
    unsafe { before_div_with(window, closure, syms) }
}

/// Core of [`before_div`], taking `syms` explicitly so tests can replay real `Div` byte buffers.
unsafe fn before_div_with(
    window: *mut c_void,
    closure: *const usize,
    syms: &'static TapSyms,
) -> bool {
    // SAFETY: per `div_layout_detour`, word `CLOSURE_DIV` is the `&mut Div` about to be laid out.
    let div = unsafe { *closure.add(CLOSURE_DIV) } as *mut u8;
    if div.is_null() {
        return false;
    }
    // SAFETY: `div` is a live `Div`; the accessor returns its `Interactivity`.
    let inter = unsafe { (syms.div_interactivity)(div) };
    if inter.is_null() {
        return false;
    }
    // SAFETY: `inter` is live for the whole layout of `div`.
    let (id, automation, label) = unsafe { names_of(inter, syms) };
    if id.is_some_and(|i| i.name.starts_with(crate::gpui::UI_ICON_ID_PREFIX)) {
        // SAFETY: `inter` is a live `Interactivity` of a decorative `Ui::Icon` `Div` not yet laid out.
        unsafe { super::listen::strip_icon_interactivity(inter, syms) };
    }
    // SAFETY: `closure` is the layout closure of `div`; its id path lives as long as the layout.
    let path = unsafe { global_id(closure) };
    if id.is_some_and(|id| id.name == "workspace") {
        #[cfg(target_os = "windows")]
        if crate::native_input::needs_ui_attach() {
            crate::native_input::ensure_ui_thread_hook();
        }
        super::refresh::saw_main_window(window as usize);
    }
    let Some(table) = table() else {
        return false;
    };
    if table.config.debug_ui_ids {
        super::ids::record(id, automation, label, path);
    }
    let names = Names {
        id: id.map(|i| i.name),
        automation,
        label,
    };
    let (parent, parent_scopes, parent_within, mut meta, outer_depth, up) =
        STACK.with_borrow_mut(|s| {
            let outer = s.iter().rev().find_map(|f| f.path).map(IdPath::len);
            let outer_stack = s.last().and_then(|f| f.stack_len);
            // Combine named-ancestor depth and immediate stack depth so wrapper components already
            // matched on an anonymous `Div` are not matched a second time on a named child `Div`.
            let outer_depth = match (outer, outer_stack) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            // Keys of the `Div`s around, nearest first, for nested `ParentOf`s.
            let mut up = [None; MAX_PARENT_LEVELS];
            for (slot, f) in up.iter_mut().zip(s.iter().rev()) {
                *slot = Some(f.key);
            }
            let parent = s.last().map(|p| (p.key, p.shape));
            let parent_scopes = s.last().map(|p| p.meta.scopes);
            let parent_within = s.last().map(|p| p.meta.within);
            let meta = frames::enter_div(
                s,
                id.map(|i| i.name),
                label,
                // SAFETY: `div` is a live `Div` not yet laid out (see `before_div`).
                || unsafe { super::raw::children_len(div) },
            );
            (
                parent,
                parent_scopes,
                parent_within,
                meta,
                outer_depth,
                up,
            )
        });
    let stack_path = if path.is_none() {
        syms.window_id_stack_off.and_then(|off| {
            // SAFETY: `window` is a live `Window` and `off` is verified by sigscan.
            unsafe { IdPath::from_window_stack(window.cast(), off) }
        })
    } else {
        None
    };
    let root = match (parent, id) {
        (None, None) => path
            .or(stack_path)
            // SAFETY: the path/stack is live for the layout of `div`.
            .map(|p| unsafe { p.fingerprint() }),
        _ => None,
    };
    let (key, shape) = element_keys(
        id.map(|i| (i.name, i.number)),
        parent.map(|(key, shape)| (key, shape, meta.ordinal)),
        root,
    );
    let children = if table.config.debug_ui_ids {
        let up = STACK.with_borrow(|s| s.last().map(|f| f.children));
        let at = path.or(stack_path);
        // SAFETY: `div` and `inter` are live and about to be laid out (see above).
        unsafe { super::layout::record(div, inter, syms, at, meta.ordinal, up) }
    } else {
        0
    };
    let stack_len = path
        .map(IdPath::len)
        .or_else(|| stack_path.map(IdPath::len))
        .or(outer_depth);
    // The `Div` answers for itself and for the components between it and the `Div` around it,
    // whose ids sit in its path between the two (`embed-article-…`, `RoleDot`, etc.).
    let each_name = |f: &mut dyn FnMut(Names<'_>)| {
        f(names);
        let (src, range) = match (path, stack_path, outer_depth) {
            (Some(p), _, o) => (Some(p), wrapper_depths(p.len(), o)),
            (None, Some(sp), Some(from)) if from < sp.len() => (Some(sp), from..sp.len()),
            _ => (None, 0..0),
        };
        if let Some(p) = src {
            for i in range {
                // SAFETY: the path/stack is live for the layout of `div` and `i < len`.
                if let Some(w) = unsafe { p.get(i) } {
                    f(Names {
                        id: Some(w.name),
                        ..Names::default()
                    });
                }
            }
        }
    };

    let mut hits = Vec::new();
    each_name(&mut |n| table.direct.find(n, &mut hits));
    let (scopes, within) = LOCAL.with_borrow_mut(|l| {
        if let Some(learned) = l.learned.get(key) {
            hits.extend_from_slice(learned);
        }
        let mut scratch = std::mem::take(&mut l.scratch);
        scratch.clear();
        each_name(&mut |n| table.inner.find(n, &mut scratch));
        if !scratch.is_empty() && learn(&mut l.learned, &table, &up, &scratch) {
            super::refresh::learned(Instant::now());
        }
        let mut own = 0;
        each_name(&mut |n| own |= table.scope_mask(n, &mut scratch));
        let around = path.into_iter().flat_map(|p| {
            // SAFETY: the path is live for the layout of `div` and every `i < len`.
            (0..p.len().saturating_sub(1)).filter_map(move |i| unsafe { p.get(i) })
        });
        let inherited = inherited_scopes(&table, parent_scopes, around.map(|a| a.name), &mut scratch);
        let within = if table.within.is_empty() {
            0
        } else {
            let mut own_within = 0;
            each_name(&mut |n| own_within |= table.within_mask(n, &mut scratch));
            let inherited_within = match parent_within {
                Some(mask) => mask,
                None => path.or(stack_path).into_iter().flat_map(|p| {
                    let end = if path.is_some() { p.len().saturating_sub(1) } else { p.len() };
                    // SAFETY: the path/stack is live for the layout of `div` and `i < len`.
                    (0..end).filter_map(move |i| unsafe { p.get(i) })
                }).fold(0, |mask, a| {
                    mask | table.within_mask(
                        Names {
                            id: Some(a.name),
                            ..Names::default()
                        },
                        &mut scratch,
                    )
                }),
            };
            inherited_within | own_within
        };
        l.scratch = scratch;
        (inherited | own, within)
    });
    meta.scopes = scopes;
    meta.within = within;
    let mut wm = within;
    while wm != 0 {
        let bit = wm.trailing_zeros() as usize;
        if let Some(&hit) = table.within_hits.get(bit) {
            hits.push(hit);
        }
        wm &= wm - 1;
    }

    if !hits.is_empty() {
        hits.sort_unstable();
        hits.dedup();
        call_plugins(&table, syms, div, inter, path, stack_path, &hits);
    }
    STACK.with_borrow_mut(|s| {
        s.push(Frame {
            inter,
            path,
            stack_len,
            key,
            shape,
            meta,
            children,
        })
    });
    true
}

/// Teaches the containers `hits` name, each as many levels up as its `ParentOf`s say. Returns
/// whether something new was learned.
fn learn(learned: &mut Learned, table: &Table, up: &[Option<u64>], hits: &[Hit]) -> bool {
    let mut new = false;
    for (level, key) in up.iter().enumerate() {
        let Some(key) = *key else {
            break;
        };
        let at: Vec<Hit> = hits
            .iter()
            .copied()
            .filter(|&h| table.levels(h) == level + 1)
            .collect();
        if !at.is_empty() {
            new |= learned.learn(key, &at);
        }
    }
    new
}

/// Text scopes a `Div` gets from around it: its parent's. A list row is laid out in a pass of its
/// own, without frames around it, so a pass root takes them from the ids `around` it in its path.
fn inherited_scopes<'n>(
    table: &Table,
    parent: Option<u64>,
    around: impl Iterator<Item = &'n str>,
    scratch: &mut Vec<Hit>,
) -> u64 {
    match parent {
        Some(scopes) => scopes,
        None => around.fold(0, |mask, id| {
            let names = Names {
                id: Some(id),
                ..Names::default()
            };
            mask | table.scope_mask(names, scratch)
        }),
    }
}

/// Identity of an element across frames, and its shape. An id is scoped by the shape of what is
/// around it, so `el` in one place is not `el` in another. Elements without an id take their
/// parent's key and their position among its children laid out so far; one without a parent
/// (a view laid out in a pass of its own) takes the `root` fingerprint of where it sits.
fn element_keys(
    id: Option<(&str, Option<u64>)>,
    parent: Option<(u64, u64, u32)>,
    root: Option<u64>,
) -> (u64, u64) {
    match (id, parent) {
        (Some((name, number)), Some((_, shape, _))) => (
            scoped_key(shape, id_key(name, number)),
            scoped_key(shape, id_key(name, None)),
        ),
        (Some((name, number)), None) => (id_key(name, number), id_key(name, None)),
        (None, Some((key, shape, ordinal))) => (path_key(key, ordinal), path_key(shape, ordinal)),
        (None, None) => {
            let key = path_key(root.unwrap_or(0), 0);
            (key, key)
        }
    }
}

/// Depths in a `Div`'s id path of the components between it and the nearest `Div` with an id
/// around it, whose path is `outer` ids long; none without such a `Div`.
fn wrapper_depths(len: usize, outer: Option<usize>) -> std::ops::Range<usize> {
    match outer {
        Some(from) if from < len => from..len - 1,
        _ => 0..0,
    }
}

/// `GlobalElementId` of the `Div` the closure lays out, `None` when it has no element id.
///
/// # Safety
/// `closure` must be the closure `with_image_cache` got for a `Div` (see `CLOSURE_GLOBAL_ID`).
unsafe fn global_id(closure: *const usize) -> Option<IdPath> {
    // SAFETY: per the contract the word is `&Option<&GlobalElementId>`; null is `None`.
    unsafe {
        let opt = *closure.add(CLOSURE_GLOBAL_ID) as *const *const u8;
        if opt.is_null() {
            return None;
        }
        IdPath::read(*opt)
    }
}

/// The `Div`s being laid out, nearest first, and the id path of the nearest one with an id.
fn ancestors() -> (Vec<*mut u8>, Option<IdPath>) {
    STACK.with_borrow(|s| {
        (
            s.iter().rev().map(|f| f.inter).collect(),
            s.iter().rev().find_map(|f| f.path),
        )
    })
}

fn call_plugins(
    table: &Table,
    syms: &'static TapSyms,
    div: *mut u8,
    inter: *mut u8,
    path: Option<IdPath>,
    stack_path: Option<IdPath>,
    hits: &[Hit],
) {
    let (ancestors, outer) = ancestors();
    // Without its own id, the live window id stack (or outer Div path) names everything around it.
    let around = path.map(IdPath::without_last).or(stack_path).or(outer);
    for &hit in hits {
        let plugin = table.plugins[hit.slot];
        // SAFETY: `div` and `inter` stay live and unborrowed until the original lays `div` out,
        // which happens after this call; `ancestors` and `around` describe what is around it.
        let mut node = unsafe {
            UiNode::new(
                div,
                inter,
                table.target(hit),
                plugin.index,
                syms,
                &ancestors,
                path,
                around,
            )
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            crate::plugins::call_on_ui(plugin.index, &mut node, &table.config);
        }));
        if result.is_err() {
            log::warn!("ui_tap: plugin #{} panicked in on_ui", plugin.index);
        }
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_div;
