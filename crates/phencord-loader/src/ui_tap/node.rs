//! [`UiNode`]: the safe view of a Discord `Div` a plugin gets in `on_ui`.

use std::marker::PhantomData;

use crate::plugins::api::{Ui, UiAction, UiMouseAction, UiStyle, UiTarget};

use super::listen;
use super::raw::{self, ElementId, IdPath};
use super::TapSyms;

/// The accessibility label is the `Option<SharedString>` right after the automation id.
const LABEL_AFTER_AUTOMATION: usize = 0x18;

/// Element id, automation id and accessibility label of an `Interactivity`.
///
/// # Safety
/// `inter` must be a live `Interactivity` that outlives `'a`.
pub(super) unsafe fn names_of<'a>(
    inter: *const u8,
    syms: &TapSyms,
) -> (Option<ElementId<'a>>, Option<&'a str>, Option<&'a str>) {
    // SAFETY: per the contract; the offsets come from sigscan for this build.
    unsafe {
        let id = raw::element_id(inter.add(syms.element_id_off));
        let (automation, label) = match syms.automation_id_off {
            Some(off) => (
                raw::shared_str(inter.add(off)),
                raw::shared_str(inter.add(off + LABEL_AFTER_AUTOMATION)),
            ),
            None => (None, None),
        };
        (id, automation, label)
    }
}

/// Whether an element with these names is picked by `target` (`ParentOf` never matches here).
pub(super) fn matches(
    target: UiTarget,
    id: Option<ElementId<'_>>,
    automation: Option<&str>,
    label: Option<&str>,
) -> bool {
    match target {
        UiTarget::Id(name) => id.is_some_and(|i| i.name == name),
        UiTarget::IdPrefix(prefix) => id.is_some_and(|i| i.name.starts_with(prefix)),
        UiTarget::Automation(name) => automation == Some(name),
        UiTarget::Label(name) => label == Some(name),
        UiTarget::ParentOf(_) | UiTarget::Within(_) => false,
    }
}

/// What is around an element: the `Div`s, nearest first, and the id path of the nearest one
/// with an id, which also names the components between them.
#[derive(Clone, Copy)]
pub(super) struct Ancestors<'a> {
    inters: &'a [*mut u8],
    path: Option<IdPath>,
    syms: &'static TapSyms,
}

impl<'a> Ancestors<'a> {
    /// # Safety
    /// Every pointer in `inters` must be a live `Interactivity` and `path` a live id path of the
    /// elements around, all for `'a`.
    pub(super) unsafe fn new(
        inters: &'a [*mut u8],
        path: Option<IdPath>,
        syms: &'static TapSyms,
    ) -> Self {
        Self { inters, path, syms }
    }

    fn names(
        &self,
    ) -> impl Iterator<Item = (Option<ElementId<'a>>, Option<&'a str>, Option<&'a str>)> + '_ {
        // SAFETY: see `new`.
        self.inters
            .iter()
            .map(|&inter| unsafe { names_of(inter, self.syms) })
    }

    /// Ids around the element, nearest first: the id path when there is one, else the ids of the
    /// `Div`s.
    fn ids(&self) -> impl Iterator<Item = ElementId<'a>> + '_ {
        let from_path = self.path.into_iter().flat_map(|p| {
            // SAFETY: see `new`; `i < len`.
            (0..p.len()).rev().filter_map(move |i| unsafe { p.get(i) })
        });
        let from_divs = self
            .path
            .is_none()
            .then(|| self.names().filter_map(|(id, _, _)| id))
            .into_iter()
            .flatten();
        from_path.chain(from_divs)
    }

    pub(super) fn nearest_id(&self) -> Option<&'a str> {
        self.ids().next().map(|i| i.name)
    }

    /// Element id names along the nearest enclosing id path, from root to nearest (`None` for
    /// unnamed ids such as `view:…`).
    pub(super) fn id_path(
        &self,
    ) -> impl DoubleEndedIterator<Item = Option<&'a str>> + ExactSizeIterator + '_ {
        let len = self.path.map_or(0, IdPath::len);
        let path = self.path;
        (0..len).map(move |i| {
            // SAFETY: see `new`; `path` is `Some` whenever `len > 0`, and `i < len`.
            path.and_then(|p| unsafe { p.get(i) }).map(|id| id.name)
        })
    }

