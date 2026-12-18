//! Safe types for plugins that change Discord's interface (`HookCaps::UI`).
//!
//! A plugin names the elements it wants in [`NativePlugin::ui_targets`](super::NativePlugin) and
//! gets each of them in `on_ui` right before Discord lays the element out, every time it does. It
//! can insert native elements described by [`Ui`], remove children or hide the element. Texts
//! inside the elements named in `ui_text_scopes` reach `on_ui_text` and can be rewritten there.
//! Clicks on inserted buttons come back through `on_ui_action`.
//!
//! Discord keeps unchanged parts of the window between frames. Phencord lays the window out again
//! when UI plugins are switched or the config changes; a plugin whose output changes for another
//! reason than that or Discord's own re-render calls `PluginContext::refresh_ui`.

/// Picks Discord elements by what identifies them in Discord's element tree (`lab tree` shows it).
// Plugin API: not every part has a consumer plugin yet.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiTarget {
    /// Element id: the full name (`tb-pins`) or the name part of a numbered id (`msg` in
    /// `msg#<message id>`). When the id belongs to a component rather than a `Div`, the targets are
    /// the outermost `Div`s with an id inside it.
    Id(&'static str),
    /// Element id that starts with this text, for ids that carry data in the name itself such as
    /// `embed-article-<message id>-<n>`. Components are handled as for `Id`.
    IdPrefix(&'static str),
    /// Automation id, for example `chat-composer` or `cm1-root-reply`.
    Automation(&'static str),
    /// Accessibility label, for example `Message Actions`.
    Label(&'static str),
    /// The element that directly contains an element picked by the inner target, also when Discord
    /// wraps that element in a component. It is learned from the frame in which the inner element
    /// is laid out, so `on_ui` sees the container from the next frame on (Phencord asks Discord
    /// for that frame at once). Only containers with an element id or a stable position under one
    /// can be learned. Nested, it goes further up: `ParentOf(&ParentOf(&x))` is the element
    /// around that container (four levels at most).
    ParentOf(&'static UiTarget),
    /// Every `Div` inside an element or component picked by the inner target, including anonymous
    /// `Div`s that carry no element id of their own.
    Within(&'static UiTarget),
}

/// Text colour from Discord's live theme, or a fixed `0xRRGGBB`.
const CHAT_BAR_ANCHOR: UiTarget = UiTarget::Id("apps");
pub const CHAT_BAR_BUTTONS: UiTarget = UiTarget::ParentOf(&CHAT_BAR_ANCHOR);

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiColor {
    Normal,
    Strong,
    Muted,
    Link,
    Error,
    Rgb(u32),
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UiLength {
    Px(f32),
    Fraction(f32),
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiStyle {
    pub padding: Option<[f32; 4]>,
    pub margin: Option<[f32; 4]>,
    pub gap: Option<f32>,
    pub width: Option<UiLength>,
    pub height: Option<UiLength>,
    pub min_width: Option<UiLength>,
    pub min_height: Option<UiLength>,
    pub background: Option<UiColor>,
    pub text_color: Option<UiColor>,
    pub border_color: Option<UiColor>,
    pub border_width: Option<f32>,
    pub corner_radius: Option<f32>,
    pub opacity: Option<f32>,
    pub font_size: Option<f32>,
    pub font_weight: Option<f32>,
    pub flex_grow: Option<f32>,
    pub flex_shrink: Option<f32>,
    pub absolute_inset: Option<[f32; 4]>,
    pub occlude: bool,
}

#[allow(dead_code)]
impl UiStyle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn padding(mut self, top: f32, right: f32, bottom: f32, left: f32) -> Self {
        self.padding = Some([top, right, bottom, left]);
        self
    }

    pub fn margin(mut self, top: f32, right: f32, bottom: f32, left: f32) -> Self {
        self.margin = Some([top, right, bottom, left]);
        self
    }

    pub fn gap(mut self, px: f32) -> Self {
        self.gap = Some(px);
        self
    }

    pub fn width(mut self, width: UiLength) -> Self {
        self.width = Some(width);
        self
    }

    pub fn height(mut self, height: UiLength) -> Self {
        self.height = Some(height);
        self
    }

    pub fn min_width(mut self, width: UiLength) -> Self {
        self.min_width = Some(width);
        self
    }

    pub fn min_height(mut self, height: UiLength) -> Self {
        self.min_height = Some(height);
        self
    }

    pub fn background(mut self, color: UiColor) -> Self {
        self.background = Some(color);
        self
    }

    pub fn text_color(mut self, color: UiColor) -> Self {
        self.text_color = Some(color);
        self
    }

    pub fn border(mut self, width: f32, color: UiColor) -> Self {
        self.border_width = Some(width);
        self.border_color = Some(color);
        self
    }

    pub fn corner_radius(mut self, px: f32) -> Self {
        self.corner_radius = Some(px);
        self
    }

    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = Some(opacity);
        self
    }

    pub fn font_size(mut self, px: f32) -> Self {
        self.font_size = Some(px);
        self
    }

    pub fn font_weight(mut self, weight: f32) -> Self {
        self.font_weight = Some(weight);
        self
    }

    pub fn flex_grow(mut self, grow: f32) -> Self {
        self.flex_grow = Some(grow);
        self
    }

    pub fn flex_shrink(mut self, shrink: f32) -> Self {
        self.flex_shrink = Some(shrink);
        self
    }

    pub fn absolute(mut self, top: f32, right: f32, bottom: f32, left: f32) -> Self {
        self.absolute_inset = Some([top, right, bottom, left]);
        self
    }

    pub fn occlude(mut self) -> Self {
        self.occlude = true;
        self
    }
}

/// Modifier key bitmask reported in [`UiAction::modifiers`] and matched by [`UiMouseAction`].
pub const MOD_CTRL: u8 = 1;
pub const MOD_SHIFT: u8 = 2;
pub const MOD_ALT: u8 = 4;
pub const MOD_PLATFORM: u8 = 8;

/// What a click or mouse listener reports to `on_ui_action`: a plugin-defined key, an argument
/// (such as a message or role id), click count, and active modifier keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct UiAction {
    pub key: u32,
    pub arg: u64,
    /// Click count (`1` for a single or keyboard click, `2` for a double-click).
    pub clicks: u8,
    /// Modifier bitmask (`MOD_CTRL | MOD_SHIFT | MOD_ALT | MOD_PLATFORM`).
    pub modifiers: u8,
}

#[allow(dead_code)]
impl UiAction {
    pub const fn new(key: u32, arg: u64) -> Self {
        Self {
            key,
            arg,
            clicks: 0,
            modifiers: 0,
        }
    }
}

/// Mouse button codes matching GPUI's `MouseButton` discriminant.
#[allow(dead_code)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Back = 0,
    Forward = 1,
    Left = 2,
    Right = 3,
    Middle = 4,
}

/// GPUI event dispatch phase.
#[allow(dead_code)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DispatchPhase {
    Bubble = 0,
    Capture = 1,
}

/// Configuration for a raw mouse-down or mouse-up listener attached to an existing element.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UiMouseAction {
    pub button: MouseButton,
    pub phase: DispatchPhase,
    /// Optional exact modifier bitmask filter (`None` matches any modifier state).
    pub modifiers: Option<u8>,
    /// When `true`, clears GPUI's propagation flag so subsequent listeners do not run.
    pub stop_propagation: bool,
    /// When `true`, the listener fires when the pointer is inside the element's bounds even if
    /// GPUI's hit test does not report the element as hovered (occluded or non-hit-testable rows).
    pub by_bounds: bool,
    pub action: UiAction,
}

#[allow(dead_code)]
impl UiMouseAction {
    pub const fn new(button: MouseButton, phase: DispatchPhase, action: UiAction) -> Self {
        Self {
            button,
            phase,
            modifiers: None,
            stop_propagation: false,
            by_bounds: false,
            action,
        }
    }

    pub const fn with_modifiers(mut self, modifiers: u8) -> Self {
        self.modifiers = Some(modifiers);
        self
    }

    pub const fn stop_propagation(mut self) -> Self {
        self.stop_propagation = true;
        self
    }

    pub const fn by_bounds(mut self) -> Self {
        self.by_bounds = true;
        self
    }
}

/// Native elements a plugin inserts, built with Discord's own components.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub enum Ui {
    /// A line of text in the surrounding font.
    Text {
        text: String,
        color: Option<UiColor>,
        size: Option<f32>,
        weight: Option<f32>,
    },
    /// Non-interactive Mana icon glyph (`Folder`, `Copy`, ...); clicks fall through to parents.
    Icon {
        icon: &'static str,
        size: f32,
        color: Option<UiColor>,
    },
    /// Discord's icon button with a hover tooltip. `icon` is a Mana icon name such as `Language`,
    /// `Copy` or `Bell`; an unknown name shows `fallback` text instead.
    IconButton {
        icon: &'static str,
        fallback: &'static str,
        tooltip: String,
        size: f32,
        action: UiAction,
        color: Option<UiColor>,
    },
    IconTip {
        icon: &'static str,
        fallback: &'static str,
        tooltip: String,
        size: f32,
        color: Option<UiColor>,
    },
    /// Discord's text button.
    Button { label: String, action: UiAction },
    Image {
        url: String,
        size: f32,
        radius: f32,
    },
    Styled { style: UiStyle, child: Box<Ui> },
    /// Children side by side, centred vertically.
    Row { gap: f32, children: Vec<Ui> },
    /// Children below each other.
    Column { gap: f32, children: Vec<Ui> },
    /// Children below each other; scrolls vertically when they do not fit the height it is given.
    ScrollColumn { gap: f32, children: Vec<Ui> },
    /// Reports `action` to `on_ui_action` when the element inside is clicked.
    Clickable { action: UiAction, child: Box<Ui> },
}

