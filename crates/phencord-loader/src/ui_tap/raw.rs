//! Reading and changing Discord's live elements.
//!
//! Layouts verified on Discord Phoenix 2.0.101081 for Windows x64 and macOS arm64, where they are
//! identical. Offsets that move between builds come from sigscan (`UiTapSigs`, `StyleOffsets`),
//! the fixed ones below are part of what `locate_ui_tap` checks before it reports a match.

use phencord_sigscan::StyleOffsets;

use crate::gpui::RawAnyElement;
use crate::plugins::api::UiStyle;

/// `Div::children`, a `SmallVec<[AnyElement; 2]>`. The word after the two inline elements is the
/// capacity, which holds the length while the elements are inline; on the heap the first two
/// words are `(ptr, len)`.
const CHILDREN_OFF: usize = 0x40;
const SMALLVEC_CAP_OFF: usize = 0x40;
const SMALLVEC_INLINE: usize = 2;
/// `AnyElement`: the frame arena's `Rc<Cell<bool>>` validity flag, the element (`data`, `vtable`)
/// and a word that is zero for every element seen so far.
const ANY_ELEMENT_SIZE: usize = 0x20;
const ANY_ELEMENT_EXTRA_OFF: usize = 0x18;

/// `ElementId` variants Phencord reads, and the `None` niche of `Option<ElementId>` and
/// `Option<SharedString>`.
const ID_VIEW: u8 = 0;
const ID_INTEGER: u8 = 1;
const ID_NAME: u8 = 2;
const ID_NAMED_INTEGER: u8 = 5;
const ID_NAMED_CHILD: u8 = 8;
const NONE_TAG: u8 = 0xff;

/// `gpui::Display::None` in `StyleRefinement::display` (`Option<Display>`).
const DISPLAY_NONE: u8 = 3;
/// `Option<Fill>` discriminant at `StyleRefinement::background + 4`: `0 = Some(Fill::Solid)`.
const FILL_SOLID_TAG: u32 = 0;
/// `Length` tag of a fixed pixel size in `StyleRefinement::size`, with the `f32` in the high word.
const LENGTH_PX_TAG: u32 = 0;

/// Size of an `ElementId`, and the `ArcInner` counts before the ids of a `GlobalElementId`
/// (`Arc<[ElementId]>`).
const ELEMENT_ID_SIZE: usize = 0x28;
const ARC_HEADER: usize = 16;
/// `Window::element_id_stack` inline `SmallVec<[ElementId; 32]>` capacity and cap-field offset.
const ID_STACK_INLINE: usize = 32;
const ID_STACK_CAP_OFF: usize = ID_STACK_INLINE * ELEMENT_ID_SIZE;
/// Deepest id path Phencord reads; Discord's are about 30 ids deep.
const MAX_PATH: usize = 1024;

/// Reads a `SharedString` (inline, static or `Arc<str>`); `None` for the `0xff` niche.
///
/// # Safety
/// `p` must point at a live `SharedString` or `Option<SharedString>` that outlives `'a`.
pub(super) unsafe fn shared_str<'a>(p: *const u8) -> Option<&'a str> {
    // SAFETY: per the contract `p` is a `SharedString`: tag at 0, then inline bytes or
    // `(ptr, len)` at 8 and 16 (for `Arc<str>` the text starts 16 bytes into the `ArcInner`).
    unsafe {
        let tag = *p;
        let (text, len) = match tag {
            0..=0x17 => (p.add(1), tag as usize),
            0x18 => (
                p.add(8).cast::<*const u8>().read_unaligned(),
                p.add(16).cast::<usize>().read_unaligned(),
            ),
            0x19 => {
                let inner = p.add(8).cast::<*const u8>().read_unaligned();
                if inner.is_null() {
                    return None;
                }
                (inner.add(16), p.add(16).cast::<usize>().read_unaligned())
            }
            _ => return None,
        };
        if len == 0 {
            return Some("");
        }
        if text.is_null() || len > 1 << 20 {
            return None;
        }
        std::str::from_utf8(std::slice::from_raw_parts(text, len)).ok()
    }
}

/// An element id as plugins see it: `msg#123` is `name` `msg` with `number` 123.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ElementId<'a> {
    pub(super) name: &'a str,
    pub(super) number: Option<u64>,
}

