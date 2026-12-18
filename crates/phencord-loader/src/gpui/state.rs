//! Phencord Settings tabs, notice banner state, modal animation state, and filter/select state.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::native_input;
use crate::plugins::api::Ui;

struct NoticeState {
    text: String,
    tab: Tab,
    expires_at: Instant,
}

const NOTICE_TTL: Duration = Duration::from_secs(4);

static LAST_NOTICE: LazyLock<Mutex<Option<NoticeState>>> = LazyLock::new(|| Mutex::new(None));

pub(super) fn set_notice(msg: impl Into<String>) {
    *LAST_NOTICE.lock().unwrap_or_else(PoisonError::into_inner) = Some(NoticeState {
        text: msg.into(),
        tab: selected_tab(),
        expires_at: Instant::now() + NOTICE_TTL,
    });
}

pub(crate) fn set_updater_notice(msg: impl Into<String>) {
    *LAST_NOTICE.lock().unwrap_or_else(PoisonError::into_inner) = Some(NoticeState {
        text: msg.into(),
        tab: Tab::Updater,
        expires_at: Instant::now() + Duration::from_secs(12),
    });
}

pub fn clear_notice() {
    *LAST_NOTICE.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

pub(super) fn active_notice_for(tab: Tab) -> Option<String> {
    let mut slot = LAST_NOTICE.lock().unwrap_or_else(PoisonError::into_inner);
    match slot.as_ref() {
        Some(n) if n.tab == tab && Instant::now() < n.expires_at => Some(n.text.clone()),
        Some(_) => {
            *slot = None;
            None
        }
        None => None,
    }
}

// ---------------------------------------------------------------------------
// Phencord Settings Tabs (6 Vencord-style tabs) & UI sub-state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    General = 0,
    Plugins = 1,
    Themes = 2,
    Updater = 3,
    Cloud = 4,
    Backup = 5,
}

impl Tab {
    pub const ALL: [Self; 6] = [
        Self::General,
        Self::Plugins,
        Self::Themes,
        Self::Updater,
        Self::Cloud,
        Self::Backup,
    ];

