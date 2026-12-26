//! Builds the native elements `HookCaps::UI` plugins insert into Discord's window
//! (`plugins::api::Ui`), and hands clicks on them back to the plugin.
//!
//! Unlike the Settings pages, these elements are rebuilt for every frame Discord lays the target
//! out, so nothing in them may be pinned or interned per call: strings and click closures are
//! allocated by Discord's own allocator and freed by Discord together with the element.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::plugins::api::{Ui, UiAction, UiColor};
use crate::theme_hook::{hsla_to_rgba_u32, rgba_u32_to_hsla, Hsla, LivePalette};

use super::actions::Action;
use super::builder::Builder;
use super::raw_div::{RawAnyElement, RawButton, RawDiv, RcFnVtbl, SharedString};
use super::style::{
    gpui_frac, gpui_px, BtnSize, BtnVariant, ALIGN_CENTER, FG_ICON_MUTED, JUSTIFY_CENTER,
    OVERFLOW_HIDDEN, OVERFLOW_SCROLL,
};
use super::symbols::SYMBOLS;

/// Prefix on `ElementId`s of decorative [`Ui::Icon`] elements so `ui_tap` strips button mouse
/// listeners and lets clicks fall through to their host container.
pub(crate) const UI_ICON_ID_PREFIX: &str = "phencord-ui-icon-";

/// Value of the `Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>` behind an inserted button.
#[repr(C)]
#[derive(Clone, Copy)]
struct UiClick {
    plugin: u32,
    key: u32,
    arg: u64,
}

/// `drop_in_place` is a no-op (`UiClick` is plain data); Discord frees the `RcBox` with the size and
/// alignment given here, which is why the box comes from Discord's allocator (`ui_tap::alloc`).
static UI_CLICK_VTBL: RcFnVtbl = RcFnVtbl::sized(
    ui_click_callback as *const c_void,
    std::mem::size_of::<UiClick>(),
    std::mem::align_of::<UiClick>(),
);

const CLICK_REPEAT_WINDOW: Duration = Duration::from_millis(250);
const CLICK_LOG_LIMIT: u8 = 8;

static LAST_CLICK: Mutex<Option<(u32, u32, u64, Instant)>> = Mutex::new(None);
static CLICK_LOGS: AtomicU8 = AtomicU8::new(0);

fn is_repeat_of_same_click(click: &UiClick) -> bool {
    let now = Instant::now();
    let mut last = LAST_CLICK.lock().unwrap_or_else(PoisonError::into_inner);
    let repeat = last.is_some_and(|(plugin, key, arg, at)| {
        (plugin, key, arg) == (click.plugin, click.key, click.arg)
            && now.saturating_duration_since(at) < CLICK_REPEAT_WINDOW
    });
    if !repeat {
        *last = Some((click.plugin, click.key, click.arg, now));
    }
    repeat
}

unsafe extern "C" fn ui_click_callback(
    value: *const UiClick,
    event: *const c_void,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    if value.is_null() {
        return;
    }
    // SAFETY: Discord calls the closure with the `UiClick` inside the live `RcBox` built in
    // `click_rc`, which it keeps alive for the duration of the call, and `event` is null or a
    // live GPUI `ClickEvent`.
    let (click, clicks, modifiers) = unsafe {
        let click = value.read();
        let (clicks, modifiers, _) = crate::ui_tap::decode_click_event(event);
        (click, clicks, modifiers)
    };
    let repeat = is_repeat_of_same_click(&click);
    if CLICK_LOGS.fetch_add(1, Ordering::Relaxed) < CLICK_LOG_LIMIT {
        log::info!(
            "ui_kit: click callback value={value:p} event={event:p} plugin={} key={} repeat={repeat}",
            click.plugin,
            click.key
        );
    }
    if repeat {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        crate::plugins::call_on_ui_action(
            click.plugin as usize,
            UiAction {
                key: click.key,
                arg: click.arg,
                clicks,
                modifiers,
            },
        );
    });
}

/// Builds `ui` for the plugin with registry index `plugin`. `None` when the GPUI builders are not
/// available or a part could not be built.
pub(crate) fn build_ui(ui: &Ui, plugin: usize) -> Option<RawAnyElement> {
    let sym = SYMBOLS.get()?;
    let b = Builder::new(sym);
    let div = b.ui_div(ui, plugin)?;
    Some(b.div_into_any(div))
}

pub(crate) fn build_ui_around(
    ui: &Ui,
    plugin: usize,
    child: RawAnyElement,
) -> Result<RawAnyElement, RawAnyElement> {
    let Some(sym) = SYMBOLS.get() else {
        return Err(child);
    };
    let b = Builder::new(sym);
    match b.ui_div(ui, plugin) {
        Some(div) if sym.div_push_any.is_some() => {
            let div = b.push_any(div, child);
            Ok(b.div_into_any(div))
        }
        _ => Err(child),
    }
}

