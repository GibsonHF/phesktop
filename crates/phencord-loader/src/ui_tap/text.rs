//! [`UiText`]: a text Discord just prepared for layout, as `on_ui_text` sees it.

use std::marker::PhantomData;

use crate::plugins::api::{UiColor, UiTarget};

use super::alloc::{drop_shared_string, owned_shared_string};
use super::node::Ancestors;
use super::raw::{shared_str, IdPath};
use super::TapSyms;

/// Text model (`UiTapSigs::text_model_rva`): the runs `Vec<TextRun>` (`cap`, `ptr`, `len`) and the
/// text, which follows the length. `locate_ui_tap` reports where the runs pointer sits
/// (`TapSyms::text_runs_off`); these are the offsets of the first layout.
#[cfg(test)]
const MODEL_RUNS_PTR_OFF: usize = 0xd8;
#[cfg(test)]
const MODEL_RUNS_LEN_OFF: usize = 0xe0;
#[cfg(test)]
const MODEL_TEXT_OFF: usize = 0xe8;
/// `TextRun`: colour (`Hsla`) at 0, byte length at 0x40.
const RUN_SIZE: usize = 0x90;
const RUN_COLOR_OFF: usize = 0;
const RUN_LEN_OFF: usize = 0x40;
/// Runs Phencord rewrites at most; real texts have a handful.
const MAX_RUNS: usize = 4096;

/// Per-frame layout context of the `Div` immediately enclosing a [`UiText`], captured from the
/// `Div` stack without re-walking siblings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextContext {
    /// 1-based ordinal of the enclosing `Div` among its parent `Div`'s laid-out `Div` children.
    pub div_ordinal: u32,
    /// 1-based ordinal of this text among texts laid out directly inside its enclosing `Div`.
    pub text_ordinal: u32,
    /// Whether the enclosing `Div` matched the reply-bar author slot under `el#BODY` (also set on
    /// 5-child slash-command invokers under `executed-command-line-*`, so callers pair it with the
    /// reply-bar path `…/{}/reveal/el/el`).
    pub is_reply_author: bool,
    /// Byte length of the `member-avatar-*` label seen inside the enclosing `member` `Div`
    /// (`0` if none was seen).
    pub member_avatar_label_len: usize,
}

/// A text right before Discord lays it out. Valid only inside `on_ui_text`. Every change applies
/// at once, so the next plugin sees it.
pub struct UiText<'a> {
    model: *mut u8,
    runs_off: usize,
    ancestors: Ancestors<'a>,
    context: TextContext,
    _frame: PhantomData<&'a mut u8>,
}

// Plugin API: not every part has a consumer plugin yet.
#[allow(dead_code)]
impl<'a> UiText<'a> {
    /// # Safety
    /// `model` must be a text model the original builder just filled, used by nobody else for
    /// `'a`, `ancestors` live `Interactivity`s of the `Div`s around it and `path` the live id path
    /// of the nearest of them with an id.
    pub(super) unsafe fn new(
        model: *mut u8,
        syms: &'static TapSyms,
        ancestors: &'a [*mut u8],
        path: Option<IdPath>,
        context: TextContext,
    ) -> Self {
        Self {
            model,
            runs_off: syms.text_runs_off,
            // SAFETY: forwarded contract.
            ancestors: unsafe { Ancestors::new(ancestors, path, syms) },
            context,
            _frame: PhantomData,
        }
    }

    pub fn text(&self) -> &str {
        // SAFETY: `model` holds an initialised text (see `new`).
        unsafe { shared_str(self.model.add(self.runs_off + 16)) }.unwrap_or("")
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

    /// Id name of the nearest enclosing element with an id, `member` for a text right inside
    /// `member#<user id>`.
    pub fn nearest_id(&self) -> Option<&str> {
        self.ancestors.nearest_id()
    }

    /// Element id names along the nearest enclosing id path, from root to nearest (`None` for
    /// unnamed ids such as `view:…`).
    pub fn id_path(
        &self,
    ) -> impl DoubleEndedIterator<Item = Option<&str>> + ExactSizeIterator + '_ {
        self.ancestors.id_path()
    }

