//! Runtime [`PluginContext`] and [`NativePlugin`] lifecycle/hook trait.

use std::collections::BTreeMap;
#[cfg(not(test))]
use std::fs;
use std::path::PathBuf;

use phencord_common::{PhencordConfig, PhencordPaths};
use phencord_themes::{Color, ThemeEngine};

use super::types::{PluginSpec, SettingDef, SettingKind};
use super::ui::{Ui, UiAction, UiTarget};
use super::{UiNode, UiText};

/// Runtime context passed to a [`NativePlugin`] during lifecycle and hook callbacks.
pub struct PluginContext<'a> {
    pub spec: &'static PluginSpec,
    pub config: &'a PhencordConfig,
}

impl<'a> PluginContext<'a> {
    pub fn new(spec: &'static PluginSpec, config: &'a PhencordConfig) -> Self {
        Self { spec, config }
    }

    pub fn setting_def(&self, key: &str) -> Option<&'static SettingDef> {
        self.spec.settings.iter().find(|s| s.key == key)
    }

    pub fn bool(&self, key: &str) -> bool {
        let default = self
            .setting_def(key)
            .and_then(|d| match d.kind {
                SettingKind::Bool { default } => Some(default),
                _ => None,
            })
            .unwrap_or(false);
        self.config.plugin_setting_bool(self.spec.id, key, default)
    }

    pub fn str<'b>(&'b self, key: &str) -> &'b str
    where
        'a: 'b,
    {
        let default = self
            .setting_def(key)
            .and_then(|d| match d.kind {
                SettingKind::String { default, .. } => Some(default),
                SettingKind::Select { default, .. } => Some(default),
                _ => None,
            })
            .unwrap_or("");
        self.config.plugin_setting_str(self.spec.id, key, default)
    }

    pub fn f64(&self, key: &str) -> f64 {
        let (default, min, max) = self
            .setting_def(key)
            .and_then(|d| match d.kind {
                SettingKind::Number {
                    default, min, max, ..
                } => Some((default, min, max)),
                _ => None,
            })
            .unwrap_or((0.0, f64::MIN, f64::MAX));
        self.config
            .plugin_setting_f64(self.spec.id, key, default)
            .clamp(min, max)
    }

    #[allow(dead_code)]
    pub fn i64(&self, key: &str) -> i64 {
        self.f64(key).round() as i64
    }

    pub fn usize(&self, key: &str) -> usize {
        self.f64(key).max(0.0).round() as usize
    }

    /// Injects or replaces live CSS contributed by this plugin in [`ThemeEngine`].
    pub fn set_css(&self, css: &str) {
        ThemeEngine::global().set_plugin_css(self.spec.id, css);
    }

    /// Removes any live CSS contributed by this plugin.
    pub fn clear_css(&self) {
        ThemeEngine::global().remove_plugin_css(self.spec.id);
    }

    /// Injects explicit `ManaTheme` `SemanticColors` token overrides for this plugin.
    pub fn set_semantic_tokens(&self, tokens: BTreeMap<String, Color>) {
        ThemeEngine::global().set_plugin_tokens(self.spec.id, tokens);
    }

    /// Removes explicit `ManaTheme` `SemanticColors` overrides for this plugin.
    pub fn clear_semantic_tokens(&self) {
        ThemeEngine::global().remove_plugin_tokens(self.spec.id);
    }

    /// Asks Discord to lay the whole window out again, so `on_ui` and `on_ui_text` see every
    /// element once more. Call it when what the plugin inserts or rewrites changes for a reason
    /// Discord does not know about, such as a setting or data the plugin loaded.
    pub fn refresh_ui(&self) {
        #[cfg(not(test))]
        crate::ui_tap::request_refresh();
    }

    #[allow(dead_code)]
    pub fn open_modal(&self, title: impl Into<String>, body: Ui) -> bool {
        let Some(index) = crate::plugins::ui_plugin_index(self.spec.id) else {
            return false;
        };
        crate::gpui::open_ui_modal(index, title.into(), body);
        self.refresh_ui();
        true
    }

    #[allow(dead_code)]
    pub fn close_modal(&self) {
        if crate::gpui::has_ui_modal() {
            crate::gpui::close_modal_immediate();
            self.refresh_ui();
        }
    }

    /// Emits a native desktop notification / toast when running outside unit tests.
    pub fn notify(&self, title: &str, body: &str) {
        #[cfg(not(test))]
        phencord_backdrop::toast::show_update_toast(title, body);
        #[cfg(test)]
        let _ = (title, body);
    }

    /// Copies `text` to the system clipboard via Discord's GPUI clipboard action when available,
    /// falling back to the OS clipboard helper (captured in unit tests via [`take_test_clipboard`]).
    pub fn copy_text(&self, text: &str) -> bool {
        if crate::actions::copy_text(text) {
            return true;
        }
        #[cfg(test)]
        {
            TEST_CLIPBOARD.with(|slot| *slot.borrow_mut() = Some(text.to_owned()));
            true
        }
        #[cfg(not(test))]
        {
            crate::native_input::copy_text(text)
        }
    }

    /// Path to this plugin's persistent JSON data file (`<phencord_home>/plugin-data/<safe_id>.json`).
    #[cfg_attr(test, allow(dead_code))]
    pub fn store_path(&self) -> Option<PathBuf> {
        plugin_store_path(self.spec.id)
    }

    /// Reads this plugin's persisted JSON store value (returns `Value::Null` if absent).
    pub fn load_store(&self) -> serde_json::Value {
        #[cfg(test)]
        {
            serde_json::Value::Null
        }
        #[cfg(not(test))]
        {
            let Some(path) = self.store_path() else {
                return serde_json::Value::Null;
            };
            fs::read_to_string(path)
                .ok()
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or(serde_json::Value::Null)
        }
    }

    /// Persists a JSON value to this plugin's local store atomically (no-op in unit tests).
    pub fn save_store(&self, val: &serde_json::Value) {
        #[cfg(test)]
        {
            let _ = val;
        }
        #[cfg(not(test))]
        {
            if let Some(path) = self.store_path() {
                write_store_file(&path, val);
            }
        }
    }

    /// Coalesces and persists a JSON value asynchronously on a single lazy background writer so
    /// hot Gateway callbacks never perform synchronous disk I/O (no-op in unit tests).
    pub fn save_store_async(&self, val: serde_json::Value) {
        save_plugin_store_async(self.spec.id, val);
    }
}