/// Appends `elem` to the children of a live `Div` (`children` points at `Div::children`).
///
/// # Safety
/// `children` must be the `SmallVec<[AnyElement; 2]>` of a `Div` that is not being laid out yet,
/// and `elem` must come from [`build_ui`] in the same frame.
pub(crate) unsafe fn push_child(children: *mut c_void, mut elem: RawAnyElement) -> bool {
    let Some(push) = SYMBOLS.get().and_then(|s| s.div_push_any) else {
        return false;
    };
    // SAFETY: the caller upholds the contract above; `div_push_any` grows the vector with
    // Discord's allocator and takes ownership of `elem`.
    unsafe { push(children, &raw mut elem) };
    true
}

/// Looks a Mana icon up by name (`Language`, `Copy`, ...).
pub(crate) fn icon_id(name: &str) -> Option<u16> {
    let names = &SYMBOLS.get()?.icons.as_ref()?.names;
    u16::try_from(names.iter().position(|n| n == name)?).ok()
}

fn url_tag(url: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    hasher.finish()
}

impl Builder {
    pub(super) fn ui_div(&self, ui: &Ui, plugin: usize) -> Option<RawDiv> {
        Some(match ui {
            Ui::Text {
                text,
                color,
                size,
                weight,
            } => {
                let color = color.map(|c| self.ui_color(c));
                let d = self.style_div(self.raw_div(), |s| {
                    if let Some(hsla) = color {
                        s.text_color(hsla);
                    }
                    if let Some(px) = *size {
                        s.font_size(px);
                    }
                    if let Some(w) = *weight {
                        s.font_weight(w);
                    }
                });
                self.push_owned_str(d, text)?
            }
            Ui::Icon { icon, size, color } => {
                let icon_num = icon_id(icon)?;
                let id = format!("{UI_ICON_ID_PREFIX}{plugin}-{icon}");
                let px = if size.is_finite() {
                    size.clamp(4.0, 256.0)
                } else {
                    20.0
                };
                // Non-interactive `icon_glyph` leaves `on_click` unset so clicks fall through.
                let mut btn = self.icon_glyph(&id, Some(icon_num), "");
                if let Some(off) = self.sym.button_min_width_off {
                    btn.put(off, 1u32);
                    btn.put(off + 4, px);
                }
                if let Some(off) = self.sym.button_height_off {
                    btn.put(off, 1u32);
                    btn.put(off + 4, px);
                }
                btn = self.with_custom_icon_size(btn, px);
                if let Some(packed) = color.and_then(|c| hsla_to_rgba_u32(self.ui_color(c))) {
                    if let Some(off) = self.sym.button_fg_off {
                        btn.put(off, 1u32);
                        btn.put(off + 4, packed);
                    }
                    if let Some(off) = self.sym.button_hover_fg_off {
                        btn.put(off, 1u32);
                        btn.put(off + 4, packed);
                    }
                }
                let wrap = self.style_div(self.flex(self.raw_div()), |s| {
                    s.size(gpui_frac(1.0), gpui_frac(1.0));
                    s.align_items(ALIGN_CENTER);
                    s.justify_content(JUSTIFY_CENTER);
                });
                self.push_button(wrap, btn)
            }
            Ui::IconButton {
                icon,
                fallback,
                tooltip,
                size,
                action,
                color,
            } => {
                let id = format!("phencord-ui-{plugin}-{}", action.key);
                let icon = icon_id(icon);
                let tint = self.icon_tint(*color);
                let mut btn = self.icon_button_styled(
                    &id,
                    icon,
                    fallback,
                    "",
                    *size,
                    None,
                    tint,
                    Action::Noop,
                );
                // The label of an icon-only button is its tooltip; without an icon it is the
                // fallback text shown in place of the icon.
                if icon.is_some() && self.sym.button_icon_only_off.is_some() {
                    self.set_owned_label(&mut btn, tooltip);
                }
                self.set_click(&mut btn, plugin, *action)?;
                let wrap = self.push_button(self.raw_div(), btn);
                self.with_hover_tooltip(wrap, tooltip, *size)
            }
            Ui::IconTip {
                icon,
                fallback,
                tooltip,
                size,
                color,
            } => {
                let id = format!("phencord-ui-{plugin}-tip-{icon}");
                let icon = icon_id(icon);
                let tint = self.icon_tint(*color);
                let mut btn = self.icon_button_styled(
                    &id,
                    icon,
                    fallback,
                    "",
                    *size,
                    None,
                    tint,
                    Action::Noop,
                );
                if icon.is_some() && self.sym.button_icon_only_off.is_some() {
                    self.set_owned_label(&mut btn, tooltip);
                }
                let wrap = self.push_button(self.raw_div(), btn);
                self.with_hover_tooltip(wrap, tooltip, *size)
            }
            Ui::Image { url, size, radius } => {
                if !url.starts_with("https://") {
                    return None;
                }
                let id = format!("phencord-ui-{plugin}-img-{:x}", url_tag(url));
                self.push_img_url(
                    self.raw_div(),
                    &id,
                    url,
                    clamp_px(*size, 4.0, 512.0, 32.0),
                    clamp_px(*radius, 0.0, 256.0, 0.0),
                )?
            }
            Ui::Styled { style, child } => {
                let div = self.ui_div(child, plugin)?;
                let div = self.style_div(div, |s| s.apply(style, |color| self.ui_color(color)));
                if style.occlude {
                    self.occlude(div)
                } else {
                    div
                }
            }
            Ui::Button { label, action } => {
                let id = format!("phencord-ui-{plugin}-{}", action.key);
                let mut btn =
                    self.button(&id, "", BtnVariant::Secondary, BtnSize::Sm, Action::Noop);
                self.set_owned_label(&mut btn, label);
                self.set_click(&mut btn, plugin, *action)?;
                self.push_button(self.raw_div(), btn)
            }
            Ui::Clickable { action, child } => {
                let inner = self.ui_div(child, plugin)?;
                let id = format!("phencord-ui-{plugin}-click-{}-{}", action.key, action.arg);
                let mut div = self.push_div(self.with_id(self.raw_div(), &id), inner);
                if let Some(interactivity) = self.sym.div_interactivity {
                    // SAFETY: `div` was just built and is not laid out yet.
                    let inter = unsafe { interactivity(&raw mut div) };
                    // SAFETY: `inter` is the live `Interactivity` of `div` when not null.
                    let attached = !inter.is_null()
                        && unsafe { crate::ui_tap::push_click(inter, plugin, *action) };
                    if !attached {
                        log::warn!("ui_kit: click listener could not be attached");
                    }
                }
                div
            }
            Ui::ScrollColumn { gap, children } => {
                let id = format!("phencord-ui-{plugin}-scroll");
                let base = self.with_id(self.flex_col(self.flex(self.raw_div())), &id);
                let mut d = self.style_div(base, |s| {
                    s.gap(*gap, *gap);
                    s.min_height(gpui_px(0.0));
                    s.overflow(OVERFLOW_HIDDEN, OVERFLOW_SCROLL);
                });
                for child in children {
                    d = self.push_div(d, self.ui_div(child, plugin)?);
                }
                d
            }
            Ui::Row { gap, children } | Ui::Column { gap, children } => {
                let column = matches!(ui, Ui::Column { .. });
                let base = self.flex(self.raw_div());
                let base = if column { self.flex_col(base) } else { base };
                let mut d = self.style_div(base, |s| {
                    s.gap(*gap, *gap);
                    if !column {
                        s.align_items(ALIGN_CENTER);
                    }
                });
                for child in children {
                    d = self.push_div(d, self.ui_div(child, plugin)?);
                }
                d
            }
        })
    }