    /// Enclosing `Div` frames from nearest to outermost as `(id_name, label)`. Lazy: reads
    /// `Interactivity` pointers only as iterated.
    pub fn ancestor_divs(&self) -> impl Iterator<Item = (Option<&str>, Option<&str>)> + '_ {
        self.ancestors.div_chain()
    }

    /// Layout context captured from the `Div` stack for this text.
    pub fn context(&self) -> TextContext {
        self.context
    }

    /// Whether the whole text is drawn in the theme's plain text colours, as Discord draws a name
    /// without a role colour.
    pub fn has_plain_color(&self) -> bool {
        self.drawn_in(&crate::theme_hook::plain_text_colors())
    }

    /// Whether every run is drawn in one of `colors`.
    fn drawn_in(&self, colors: &[[f32; 4]]) -> bool {
        let Some((ptr, n)) = self.raw_runs() else {
            return false;
        };
        (0..n).all(|i| {
            // SAFETY: `ptr` points at `n` initialised `TextRun`s.
            let have = unsafe {
                ptr.add(i * RUN_SIZE + RUN_COLOR_OFF)
                    .cast::<[f32; 4]>()
                    .read_unaligned()
            };
            colors.iter().any(|&c| same_color(have, c))
        })
    }

    fn raw_runs(&self) -> Option<(*mut u8, usize)> {
        // SAFETY: `model` is an initialised model (see `new`).
        let (ptr, len) = unsafe {
            (
                self.model
                    .add(self.runs_off)
                    .cast::<*mut u8>()
                    .read_unaligned(),
                self.model
                    .add(self.runs_off + 8)
                    .cast::<usize>()
                    .read_unaligned(),
            )
        };
        (!ptr.is_null() && (1..=MAX_RUNS).contains(&len)).then_some((ptr, len))
    }

    fn run_lens(&self) -> Option<Vec<usize>> {
        let (ptr, n) = self.raw_runs()?;
        // SAFETY: `ptr` points at `n` initialised `TextRun`s.
        Some(
            (0..n)
                .map(|i| unsafe {
                    ptr.add(i * RUN_SIZE + RUN_LEN_OFF)
                        .cast::<usize>()
                        .read_unaligned()
                })
                .collect(),
        )
    }

    /// Number of existing `TextRun`s in this text (`0` when unavailable).
    pub fn runs(&self) -> usize {
        self.raw_runs().map_or(0, |(_, n)| n)
    }

    /// Byte range within [`UiText::text`] covered by existing run `index`. Returns `None` if
    /// `index` is out of bounds or run lengths do not lie on UTF-8 character boundaries.
    pub fn run_range(&self, index: usize) -> Option<std::ops::Range<usize>> {
        let lens = self.run_lens()?;
        if index >= lens.len() {
            return None;
        }
        let text = self.text();
        let mut start = 0usize;
        for (i, &len) in lens.iter().enumerate() {
            let end = start.checked_add(len)?;
            if end > text.len() || !text.is_char_boundary(end) {
                return None;
            }
            if i == index {
                return Some(start..end);
            }
            start = end;
        }
        None
    }

    /// Colours existing run `index` without splitting or resizing runs.
    pub fn set_run_color(&mut self, index: usize, color: UiColor) -> bool {
        let Some((ptr, n)) = self.raw_runs() else {
            return false;
        };
        if index >= n {
            return false;
        }
        let hsla = crate::gpui::ui_color(color);
        // SAFETY: `ptr` points at `n` initialised `TextRun`s (`stride = RUN_SIZE = 0x90`,
        // `Hsla` colour at `+0`) owned by the model, and `index < n`.
        unsafe {
            ptr.add(index * RUN_SIZE + RUN_COLOR_OFF)
                .cast::<[f32; 4]>()
                .write_unaligned(hsla);
        }
        true
    }

    /// Replaces text and run lengths together; the runs must cover the new text exactly.
    fn replace(&mut self, text: &str, lens: &[usize]) -> bool {
        let Some((ptr, n)) = self.raw_runs() else {
            return false;
        };
        if lens.len() != n || lens.iter().sum::<usize>() != text.len() {
            return false;
        }
        let Some(ss) = owned_shared_string(text) else {
            return false;
        };
        // SAFETY: the model owns its text and its `n` runs; the old text is dropped exactly once
        // and replaced by one Discord's allocator owns.
        unsafe {
            let slot = self.model.add(self.runs_off + 16);
            drop_shared_string(slot);
            slot.cast::<crate::gpui::SharedString>().write_unaligned(ss);
            for (i, len) in lens.iter().enumerate() {
                ptr.add(i * RUN_SIZE + RUN_LEN_OFF)
                    .cast::<usize>()
                    .write_unaligned(*len);
            }
        }
        true
    }

    /// Replaces the whole text. With several differently styled runs the styles are spread over
    /// the new text in proportion; returns `false` (and changes nothing) when that is impossible.
    pub fn set_text(&mut self, text: &str) -> bool {
        let Some(lens) = self.run_lens() else {
            return false;
        };
        if lens.iter().sum::<usize>() != self.text().len() {
            return false;
        }
        match spread_runs(&lens, text) {
            Some(new) => self.replace(text, &new),
            None => false,
        }
    }

    /// Adds text at the end, in the style of the last run.
    pub fn append(&mut self, suffix: &str) -> bool {
        let Some(mut lens) = self.run_lens() else {
            return false;
        };
        let joined = format!("{}{suffix}", self.text());
        if let Some(last) = lens.last_mut() {
            *last += suffix.len();
        }
        self.replace(&joined, &lens)
    }

    /// Adds text at the start, in the style of the first run.
    pub fn prepend(&mut self, prefix: &str) -> bool {
        let Some(mut lens) = self.run_lens() else {
            return false;
        };
        let joined = format!("{prefix}{}", self.text());
        lens[0] += prefix.len();
        self.replace(&joined, &lens)
    }

    /// Colours the whole text.
    pub fn set_color(&mut self, color: UiColor) -> bool {
        let Some((ptr, n)) = self.raw_runs() else {
            return false;
        };
        let hsla = crate::gpui::ui_color(color);
        for i in 0..n {
            // SAFETY: `ptr` points at `n` initialised `TextRun`s owned by the model.
            unsafe {
                ptr.add(i * RUN_SIZE + RUN_COLOR_OFF)
                    .cast::<[f32; 4]>()
                    .write_unaligned(hsla);
            }
        }
        true
    }
}

