//! Cross-platform `.theme.css` parser, Vencord/BetterDiscord variable alias mapper,
//! and Discord Phoenix `ManaTheme` / `SemanticColors` engine.

#[forbid(unsafe_code)]
pub mod aliases;
#[forbid(unsafe_code)]
pub mod color;
#[forbid(unsafe_code)]
pub mod css;
pub mod engine;

pub use color::Color;
pub use css::{ParsedTheme, ThemeBackdropOverride, ThemeMeta, ThemeMode};
pub use engine::{ThemeEngine, ThemeStateSnapshot};
