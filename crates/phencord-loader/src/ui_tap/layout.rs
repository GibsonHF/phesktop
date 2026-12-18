use std::cell::RefCell;
use std::collections::HashSet;

use phencord_sigscan::StyleOffsets;

use super::raw::IdPath;
use super::TapSyms;

const MAX_SEEN: usize = 4096;
const ROW_MARKER: &str = "row_body::Lowered";
const LENGTH_PX: u32 = 0;
const LENGTH_FRACTION: u32 = 2;

thread_local! {
    static SEEN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

struct Facts {
    display: Option<u8>,
    direction: Option<u8>,
    wrap: Option<u8>,
    position: Option<u8>,
    overflow: Option<(u8, u8)>,
    align: Option<u8>,
    width: Option<u64>,
    height: Option<u64>,
    gap: Option<(u64, u64)>,
}

fn name_of(table: &[&'static str], value: Option<u8>) -> &'static str {
    match value {
        None => "?",
        Some(v) => table.get(usize::from(v)).copied().unwrap_or("-"),
    }
}

fn length(raw: Option<u64>) -> String {
    let Some(raw) = raw else {
        return "?".to_owned();
    };
    let value = f32::from_bits((raw >> 32) as u32);
    match raw as u32 {
        LENGTH_PX => format!("{value}px"),
        LENGTH_FRACTION => format!("{}%", value * 100.0),
        _ => "-".to_owned(),
    }
}

impl Facts {
    unsafe fn read(inter: *const u8, syms: &TapSyms) -> Facts {
        let none = Facts {
            display: None,
            direction: None,
            wrap: None,
            position: None,
            overflow: None,
            align: None,
            width: None,
            height: None,
            gap: None,
        };
        let Some(st) = syms.style.as_ref() else {
            return none;
        };
        // SAFETY: `inter + style_off` holds `Box<StyleRefinement>` while the `Div` is laid out.
        let base = unsafe {
            inter
                .add(syms.style_off)
                .cast::<*const u8>()
                .read_unaligned()
        };
        if base.is_null() {
            return none;
        }
        // SAFETY: `base` is a live `StyleRefinement` and `st` holds its sigscan offsets.
        unsafe { Facts::from_style(base, syms.display_off, st) }
    }

    unsafe fn from_style(base: *const u8, display: Option<usize>, st: &StyleOffsets) -> Facts {
        // SAFETY: per the caller, every offset lies inside the `StyleRefinement` at `base`.
        let byte = |off: usize| unsafe { base.add(off).read_unaligned() };
        let word = |off: usize| unsafe { base.add(off).cast::<u64>().read_unaligned() };
        Facts {
            display: display.map(byte),
            direction: st.flex_direction.map(byte),
            wrap: Some(byte(st.flex_wrap)),
            position: Some(byte(st.position)),
            overflow: Some((byte(st.overflow), byte(st.overflow + 1))),
            align: Some(byte(st.align_items)),
            width: Some(word(st.size)),
            height: Some(word(st.size + 8)),
            gap: Some((word(st.gap), word(st.gap + 8))),
        }
    }

    fn describe(&self) -> String {
        let overflow = self.overflow.map_or_else(
            || "?".to_owned(),
            |(x, y)| {
                let names = ["visible", "clip", "hidden", "scroll"];
                format!("{}/{}", name_of(&names, Some(x)), name_of(&names, Some(y)))
            },
        );
        let gap = self.gap.map_or_else(
            || "?".to_owned(),
            |(x, y)| format!("{}/{}", length(Some(x)), length(Some(y))),
        );
        format!(
            "display={} dir={} wrap={} pos={} w={} h={} overflow={overflow} align={} gap={gap}",
            name_of(&["block", "flex", "grid", "none"], self.display),
            name_of(&["row", "col", "row-rev", "col-rev"], self.direction),
            name_of(&["no", "yes", "reverse"], self.wrap),
            name_of(&["rel", "abs"], self.position),
            length(self.width),
            length(self.height),
            name_of(
                &[
                    "start",
                    "end",
                    "flex-start",
                    "flex-end",
                    "center",
                    "baseline",
                    "stretch"
                ],
                self.align
            ),
        )
    }
}

fn line(path: &[&str], ordinal: u32, parent_children: Option<usize>, facts: &Facts) -> String {
    let count = parent_children.map_or_else(|| "?".to_owned(), |n| n.to_string());
    format!(
        "ui_tap layout: path={} idx={}/{count} {}",
        path.join(">"),
        ordinal.saturating_sub(1),
        facts.describe()
    )
}

/// # Safety
/// `div` and `inter` must be the live `Div` and `Interactivity` that are about to be laid out.
pub(super) unsafe fn record(
    div: *mut u8,
    inter: *const u8,
    syms: &TapSyms,
    path: Option<IdPath>,
    ordinal: u32,
    parent_children: Option<usize>,
) -> usize {
    // SAFETY: forwarded contract.
    let children = unsafe { super::raw::children_len(div) };
    let Some(path) = path else {
        return children;
    };
    let names: Vec<&str> = (0..path.len())
        // SAFETY: the path is live for the layout of `div` and every `i < len`.
        .map(|i| unsafe { path.get(i) }.map_or("?", |id| id.name))
        .collect();
    if !names.iter().any(|name| name.contains(ROW_MARKER)) {
        return children;
    }
    let key = format!("{}|{ordinal}", names.join(">"));
    let fresh = SEEN.with_borrow_mut(|seen| seen.len() < MAX_SEEN && seen.insert(key));
    if fresh {
        // SAFETY: forwarded contract.
        let facts = unsafe { Facts::read(inter, syms) };
        log::info!("{}", line(&names, ordinal, parent_children, &facts));
    }
    children
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_a_row_div() {
        let facts = Facts {
            display: Some(1),
            direction: Some(0),
            wrap: Some(0),
            position: Some(0),
            overflow: Some((0, 2)),
            align: Some(4),
            width: Some(u64::from(120.0f32.to_bits()) << 32),
            height: None,
            gap: Some((u64::from(4.0f32.to_bits()) << 32, 7)),
        };
        assert_eq!(
            line(&["a", "(anon)"], 3, Some(4), &facts),
            "ui_tap layout: path=a>(anon) idx=2/4 display=flex dir=row wrap=no pos=rel w=120px \
             h=? overflow=visible/hidden align=center gap=4px/-"
        );
    }

    #[test]
    fn unset_values_print_a_dash() {
        let facts = Facts {
            display: Some(4),
            direction: Some(4),
            wrap: Some(3),
            position: Some(2),
            overflow: None,
            align: Some(7),
            width: Some(5),
            height: Some(2 | u64::from(0.5f32.to_bits()) << 32),
            gap: None,
        };
        assert_eq!(
            line(&["a"], 1, None, &facts),
            "ui_tap layout: path=a idx=0/? display=- dir=- wrap=- pos=- w=- h=50% overflow=? \
             align=- gap=?"
        );
    }
}