/// New run lengths for `text` that keep the old proportions, every run at least one character and
/// every boundary on a character boundary.
fn spread_runs(old: &[usize], text: &str) -> Option<Vec<usize>> {
    let total: usize = old.iter().sum();
    match old.len() {
        0 => return None,
        1 => return Some(vec![text.len()]),
        _ if total == 0 => return None,
        _ => {}
    }
    let mut out = Vec::with_capacity(old.len());
    let (mut prev, mut cum) = (0usize, 0usize);
    for (i, len) in old.iter().enumerate() {
        cum += len;
        let end = if i + 1 == old.len() {
            text.len()
        } else {
            let mut cut = (cum as u128 * text.len() as u128 / total as u128) as usize;
            cut = cut.max(next_char(text, prev)?);
            while !text.is_char_boundary(cut) {
                cut += 1;
            }
            cut
        };
        if end <= prev || end > text.len() {
            return None;
        }
        out.push(end - prev);
        prev = end;
    }
    Some(out)
}

/// Colours equal up to rounding; the hue does not count for greys.
fn same_color(a: [f32; 4], b: [f32; 4]) -> bool {
    const EPS: f32 = 0.002;
    let close = |x: f32, y: f32| (x - y).abs() <= EPS;
    let hue = close(a[0], b[0]) || (a[0] - b[0]).abs() >= 1.0 - EPS || (a[1] <= EPS && b[1] <= EPS);
    hue && close(a[1], b[1]) && close(a[2], b[2]) && close(a[3], b[3])
}

/// The first character boundary after `at`, if `at` is not the end.
fn next_char(text: &str, at: usize) -> Option<usize> {
    text.get(at..)?.chars().next().map(|c| at + c.len_utf8())
}

#[cfg(test)]
mod tests;