    fn icon_tint(&self, color: Option<UiColor>) -> Option<(u32, u32)> {
        let packed = color.and_then(|c| hsla_to_rgba_u32(self.ui_color(c)));
        Some(packed.map_or(FG_ICON_MUTED, |rgba| (rgba, rgba)))
    }

    fn ui_color(&self, color: UiColor) -> Hsla {
        color_from(&self.pal, color)
    }

    /// Like `push_str`, but the string belongs to Discord instead of Phencord's intern table.
    pub(super) fn push_owned_str(&self, mut parent: RawDiv, text: &str) -> Option<RawDiv> {
        let child_str = self.sym.div_child_str?;
        let ss = crate::ui_tap::owned_shared_string(text)?;
        let mut out = RawDiv::zeroed();
        // SAFETY: `div_child_str` takes ownership of `ss`, a string Discord's allocator owns.
        unsafe { child_str(&raw mut out, &raw mut parent, &raw const ss) };
        Some(out)
    }

    /// Replaces the interned label `button_new` got with a string Discord owns. Without a known
    /// label field the (empty) interned one stays.
    fn set_owned_label(&self, btn: &mut RawButton, label: &str) {
        let Some(off) = self.sym.button_label_off else {
            return;
        };
        if let Some(ss) = crate::ui_tap::owned_shared_string(label) {
            // The replaced label is an inline or static string, nothing to free.
            btn.put::<SharedString>(off, ss);
        }
    }

    /// Points the button's `on_click` at a fresh `Rc` that reports `action` to `plugin`.
    fn set_click(&self, btn: &mut RawButton, plugin: usize, action: UiAction) -> Option<()> {
        let click = UiClick {
            plugin: u32::try_from(plugin).ok()?,
            key: action.key,
            arg: action.arg,
        };
        let rc = crate::ui_tap::rc_box(click)?;
        btn.put(self.sym.button_on_click_off, rc);
        btn.put(self.sym.button_on_click_off + 8, &raw const UI_CLICK_VTBL);
        Some(())
    }
}

fn clamp_px(px: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if px.is_finite() {
        px.clamp(min, max)
    } else {
        fallback
    }
}

/// A plugin colour in Discord's live theme.
pub(crate) fn ui_color(color: UiColor) -> Hsla {
    color_from(&crate::theme_hook::live_palette(), color)
}

fn color_from(pal: &LivePalette, color: UiColor) -> Hsla {
    match color {
        UiColor::Normal => pal.text_primary,
        UiColor::Strong => pal.text_strong,
        UiColor::Muted => pal.text_muted,
        UiColor::Link => pal.text_link,
        UiColor::Error => pal.text_error,
        UiColor::Rgb(rgb) => rgba_u32_to_hsla((rgb << 8) | 0xff),
    }
}