    /// Enclosing `Div` frames from nearest to outermost as `(id_name, label)`.
    pub(super) fn div_chain(&self) -> impl Iterator<Item = (Option<&'a str>, Option<&'a str>)> + '_ {
        self.names().map(|(id, _, label)| (id.map(|i| i.name), label))
    }

    pub(super) fn number(&self, id_name: &str) -> Option<u64> {
        self.ids().find(|i| i.name == id_name)?.number
    }

    pub(super) fn label(&self, id_name: &str) -> Option<&'a str> {
        self.names()
            .find(|(id, _, _)| id.is_some_and(|i| i.name == id_name))
            .and_then(|(_, _, label)| label)
    }

    pub(super) fn any(&self, target: UiTarget) -> bool {
        self.names()
            .any(|(id, automation, label)| matches(target, id, automation, label))
            || self.ids().any(|id| matches(target, Some(id), None, None))
    }
}

/// A Discord `Div` right before Discord lays it out. Valid only inside `on_ui`.
pub struct UiNode<'a> {
    div: *mut u8,
    inter: *mut u8,
    target: UiTarget,
    plugin: usize,
    syms: &'static TapSyms,
    own_path: Option<IdPath>,
    ancestors: Ancestors<'a>,
    _frame: PhantomData<&'a mut u8>,
}

