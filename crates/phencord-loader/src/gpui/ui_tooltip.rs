use super::builder::Builder;
use super::raw_div::RawDiv;
use super::style::{gpui_px, StyleMut, POSITION_ABSOLUTE};

const HIDDEN_OPACITY: f32 = 0.001;
const LABEL_WIDTH: f32 = 120.0;
const LABEL_GAP: f32 = 4.0;

impl Builder {
    pub(super) fn with_hover_tooltip(&self, wrap: RawDiv, tooltip: &str, box_px: f32) -> RawDiv {
        let (Some(off), Some(size), Some(interactivity), Some(style_mut), Some(st)) = (
            self.sym.interactivity_hover_style_off,
            self.sym.interactivity_style_size,
            self.sym.div_interactivity,
            self.sym.div_style_mut,
            self.sym.style,
        ) else {
            return wrap;
        };
        if tooltip.is_empty() || st.opacity + 8 > size {
            return wrap;
        }
        let label = self.style_div(self.raw_div(), |s| {
            s.position(POSITION_ABSOLUTE);
            s.margin(box_px + LABEL_GAP, 0.0, 0.0, (box_px - LABEL_WIDTH) / 2.0);
            s.width(gpui_px(LABEL_WIDTH));
            s.padding(4.0, 6.0, 4.0, 6.0);
            s.corner_radii(6.0, 6.0, 6.0, 6.0);
            s.bg(self.pal.input_bg);
            s.text_color(self.pal.text_primary);
            s.font_size(12.0);
        });
        let Some(label) = self.push_owned_str(label, tooltip) else {
            return wrap;
        };
        let mut target = self.raw_div();
        unsafe {
            let pristine = style_mut(&raw mut target);
            let inter = interactivity(&raw mut target);
            if pristine.is_null() || inter.is_null() {
                return wrap;
            }
            let Some(hover) = own_hover_style(inter.add(off).cast(), pristine, size) else {
                return wrap;
            };
            StyleMut::new(hover, st).opacity(1.0);
        }
        let target = self.style_div(target, |s| {
            s.position(POSITION_ABSOLUTE);
            s.inset(0.0, 0.0, 0.0, 0.0);
            s.opacity(HIDDEN_OPACITY);
        });
        let target = self.push_div(target, label);
        self.push_div(wrap, target)
    }
}

unsafe fn own_hover_style(slot: *mut *mut u8, pristine: *const u8, size: usize) -> Option<*mut u8> {
    if unsafe { !slot.read_unaligned().is_null() } {
        return None;
    }
    let copy = unsafe { crate::ui_tap::owned_copy(pristine, size) }?;
    unsafe { slot.write_unaligned(copy) };
    Some(copy)
}

#[cfg(test)]
#[path = "tests_ui_tooltip.rs"]
mod tests;