/// Reads an `Option<ElementId>`.
///
/// # Safety
/// `p` must point at a live `Option<ElementId>` that outlives `'a`.
pub(super) unsafe fn element_id<'a>(p: *const u8) -> Option<ElementId<'a>> {
    // SAFETY: per the contract; `Integer` and `NamedInteger` keep the number at 8, `Name` its
    // string at 8, `NamedInteger` and `NamedChild` the name at 0x10.
    unsafe {
        let number = || p.add(8).cast::<u64>().read_unaligned();
        match *p {
            ID_NAME => Some(ElementId {
                name: shared_str(p.add(8))?,
                number: None,
            }),
            ID_NAMED_INTEGER => Some(ElementId {
                name: shared_str(p.add(0x10))?,
                number: Some(number()),
            }),
            ID_NAMED_CHILD => Some(ElementId {
                name: shared_str(p.add(0x10))?,
                number: None,
            }),
            ID_INTEGER => Some(ElementId {
                name: "",
                number: Some(number()),
            }),
            NONE_TAG => None,
            _ => None,
        }
    }
}

/// A `GlobalElementId`: the ids from the window's root down to an element, its own id last. Next
/// to the ids of `Div`s it holds those of the components around them (`embed-article-…`).
#[derive(Clone, Copy)]
pub(super) struct IdPath {
    ids: *const u8,
    len: usize,
}

impl IdPath {
    /// # Safety
    /// `gid` must be null or point at a live `GlobalElementId`.
    pub(super) unsafe fn read(gid: *const u8) -> Option<Self> {
        if gid.is_null() {
            return None;
        }
        // SAFETY: per the contract `gid` is an `Arc<[ElementId]>`: `(ArcInner, len)`.
        let (inner, len) = unsafe {
            (
                gid.cast::<*const u8>().read_unaligned(),
                gid.add(8).cast::<usize>().read_unaligned(),
            )
        };
        (!inner.is_null() && (1..=MAX_PATH).contains(&len)).then(|| Self {
            ids: inner.wrapping_add(ARC_HEADER),
            len,
        })
    }

    /// Reads `Window::element_id_stack` (`SmallVec<[ElementId; 32]>`) while a `Div` is laid out.
    ///
    /// # Safety
    /// `window` must be null or point at a live `gpui::Window` with `stack_off` verified by sigscan.
    pub(super) unsafe fn from_window_stack(window: *const u8, stack_off: usize) -> Option<Self> {
        if window.is_null() || stack_off == 0 {
            return None;
        }
        // SAFETY: per the contract `window + stack_off` is `SmallVec<[ElementId; 32]>`: inline
        // buffer of `32 * 0x28 = 0x500` bytes (or `(ptr, len)` when `cap > 32`) followed by `cap`.
        unsafe {
            let sv = window.add(stack_off);
            let cap = sv.add(ID_STACK_CAP_OFF).cast::<usize>().read_unaligned();
            let (ids, len) = if cap <= ID_STACK_INLINE {
                (sv, cap)
            } else {
                let ptr = sv.cast::<*const u8>().read_unaligned();
                let len = sv.add(8).cast::<usize>().read_unaligned();
                if len > cap {
                    return None;
                }
                (ptr, len)
            };
            (!ids.is_null() && (1..=MAX_PATH).contains(&len)).then_some(Self { ids, len })
        }
    }

    pub(super) fn len(self) -> usize {
        self.len
    }