/// Resolves `<phencord_home>/plugin-data/<safe_id>.json` for `plugin_id`.
#[cfg_attr(test, allow(dead_code))]
pub fn plugin_store_path(plugin_id: &str) -> Option<PathBuf> {
    let paths = PhencordPaths::resolve().ok()?;
    let safe_id: String = plugin_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    Some(paths.root.join("plugin-data").join(format!("{safe_id}.json")))
}

/// Coalesces and persists a plugin's JSON store asynchronously without needing a `PhencordConfig`.
pub fn save_plugin_store_async(plugin_id: &str, val: serde_json::Value) {
    #[cfg(test)]
    {
        let _ = (plugin_id, val);
    }
    #[cfg(not(test))]
    {
        if let Some(path) = plugin_store_path(plugin_id) {
            enqueue_async_store_write(path, val);
        }
    }
}

#[cfg(test)]
thread_local! {
    static TEST_CLIPBOARD: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub fn take_test_clipboard() -> Option<String> {
    TEST_CLIPBOARD.with(|slot| slot.borrow_mut().take())
}

#[cfg(not(test))]
fn write_store_file(path: &std::path::Path, val: &serde_json::Value) {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    if let Ok(text) = serde_json::to_string_pretty(val) {
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let pid = std::process::id();
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_extension(format!("json.{pid}.{seq}.tmp"));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let write_ok = opts.open(&tmp).and_then(|mut f| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
            }
            f.write_all(text.as_bytes())
        });
        if write_ok.is_ok() {
            if fs::rename(&tmp, path).is_err() {
                let _ = fs::remove_file(&tmp);
            }
        } else {
            let _ = fs::remove_file(&tmp);
        }
    }
}

#[cfg(not(test))]
fn enqueue_async_store_write(path: PathBuf, val: serde_json::Value) {
    use std::sync::{Condvar, LazyLock, Mutex, PoisonError};
    use std::time::Duration;

    #[derive(Default)]
    struct AsyncStoreQueue {
        pending: BTreeMap<PathBuf, serde_json::Value>,
        started: bool,
    }

    static ASYNC_STORE_WRITER: LazyLock<(Mutex<AsyncStoreQueue>, Condvar)> =
        LazyLock::new(|| (Mutex::new(AsyncStoreQueue::default()), Condvar::new()));

    let (lock, cv) = &*ASYNC_STORE_WRITER;
    let should_spawn = {
        let mut q = lock.lock().unwrap_or_else(PoisonError::into_inner);
        q.pending.insert(path, val);
        if q.started {
            false
        } else {
            q.started = true;
            true
        }
    };

    if should_spawn
        && std::thread::Builder::new()
            .name("phencord-store-writer".to_owned())
            .spawn(move || {
                let (lock, cv) = &*ASYNC_STORE_WRITER;
                loop {
                    {
                        let mut q = lock.lock().unwrap_or_else(PoisonError::into_inner);
                        while q.pending.is_empty() {
                            q = cv.wait(q).unwrap_or_else(PoisonError::into_inner);
                        }
                    }
                    // Brief debounce to coalesce burst gateway updates for the same store file.
                    std::thread::sleep(Duration::from_millis(250));
                    let batch = {
                        let mut q = lock.lock().unwrap_or_else(PoisonError::into_inner);
                        std::mem::take(&mut q.pending)
                    };
                    for (p, v) in batch {
                        write_store_file(&p, &v);
                    }
                }
            })
            .is_err()
    {
        // Fallback: reset `started` so a later call can retry spawning, and drop pending gracefully.
        let mut q = lock.lock().unwrap_or_else(PoisonError::into_inner);
        q.started = false;
        return;
    }
    cv.notify_one();
}

