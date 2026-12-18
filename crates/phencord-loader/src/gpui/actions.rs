//! Action registry (pinned `RcBox<u64>`, deduplicated per `Action` -> zero leak).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use crate::native_input::InputField;

use super::raw_div::RcInner;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Action {
    Noop,
    // Switches
    ToggleCustomCss,
    ToggleBackdrop,
    ToggleBlockAnalytics,
    ToggleSafeMode,
    ToggleAutoUpdate,
    ToggleNotifyOnUpdate,
    ToggleCloudEnabled,
    ToggleCloudSync,
    ToggleFakeNitro,
    ToggleFakeNitroEmoji,
    ToggleFakeNitroTransformEmojis,
    ToggleFakeNitroSticker,
    ToggleFakeNitroTransformStickers,
    ToggleFakeNitroCompound,
    ToggleFakeNitroStream,
    ToggleFakeNitroThemes,
    ToggleFakeNitroHyperlinks,
    ToggleFakeNitroDisableEmbedCheck,
    TogglePlugin(String),
    TogglePluginSettingBool(String, String),
    ToggleTheme(String),
    // Navigation / filters / selects / native inputs / plugin modal
    SetThemesSubTab(u8),
    OpenFakeNitroSettings,
    OpenPluginInfo(String),
    OpenThemeInfo(String),
    ClosePluginModal,
    ToggleFavoritePlugin(String),
    PluginWebsite,
    PluginSource,
    OpenExternalUrl(&'static str),
    DismissNotice,
    ToggleSelect(u8),
    FocusInput(InputField),
    FocusPluginSettingText(String, String),
    SelectPluginFilter,
    SelectPluginTag,
    SelectPluginSetting(String, String),
    SelectCloudSyncDirection,
    SelectFakeNitroEmojiSize,
    SelectFakeNitroStickerSize,
    SelectWallpaperBlur,
    SelectWallpaperDim,
    SelectWallpaperOpacity,
    SelectWallpaperFit,
    SelectUpdateChannel,
    SetUpdateChannel(u8),
    SetFakeNitroEmojiSize(u32),
    SetFakeNitroStickerSize(u32),
    ResetFakeNitroDefaults,
    ResetPluginSettings(String),
    // Native Wallpaper controls
    ChooseWallpaperImage,
    ClearWallpaperImage,
    SetWallpaperBlur(u16),
    SetWallpaperDim(u16),
    SetWallpaperOpacity(u16),
    SetWallpaperFit(u8),
    // Quick Actions & buttons
    EditQuickCss,
    OpenSettingsDir,
    OpenPluginsDir,
    OpenThemesDir,
    OpenBackgroundsDir,
    OpenLogFile,
    RelaunchDiscord,
    ReloadAll,
    TestNotification,
    CopyDebugInfo,
    CheckUpdates,
    InstallUpdate,
    SyncOnlineThemes,
    CloudReauthorise,
    CloudUpload,
    CloudDownload,
    CloudReset,
    ExportSettings,
    ImportSettings,
    SpotifyPrev,
    SpotifyPlayPause,
    SpotifyNext,
    ToggleGameActivity,
    ToggleSpotifyActivity,
    SelectServerInfo(String),
    RefreshServerInfo,
    OpenServerInfoUrl(String),
}

struct ActionTable {
    by_action: HashMap<Action, (u64, usize, usize)>,
    by_id: HashMap<u64, Action>,
}

static NEXT_ACTION_ID: AtomicU64 = AtomicU64::new(1);
static ACTIONS: LazyLock<Mutex<ActionTable>> = LazyLock::new(|| {
    Mutex::new(ActionTable {
        by_action: HashMap::new(),
        by_id: HashMap::new(),
    })
});

fn ensure_action_entry(action: Action) -> (usize, usize) {
    let mut table = ACTIONS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(&(_, rc_addr, box_addr)) = table.by_action.get(&action) {
        return (rc_addr, box_addr);
    }
    let id = NEXT_ACTION_ID.fetch_add(1, Ordering::Relaxed);
    let rc_ptr = Box::into_raw(Box::new(RcInner {
        strong: usize::MAX / 4,
        weak: usize::MAX / 4,
        action_id: id,
    }));
    let box_ptr = Box::into_raw(Box::new(id));
    table
        .by_action
        .insert(action.clone(), (id, rc_ptr as usize, box_ptr as usize));
    table.by_id.insert(id, action);
    (rc_ptr as usize, box_ptr as usize)
}

pub(super) fn rc_for_action(action: Action) -> *mut RcInner {
    ensure_action_entry(action).0 as *mut RcInner
}

pub(super) fn box_ptr_for_action(action: Action) -> *const u64 {
    ensure_action_entry(action).1 as *const u64
}

pub(super) fn lookup_action(id: u64) -> Option<Action> {
    ACTIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .by_id
        .get(&id)
        .cloned()
}
