//! GameActivityToggle plugin.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, RwLock};

use phencord_common::PhencordConfig;
use serde_json::{json, Value};

use crate::plugins::api::{HookCaps, NativePlugin, PluginContext, PluginSpec};

// ============================================================================
// 13. GameActivityToggle
// ============================================================================

const GAME_ACTIVITY_TOGGLE_SPEC: PluginSpec = PluginSpec {
    id: "gameActivityToggle",
    name: "GameActivityToggle",
    description: "Hides your game, and with the second switch your Spotify activity, from other people. The switches are in Settings > Phencord > Phencord Toolbox and are remembered across restarts.",
    authors: &["GibsonHF"],
    tags: &["Activity", "Shortcuts"],
    required: false,
    hidden: false,
    requires_restart: false,
    default_enabled: false,
    dependencies: &["_api/userSettings"],
    capabilities: HookCaps::PRESENCE.union(HookCaps::LOCAL_STORE),
    settings: &[],
};

pub(super) static GAME_ACTIVITY_TOGGLE_ENABLED: AtomicBool = AtomicBool::new(false);

/// Returns the current `GameActivityToggle` state snapshot (`show_current_game`, `show_spotify_activity`).
pub fn game_activity_state() -> GameActivityState {
    GAME_ACTIVITY_STATE
        .read()
        .map(|s| *s)
        .unwrap_or(GameActivityState {
            show_current_game: true,
            show_spotify_activity: true,
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GameActivityState {
    pub show_current_game: bool,
    pub show_spotify_activity: bool,
}

static GAME_ACTIVITY_STATE: LazyLock<RwLock<GameActivityState>> = LazyLock::new(|| {
    RwLock::new(GameActivityState {
        show_current_game: true,
        show_spotify_activity: true,
    })
});

/// Toggles local game activity visibility (left-click behavior) and returns the updated state.
pub fn toggle_game_activity() -> GameActivityState {
    update_state(|st| st.show_current_game = !st.show_current_game)
}

/// Toggles local Spotify activity visibility (right-click behavior) and returns the updated state.
pub fn toggle_spotify_activity() -> GameActivityState {
    update_state(|st| st.show_spotify_activity = !st.show_spotify_activity)
}

/// Applies `change`, remembers the result for the next start and sends the presence again.
fn update_state(change: impl FnOnce(&mut GameActivityState)) -> GameActivityState {
    let Ok(mut st) = GAME_ACTIVITY_STATE.write() else {
        return game_activity_state();
    };
    change(&mut st);
    let snapshot = *st;
    drop(st);
    let cfg = PhencordConfig::default();
    PluginContext::new(&GAME_ACTIVITY_TOGGLE_SPEC, &cfg).save_store_async(state_json(snapshot));
    crate::plugin_bus::request_presence_publish();
    snapshot
}

fn state_json(st: GameActivityState) -> Value {
    json!({
        "showCurrentGame": st.show_current_game,
        "showSpotifyActivity": st.show_spotify_activity,
    })
}

/// Reads the switches saved by [`update_state`]; a missing value means "shown".
pub fn game_activity_state_from_store(store: &Value) -> GameActivityState {
    let flag = |key: &str| store.get(key).and_then(Value::as_bool).unwrap_or(true);
    GameActivityState {
        show_current_game: flag("showCurrentGame"),
        show_spotify_activity: flag("showSpotifyActivity"),
    }
}

pub(super) struct GameActivityTogglePlugin;

impl NativePlugin for GameActivityTogglePlugin {
    fn spec(&self) -> &'static PluginSpec {
        &GAME_ACTIVITY_TOGGLE_SPEC
    }

    fn on_enable(&self, ctx: &PluginContext<'_>) {
        let saved = game_activity_state_from_store(&ctx.load_store());
        if let Ok(mut st) = GAME_ACTIVITY_STATE.write() {
            *st = saved;
        }
        GAME_ACTIVITY_TOGGLE_ENABLED.store(true, Ordering::Release);
        crate::plugin_bus::request_presence_publish();
    }

    fn on_disable(&self, _ctx: &PluginContext<'_>) {
        GAME_ACTIVITY_TOGGLE_ENABLED.store(false, Ordering::Release);
        crate::plugin_bus::request_presence_publish();
    }
}