/// Trait implemented by every built-in native Phencord plugin.
///
/// All methods have lightweight default no-ops so each plugin only implements the callbacks it
/// actually uses.
pub trait NativePlugin: Send + Sync {
    fn spec(&self) -> &'static PluginSpec;

    /// Called lazily ONLY when this plugin transitions from disabled -> enabled.
    fn on_enable(&self, ctx: &PluginContext<'_>) {
        self.sync_theme(ctx);
    }

    /// Called when this plugin transitions from enabled -> disabled.
    fn on_disable(&self, ctx: &PluginContext<'_>) {
        ctx.clear_css();
        ctx.clear_semantic_tokens();
    }

    /// Called whenever a setting belonging to this plugin changes while it is enabled.
    fn on_settings_changed(&self, ctx: &PluginContext<'_>) {
        self.sync_theme(ctx);
    }

    /// Optional live CSS string applied to [`ThemeEngine`] while enabled.
    fn dynamic_css(&self, _ctx: &PluginContext<'_>) -> Option<String> {
        None
    }

    /// Optional explicit `ManaTheme` `SemanticColors` token overrides applied while enabled.
    fn semantic_overrides(&self, _ctx: &PluginContext<'_>) -> BTreeMap<String, Color> {
        BTreeMap::new()
    }

    /// Convenience helper invoked by default `on_enable` / `on_settings_changed`.
    fn sync_theme(&self, ctx: &PluginContext<'_>) {
        if let Some(css) = self.dynamic_css(ctx) {
            ctx.set_css(&css);
        } else {
            ctx.clear_css();
        }
        let tokens = self.semantic_overrides(ctx);
        if tokens.is_empty() {
            ctx.clear_semantic_tokens();
        } else {
            ctx.set_semantic_tokens(tokens);
        }
    }

    /// Mutates an outgoing Discord message JSON payload (`POST /channels/{id}/messages`).
    /// Return `true` if `msg` was modified.
    fn on_outgoing_message(&self, _msg: &mut serde_json::Value, _ctx: &PluginContext<'_>) -> bool {
        false
    }

    /// Mutates edited message text (`PATCH /channels/{id}/messages/{id}`).
    /// Return `true` if `content` was modified.
    fn on_edit_message(&self, _content: &mut String, _ctx: &PluginContext<'_>) -> bool {
        false
    }

    /// Mutates an incoming Discord `Message` JSON payload during deserialization.
    /// Return `true` if `msg` was modified.
    fn on_incoming_message(&self, _msg: &mut serde_json::Value, _ctx: &PluginContext<'_>) -> bool {
        false
    }

    /// Observes a live Discord Gateway dispatch event (`event_name`, parsed JSON payload).
    ///
    /// Called strictly lazily ONLY when this plugin declares [`HookCaps::GATEWAY`] and is active.
    fn on_gateway_event(&self, _event: &str, _data: &serde_json::Value, _ctx: &PluginContext<'_>) {}

    /// Asked before Discord handles a Gateway event; `true` keeps Discord from handling it at all.
    fn keeps_gateway_event(
        &self,
        _event: &str,
        _data: &serde_json::Value,
        _ctx: &PluginContext<'_>,
    ) -> bool {
        false
    }

    /// Elements this plugin wants to see in [`NativePlugin::on_ui`] (needs [`HookCaps::UI`]).
    fn ui_targets(&self) -> &'static [UiTarget] {
        &[]
    }

    /// Called on Discord's UI thread right before a target element is laid out, every time it is.
    /// Must be quick and must not block: it runs inside Discord's frame.
    fn on_ui(&self, _node: &mut UiNode<'_>, _ctx: &PluginContext<'_>) {}

    /// Elements whose texts this plugin wants to see in [`NativePlugin::on_ui_text`]
    /// (any target but `ParentOf`, needs [`HookCaps::UI`]).
    fn ui_text_scopes(&self) -> &'static [UiTarget] {
        &[]
    }

    /// Called for every text laid out inside one of the [`NativePlugin::ui_text_scopes`].
    fn on_ui_text(&self, _text: &mut UiText<'_>, _ctx: &PluginContext<'_>) {}

    /// Called on Discord's UI thread when the user clicks a button this plugin inserted.
    fn on_ui_action(&self, _action: UiAction, _ctx: &PluginContext<'_>) {}
}