#[allow(dead_code)]
impl Ui {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            color: None,
            size: None,
            weight: None,
        }
    }

    /// A non-interactive Mana icon glyph sized in logical pixels.
    pub fn icon(icon: &'static str, size: f32) -> Self {
        Self::Icon {
            icon,
            size,
            color: None,
        }
    }

    /// Sets the colour of a text, icon or icon button, other kinds stay unchanged.
    pub fn color(mut self, value: UiColor) -> Self {
        match &mut self {
            Self::Text { color, .. }
            | Self::Icon { color, .. }
            | Self::IconButton { color, .. }
            | Self::IconTip { color, .. } => *color = Some(value),
            _ => {}
        }
        self
    }

    /// Sets the font size in pixels of a [`Ui::Text`], other kinds stay unchanged.
    pub fn size(mut self, px: f32) -> Self {
        if let Self::Text { size, .. } = &mut self {
            *size = Some(px);
        }
        self
    }

    /// Sets the font weight (400 regular, 600 semibold) of a [`Ui::Text`].
    pub fn weight(mut self, value: f32) -> Self {
        if let Self::Text { weight, .. } = &mut self {
            *weight = Some(value);
        }
        self
    }

    /// An icon button the size of the buttons in Discord's message hover bar.
    pub fn icon_button(icon: &'static str, tooltip: impl Into<String>, action: UiAction) -> Self {
        Self::IconButton {
            icon,
            fallback: "?",
            tooltip: tooltip.into(),
            size: 28.0,
            action,
            color: None,
        }
    }

    pub fn icon_tip(icon: &'static str, tooltip: impl Into<String>) -> Self {
        Self::IconTip {
            icon,
            fallback: "?",
            tooltip: tooltip.into(),
            size: 20.0,
            color: None,
        }
    }

    pub fn image(url: impl Into<String>, size: f32) -> Self {
        Self::Image {
            url: url.into(),
            size,
            radius: 4.0,
        }
    }

    pub fn avatar(url: impl Into<String>, size: f32) -> Self {
        Self::Image {
            url: url.into(),
            size,
            radius: size / 2.0,
        }
    }

    pub fn styled(self, style: UiStyle) -> Self {
        Self::Styled {
            style,
            child: Box::new(self),
        }
    }

    pub fn button(label: impl Into<String>, action: UiAction) -> Self {
        Self::Button {
            label: label.into(),
            action,
        }
    }

    pub fn row(gap: f32, children: Vec<Ui>) -> Self {
        Self::Row { gap, children }
    }

    pub fn column(gap: f32, children: Vec<Ui>) -> Self {
        Self::Column { gap, children }
    }

    pub fn scroll_column(gap: f32, children: Vec<Ui>) -> Self {
        Self::ScrollColumn { gap, children }
    }

    pub fn clickable(self, action: UiAction) -> Self {
        Self::Clickable {
            action,
            child: Box::new(self),
        }
    }
}

#[cfg(test)]
#[path = "ui_tests.rs"]
mod tests;