// Plugin API: not every part has a consumer plugin yet.
#[allow(dead_code)]
impl<'a> UiNode<'a> {
    /// # Safety
    /// `div` must be a live `Div` with `Interactivity` `inter` that Discord lays out only after
    /// the node is gone, `ancestors` live `Interactivity`s around it, `own_path` this `Div`'s own
    /// live `GlobalElementId` path (if it has an element id), and `around` the live id path of the
    /// element around it, all for `'a`.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn new(
        div: *mut u8,
        inter: *mut u8,
        target: UiTarget,
        plugin: usize,
        syms: &'static TapSyms,
        ancestors: &'a [*mut u8],
        own_path: Option<IdPath>,
        around: Option<IdPath>,
    ) -> Self {
        Self {
            div,
            inter,
            target,
            plugin,
            syms,
            own_path,
            // SAFETY: forwarded contract.
            ancestors: unsafe { Ancestors::new(ancestors, around, syms) },
            _frame: PhantomData,
        }
    }

    /// Which of the plugin's `ui_targets` picked this element.
    pub fn target(&self) -> UiTarget {
        self.target
    }

    fn names(&self) -> (Option<ElementId<'_>>, Option<&str>, Option<&str>) {
        // SAFETY: `inter` is live while the node exists (see `new`).
        unsafe { names_of(self.inter, self.syms) }
    }

    /// Element id name, `msg` for `msg#123`.
    pub fn id_name(&self) -> Option<&str> {
        self.names().0.map(|i| i.name)
    }

    /// Number of a numbered element id, 123 for `msg#123`.
    pub fn id_number(&self) -> Option<u64> {
        self.names().0.and_then(|i| i.number)
    }

    pub fn automation_id(&self) -> Option<&str> {
        self.names().1
    }

    pub fn label(&self) -> Option<&str> {
        self.names().2
    }

    /// Number of the nearest enclosing element whose id is called `id_name`, for example the
    /// message id from `msg`.
    pub fn ancestor_number(&self, id_name: &str) -> Option<u64> {
        self.ancestors.number(id_name)
    }

    /// Accessibility label of the nearest enclosing element whose id is called `id_name`.
    pub fn ancestor_label(&self, id_name: &str) -> Option<&str> {
        self.ancestors.label(id_name)
    }

    /// Whether an enclosing element is picked by `target`.
    pub fn has_ancestor(&self, target: UiTarget) -> bool {
        self.ancestors.any(target)
    }

    /// Number of children, including those Discord wraps in components.
    pub fn len(&self) -> usize {
        // SAFETY: `div` is live while the node exists.
        unsafe { raw::children_len(self.div) }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Inserts `ui` before the child at `index` (at the end when `index >= len`).
    pub fn insert(&mut self, index: usize, ui: &Ui) -> bool {
        #[cfg(test)]
        if let Some(ok) = super::node_fixture::try_test_insert(self.div, index, ui) {
            return ok;
        }
        let Some(elem) = crate::gpui::build_ui(ui, self.plugin) else {
            return false;
        };
        // SAFETY: `div` is live and not laid out yet; `elem` was built for this frame.
        unsafe { raw::insert_child(self.div, index, elem) }
    }

    pub fn push(&mut self, ui: &Ui) -> bool {
        self.insert(usize::MAX, ui)
    }

    pub fn replace(&mut self, index: usize, ui: &Ui) -> bool {
        if index >= self.len() || !self.insert(index, ui) {
            return false;
        }
        if self.remove(index + 1) {
            return true;
        }
        self.remove(index);
        false
    }

    pub fn move_child(&mut self, from: usize, to: usize) -> bool {
        unsafe { raw::move_child(self.div, from, to) }
    }

    pub fn wrap_child(&mut self, index: usize, wrapper: &Ui) -> bool {
        #[cfg(test)]
        if let Some(ok) = super::node_fixture::try_test_wrap(self.div, index, wrapper) {
            return ok;
        }
        unsafe {
            let Some(child) = raw::take_child(self.div, index) else {
                return false;
            };
            match crate::gpui::build_ui_around(wrapper, self.plugin, child) {
                Ok(elem) => raw::insert_child(self.div, index, elem),
                Err(child) => {
                    raw::insert_child(self.div, index, child);
                    false
                }
            }
        }
    }

    /// Removes the child at `index`.
    pub fn remove(&mut self, index: usize) -> bool {
        // SAFETY: `div` is live and not laid out yet.
        unsafe { raw::remove_child(self.div, index) }
    }

    /// Hides the element (`display: none`); it keeps its place in the tree.
    pub fn hide(&mut self) -> bool {
        let Some(display_off) = self.syms.display_off else {
            return false;
        };
        // SAFETY: `inter` belongs to `div`, which is not laid out yet.
        unsafe { raw::hide(self.inter, self.syms.style_off, display_off) }
    }

    pub fn style(&mut self, style: &UiStyle) -> bool {
        let Some(st) = self.syms.style else {
            return false;
        };
        unsafe { raw::apply_style(self.inter, self.syms.style_off, st, style) }
    }

    /// Fixed pixel width Discord gave this `Div`, or `None` when it is sized any other way.
    pub fn width_px(&self) -> Option<f32> {
        let st = self.syms.style?;
        // SAFETY: `inter` is live while the node exists; `style_off` and `st` come from sigscan.
        unsafe { raw::read_width_px(self.inter, self.syms.style_off, st) }
    }

    /// Solid background fill colour of this `Div`'s base style as `0x00RRGGBB`, or `None` when
    /// transparent / unset / non-solid.
    pub fn background(&self) -> Option<u32> {
        let bg_off = self.syms.background_off?;
        // SAFETY: `inter` is live for `'a`; `style_off` and `bg_off` come from sigscan.
        unsafe { raw::read_background(self.inter, self.syms.style_off, bg_off) }
    }

    /// Nearest `ElementId::View` (`EntityId` as `u64`, low 32 = version, high 32 = slot) from this
    /// `Div`'s own `GlobalElementId` path. Returns `None` when the `Div` has no element id of its
    /// own (never falls back to `Ancestors.path`, which may belong to an enclosing parent view).
    pub fn view_id(&self) -> Option<u64> {
        // SAFETY: `own_path` is this `Div`'s live `GlobalElementId` for `'a`.
        self.own_path.and_then(|p| unsafe { p.nearest_view_id() })
    }

    /// Attaches a left-click listener to this existing element (requires an element id).
    pub fn on_click(&mut self, action: UiAction) -> bool {
        // SAFETY: `inter` belongs to `div`, which has not been laid out yet.
        unsafe { listen::push_click(self.inter, self.syms, self.plugin, action, false) }
    }

    /// Attaches a right-click listener to this existing element (requires an element id).
    pub fn on_right_click(&mut self, action: UiAction) -> bool {
        // SAFETY: `inter` belongs to `div`, which has not been laid out yet.
        unsafe { listen::push_click(self.inter, self.syms, self.plugin, action, true) }
    }

    /// Attaches a raw mouse-down listener to this existing element (works without an element id).
    pub fn on_mouse_down(&mut self, action: UiMouseAction) -> bool {
        // SAFETY: `inter` belongs to `div`, which has not been laid out yet.
        unsafe { listen::push_mouse(self.inter, self.syms, self.plugin, action, false) }
    }

    /// Attaches a raw mouse-up listener to this existing element (works without an element id).
    pub fn on_mouse_up(&mut self, action: UiMouseAction) -> bool {
        // SAFETY: `inter` belongs to `div`, which has not been laid out yet.
        unsafe { listen::push_mouse(self.inter, self.syms, self.plugin, action, true) }
    }
}

#[cfg(test)]
mod tests;