    /// Hash of every id in the path, so two paths agree only when they name the same instances.
    ///
    /// # Safety
    /// The ids must still be live.
    pub(super) unsafe fn fingerprint(self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut feed = |bytes: &[u8]| {
            for &b in bytes {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        };
        for i in 0..self.len {
            // SAFETY: `i < self.len` and the ids are live per the contract.
            let entry = unsafe { self.ids.add(i * ELEMENT_ID_SIZE) };
            // SAFETY: each `ElementId` is `0x28` bytes.
            let raw = unsafe { std::slice::from_raw_parts(entry, ELEMENT_ID_SIZE) };
            feed(&raw[..1]);
            // SAFETY: the entry is live and `i` is in range.
            match unsafe { element_id(entry) } {
                Some(id) => {
                    feed(id.name.as_bytes());
                    feed(&id.number.unwrap_or(u64::MAX).to_le_bytes());
                }
                None => feed(&raw[4..12]),
            }
        }
        h
    }

    /// The path of the element around this one.
    pub(super) fn without_last(self) -> Self {
        Self {
            len: self.len.saturating_sub(1),
            ..self
        }
    }

    /// The id at depth `i` (0 is the window's root).
    ///
    /// # Safety
    /// The `GlobalElementId` must still be live and `i < len`.
    pub(super) unsafe fn get<'a>(self, i: usize) -> Option<ElementId<'a>> {
        // SAFETY: forwarded contract; the ids are consecutive `ElementId`s.
        unsafe { element_id(self.ids.add(i * ELEMENT_ID_SIZE)) }
    }

    /// Nearest `ElementId::View(EntityId)` (tag `0`, unaligned `u64` at `+4`) in this path.
    ///
    /// # Safety
    /// The `GlobalElementId` must still be live.
    pub(super) unsafe fn nearest_view_id(self) -> Option<u64> {
        for i in (0..self.len).rev() {
            // SAFETY: `i < self.len` and the `GlobalElementId` is live per the contract.
            let entry = unsafe { self.ids.add(i * ELEMENT_ID_SIZE) };
            // SAFETY: each `ElementId` is `0x28` bytes; tag at `+0`, `EntityId` (`u64`) at `+4`.
            if unsafe { *entry } == ID_VIEW {
                let entity_id = unsafe { entry.add(4).cast::<u64>().read_unaligned() };
                // `EntityId` is a slotmap key whose low 32-bit version is non-zero.
                if (entity_id as u32) != 0 {
                    return Some(entity_id);
                }
            }
        }
        None
    }
}

/// `(first element, length)` of a `Div`'s children.
///
/// # Safety
/// `div` must point at a live `Div`.
unsafe fn children(div: *mut u8) -> (*mut u8, usize) {
    // SAFETY: `div` is a live `Div`; its children `SmallVec` layout is described above.
    unsafe {
        let sv = div.add(CHILDREN_OFF);
        let cap = sv.add(SMALLVEC_CAP_OFF).cast::<usize>().read_unaligned();
        if cap <= SMALLVEC_INLINE {
            (sv, cap)
        } else {
            (
                sv.cast::<*mut u8>().read_unaligned(),
                sv.add(8).cast::<usize>().read_unaligned(),
            )
        }
    }
}

/// # Safety
/// `div` must point at a live `Div` and `len` must not exceed its children's capacity.
unsafe fn set_children_len(div: *mut u8, len: usize) {
    // SAFETY: same layout as in `children`.
    unsafe {
        let sv = div.add(CHILDREN_OFF);
        let cap_word = sv.add(SMALLVEC_CAP_OFF).cast::<usize>();
        if cap_word.read_unaligned() <= SMALLVEC_INLINE {
            cap_word.write_unaligned(len);
        } else {
            sv.add(8).cast::<usize>().write_unaligned(len);
        }
    }
}

/// Number of children of a `Div`.
///
/// # Safety
/// `div` must point at a live `Div`.
pub(super) unsafe fn children_len(div: *mut u8) -> usize {
    // SAFETY: forwarded contract.
    unsafe { children(div).1 }
}

/// Inserts `elem` at `index` (clamped to the end) into the children of `div`.
///
/// # Safety
/// `div` must be a live `Div` that is about to be laid out (its children are not borrowed), and
/// `elem` must come from `gpui::build_ui` in the same frame.
pub(super) unsafe fn insert_child(div: *mut u8, index: usize, elem: RawAnyElement) -> bool {
    // SAFETY: forwarded contract; `push_child` lets Discord grow the vector, the rotation then
    // only moves whole initialised elements within its length.
    unsafe {
        let before = children(div).1;
        if !crate::gpui::push_child(div.add(CHILDREN_OFF).cast(), elem) {
            return false;
        }
        let (data, len) = children(div);
        if len != before + 1 {
            return false;
        }
        let elems = std::slice::from_raw_parts_mut(data.cast::<[u8; ANY_ELEMENT_SIZE]>(), len);
        elems[index.min(before)..].rotate_right(1);
    }
    true
}

unsafe fn detach_child(
    div: *mut u8,
    index: usize,
) -> Option<([u8; ANY_ELEMENT_SIZE], *mut usize)> {
    unsafe {
        let (data, len) = children(div);
        if index >= len {
            return None;
        }
        let elem = data.add(index * ANY_ELEMENT_SIZE);
        let flag = elem.cast::<*mut usize>().read_unaligned();
        if elem
            .add(ANY_ELEMENT_EXTRA_OFF)
            .cast::<usize>()
            .read_unaligned()
            != 0
            || !is_validity_flag(flag)
        {
            return None;
        }
        let bytes = elem.cast::<[u8; ANY_ELEMENT_SIZE]>().read_unaligned();
        std::ptr::copy(
            elem.add(ANY_ELEMENT_SIZE),
            elem,
            (len - index - 1) * ANY_ELEMENT_SIZE,
        );
        set_children_len(div, len - 1);
        Some((bytes, flag))
    }
}

/// Removes the child at `index` from `div`. Only the `AnyElement` handle is dropped, which gives
/// up its reference to the arena's validity flag; the element itself belongs to the frame arena,
/// which drops it when the frame ends. Refuses elements that do not look like that.
///
/// # Safety
/// `div` must be a live `Div` that is about to be laid out (its children are not borrowed).
pub(super) unsafe fn remove_child(div: *mut u8, index: usize) -> bool {
    // SAFETY: forwarded contract; `index < len` keeps every access inside the children.
    let Some((_, flag)) = (unsafe { detach_child(div, index) }) else {
        return false;
    };
    unsafe { super::alloc::rc_release_flag(flag) };
    true
}

pub(super) unsafe fn take_child(div: *mut u8, index: usize) -> Option<RawAnyElement> {
    unsafe { detach_child(div, index) }.map(|(bytes, _)| RawAnyElement::from_bytes(bytes))
}

pub(super) unsafe fn move_child(div: *mut u8, from: usize, to: usize) -> bool {
    unsafe {
        let (data, len) = children(div);
        if from >= len || to >= len {
            return false;
        }
        let elems = std::slice::from_raw_parts_mut(data.cast::<[u8; ANY_ELEMENT_SIZE]>(), len);
        if from < to {
            elems[from..=to].rotate_left(1);
        } else {
            elems[to..=from].rotate_right(1);
        }
    }
    true
}

/// The arena shares one live flag between all its elements: `strong` counts them (more than one,
/// the arena holds a reference too), one weak reference, value `true`.
///
/// # Safety
/// `flag` must be null or readable for 17 bytes.
unsafe fn is_validity_flag(flag: *mut usize) -> bool {
    if flag.is_null() || !flag.is_aligned() {
        return false;
    }
    // SAFETY: per the contract.
    unsafe { *flag >= 2 && *flag.add(1) == 1 && *flag.add(2).cast::<u8>() == 1 }
}

/// Hides an element by setting `display: none` in its base style.
///
/// # Safety
/// `inter` must be the live `Interactivity` of a `Div` that is about to be laid out, `style_off`
/// and `display_off` the sigscan offsets of its base style box and of `display` in it.
pub(super) unsafe fn hide(inter: *mut u8, style_off: usize, display_off: usize) -> bool {
    // SAFETY: per the contract `inter + style_off` holds `Box<StyleRefinement>`.
    unsafe {
        let style = inter.add(style_off).cast::<*mut u8>().read_unaligned();
        if style.is_null() {
            return false;
        }
        *style.add(display_off) = DISPLAY_NONE;
    }
    true
}

pub(super) unsafe fn apply_style(
    inter: *mut u8,
    style_off: usize,
    st: StyleOffsets,
    style: &UiStyle,
) -> bool {
    unsafe {
        let base = inter.add(style_off).cast::<*mut u8>().read_unaligned();
        if base.is_null() {
            return false;
        }
        crate::gpui::write_ui_style(base, st, style);
    }
    true
}

/// Reads a solid background fill (`Option<Fill>` tag `0` at `background_off + 4`, `Hsla` at
/// `background_off + 8`) from `Interactivity::base_style` as `0x00RRGGBB`.
///
/// # Safety
/// `inter` must be a live `Interactivity`, `style_off` its `base_style` box offset, and
/// `background_off` the sigscan offset of `StyleRefinement::background`.
pub(super) unsafe fn read_background(
    inter: *const u8,
    style_off: usize,
    background_off: usize,
) -> Option<u32> {
    // SAFETY: per the contract `inter + style_off` holds `Box<StyleRefinement>`.
    let style = unsafe { inter.add(style_off).cast::<*const u8>().read_unaligned() };
    if style.is_null() {
        return None;
    }
    // SAFETY: `Option<Fill>` stores its `u32` tag at `+4` (`0 = Solid`, `2 = None`; `+0` is
    // padding) and `Hsla` (`[f32; 4]`) at `+8`.
    let tag = unsafe { style.add(background_off + 4).cast::<u32>().read_unaligned() };
    if tag != FILL_SOLID_TAG {
        return None;
    }
    let hsla = unsafe {
        style
            .add(background_off + 8)
            .cast::<[f32; 4]>()
            .read_unaligned()
    };
    crate::theme_hook::hsla_to_rgb_u32(hsla)
}

/// Fixed pixel width of the `Div` as Discord built it, `None` for any other kind of width.
///
/// # Safety
/// `inter` must be a live `Interactivity`, `style_off` its `base_style` box offset, and `st` the
/// sigscan offsets of `StyleRefinement`.
pub(super) unsafe fn read_width_px(
    inter: *const u8,
    style_off: usize,
    st: StyleOffsets,
) -> Option<f32> {
    // SAFETY: per the contract `inter + style_off` holds `Box<StyleRefinement>`.
    let style = unsafe { inter.add(style_off).cast::<*const u8>().read_unaligned() };
    if style.is_null() {
        return None;
    }
    // SAFETY: `size` lies inside the `StyleRefinement`; its first word is the width `Length`.
    let word = unsafe { style.add(st.size).cast::<u64>().read_unaligned() };
    (word as u32 == LENGTH_PX_TAG).then(|| f32::from_bits((word >> 32) as u32))
}

#[cfg(test)]
mod tests;