    pub const fn sidebar_label(self) -> &'static str {
        match self {
            Self::General => "Phencord",
            Self::Plugins => "Plugins",
            Self::Themes => "Themes",
            Self::Updater => "Updater",
            Self::Cloud => "Cloud",
            Self::Backup => "Backup & Restore",
        }
    }

    pub const fn header_title(self) -> &'static str {
        match self {
            Self::General => "Phencord Settings",
            Self::Plugins => "Plugins",
            Self::Themes => "Themes",
            Self::Updater => "Phencord Updater",
            Self::Cloud => "Phencord Cloud",
            Self::Backup => "Backup & Restore",
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::General => "phencord-settings",
            Self::Plugins => "phencord-plugins",
            Self::Themes => "phencord-themes",
            Self::Updater => "phencord-updater",
            Self::Cloud => "phencord-cloud",
            Self::Backup => "phencord-backup",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PluginFilter {
    All,
    Working,
    NotWorking,
    Enabled,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ThemesSubTab {
    Local,
    Online,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PluginModal {
    FakeNitro,
    PluginInfo(String),
    ThemeInfo(String),
    Ui,
}

#[derive(Clone, Debug)]
pub(super) struct UiModal {
    pub(super) plugin: usize,
    pub(super) title: String,
    pub(super) body: Ui,
}

#[cfg(target_os = "macos")]
const MODAL_OPEN_ANIM: Duration = Duration::from_millis(170);
#[cfg(target_os = "macos")]
const MODAL_CLOSE_ANIM: Duration = Duration::from_millis(130);

#[derive(Clone, Debug)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) enum ModalState {
    Opening { modal: PluginModal, started: Instant },
    Open(PluginModal),
    Closing { modal: PluginModal, started: Instant },
}

impl ModalState {
    pub(super) fn modal(&self) -> &PluginModal {
        match self {
            Self::Opening { modal, .. } | Self::Open(modal) | Self::Closing { modal, .. } => modal,
        }
    }

    pub(super) fn is_closing(&self) -> bool {
        matches!(self, Self::Closing { .. })
    }

    /// Returns smooth eased animation progress in `0.0..=1.0` (`0` = hidden, `1` = fully open).
    pub(super) fn progress(&self) -> f32 {
        match self {
            #[cfg(target_os = "macos")]
            Self::Opening { started, .. } => {
                let t = (started.elapsed().as_secs_f32() / MODAL_OPEN_ANIM.as_secs_f32())
                    .clamp(0.0, 1.0);
                // Cubic ease-out (snappy Vencord/Discord spring feel).
                1.0 - (1.0 - t).powi(3)
            }
            #[cfg(not(target_os = "macos"))]
            Self::Opening { .. } => 1.0,
            Self::Open(_) => 1.0,
            #[cfg(target_os = "macos")]
            Self::Closing { started, .. } => {
                let t = (started.elapsed().as_secs_f32() / MODAL_CLOSE_ANIM.as_secs_f32())
                    .clamp(0.0, 1.0);
                // Quadratic ease-in fade-out.
                (1.0 - t).powi(2)
            }
            #[cfg(not(target_os = "macos"))]
            Self::Closing { .. } => 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OpenSelect {
    None,
    EmojiSize,
    StickerSize,
    WallpaperBlur,
    WallpaperDim,
    WallpaperOpacity,
    WallpaperFit,
    UpdateChannel,
}

static SELECTED_TAB: LazyLock<Mutex<Tab>> = LazyLock::new(|| Mutex::new(Tab::General));
pub(super) static PLUGIN_FILTER: LazyLock<Mutex<PluginFilter>> =
    LazyLock::new(|| Mutex::new(PluginFilter::All));
pub(super) static PLUGIN_TAG_FILTER: LazyLock<Mutex<String>> =
    LazyLock::new(|| Mutex::new("all".to_owned()));
pub(super) static THEMES_SUBTAB: LazyLock<Mutex<ThemesSubTab>> =
    LazyLock::new(|| Mutex::new(ThemesSubTab::Local));
pub(super) static UI_MODAL: LazyLock<Mutex<Option<UiModal>>> =
    LazyLock::new(|| Mutex::new(None));
pub(super) static OPEN_PLUGIN_MODAL: LazyLock<Mutex<Option<ModalState>>> =
    LazyLock::new(|| Mutex::new(None));
static MODAL_ANIM_GEN: AtomicU64 = AtomicU64::new(0);
pub(super) static OPEN_SELECT: LazyLock<Mutex<OpenSelect>> =
    LazyLock::new(|| Mutex::new(OpenSelect::None));

#[cfg(target_os = "macos")]
fn spawn_modal_anim_ticker(gen: u64, duration: Duration, clear_on_done: bool) {
    std::thread::spawn(move || {
        let started = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(12));
            if MODAL_ANIM_GEN.load(Ordering::Acquire) != gen {
                return;
            }
            let done = started.elapsed() >= duration;
            if done {
                let mut guard = OPEN_PLUGIN_MODAL
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if clear_on_done {
                    if matches!(*guard, Some(ModalState::Closing { .. })) {
                        *guard = None;
                    }
                } else if let Some(ModalState::Opening { modal, .. }) = guard.clone() {
                    *guard = Some(ModalState::Open(modal));
                }
                drop(guard);
                native_input::schedule_ui_refresh();
                return;
            }
            native_input::schedule_ui_refresh();
        }
    });
}

pub(super) fn open_modal(modal: PluginModal) {
    native_input::blur();
    *OPEN_SELECT
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
    #[cfg(target_os = "macos")]
    {
        *OPEN_PLUGIN_MODAL
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(ModalState::Opening {
            modal,
            started: Instant::now(),
        });
        let gen = MODAL_ANIM_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        spawn_modal_anim_ticker(gen, MODAL_OPEN_ANIM, false);
    }
    #[cfg(not(target_os = "macos"))]
    {
        MODAL_ANIM_GEN.fetch_add(1, Ordering::AcqRel);
        *OPEN_PLUGIN_MODAL
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(ModalState::Open(modal));
    }
}

#[allow(dead_code)]
pub fn open_ui_modal(plugin: usize, title: String, body: Ui) {
    *UI_MODAL.lock().unwrap_or_else(PoisonError::into_inner) = Some(UiModal {
        plugin,
        title,
        body,
    });
    open_modal(PluginModal::Ui);
}

pub fn has_ui_modal() -> bool {
    OPEN_PLUGIN_MODAL
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_some_and(|state| *state.modal() == PluginModal::Ui)
}

pub fn selected_tab() -> Tab {
    *SELECTED_TAB
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

pub fn select_tab(tab: Tab) {
    native_input::blur();
    *OPEN_SELECT
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
    let switched = {
        let mut cur = SELECTED_TAB
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let changed = *cur != tab;
        if changed {
            *cur = tab;
            clear_notice();
        }
        changed
    };
    if switched || tab != Tab::Plugins {
        close_modal_immediate();
    }
}

pub fn has_active_modal() -> bool {
    OPEN_PLUGIN_MODAL
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some()
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn has_open_modal() -> bool {
    matches!(
        *OPEN_PLUGIN_MODAL
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
        Some(ModalState::Opening { .. } | ModalState::Open(_))
    )
}

pub fn close_modal() {
    native_input::blur();
    *OPEN_SELECT
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
    #[cfg(target_os = "macos")]
    {
        let mut guard = OPEN_PLUGIN_MODAL
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let current_modal = match guard.as_ref() {
            Some(ModalState::Opening { modal, .. } | ModalState::Open(modal)) => {
                Some(modal.clone())
            }
            _ => None,
        };
        if let Some(modal) = current_modal {
            *guard = Some(ModalState::Closing {
                modal,
                started: Instant::now(),
            });
            drop(guard);
            let gen = MODAL_ANIM_GEN.fetch_add(1, Ordering::AcqRel) + 1;
            spawn_modal_anim_ticker(gen, MODAL_CLOSE_ANIM, true);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        MODAL_ANIM_GEN.fetch_add(1, Ordering::AcqRel);
        *OPEN_PLUGIN_MODAL
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
}

pub fn close_modal_immediate() {
    native_input::blur();
    MODAL_ANIM_GEN.fetch_add(1, Ordering::AcqRel);
    *OPEN_PLUGIN_MODAL
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
    *OPEN_SELECT
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = OpenSelect::None;
}
