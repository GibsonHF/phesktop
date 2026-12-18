//! Cross-platform binary image parser (Mach-O 64, PE32+, ELF 64) and signature
//! locators for Discord Phoenix on `aarch64` and `x86_64`.

#[forbid(unsafe_code)]
pub mod arch_arm64;
#[forbid(unsafe_code)]
pub mod arch_x64;
pub mod elf;
#[forbid(unsafe_code)]
pub mod func_decode;
pub mod image;
#[forbid(unsafe_code)]
pub mod imports;
#[forbid(unsafe_code)]
pub mod locate;
#[forbid(unsafe_code)]
pub mod locate_actions;
#[forbid(unsafe_code)]
pub mod locate_fakenitro;
#[forbid(unsafe_code)]
pub mod locate_gpui;
#[forbid(unsafe_code)]
pub mod locate_menus;
#[forbid(unsafe_code)]
pub mod locate_plugins;
#[forbid(unsafe_code)]
pub mod locate_settings;
pub mod macho;
#[forbid(unsafe_code)]
pub mod patcher;
pub mod pe;

pub use image::{Arch, BinaryFormat, BinaryImage, CodeRef, Section};
pub use locate::{
    AccessGateSigs, GatewaySigs, ManaThemeSigs, ScanReport, SemanticTokenEntry,
    SCAN_SCHEMA_VERSION, locate_all,
};
pub use locate_actions::{ActionSigs, OpsActionSigs, RestActionSigs, StoreActionSigs};
pub use locate_fakenitro::FakeNitroSigs;
pub use locate_gpui::{GpuiSigs, StyleOffsets, UiTapSigs};
pub use locate_menus::MenuSigs;
pub use locate_plugins::{
    AvatarZoomSigs, BetterFolderSigs, ClientActionSigs, CodePatch, ComposerHookSigs, EventReg,
    FloatLoadSite, GatewayEventLayout, HiddenChannelSigs, MessageGateSigs, PluginHookSigs,
    PresenceLoopSigs,
};
pub use locate_settings::{SettingsIcons, SettingsSigs, VisibilityGuardSig};
