//! Embedded QuickJS plugin runtime with per-plugin error isolation and hot-reload.
#![forbid(unsafe_code)]

pub mod plugin;
mod worker;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::Path;
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use anyhow::Result;
use phencord_common::{PhencordConfig, PhencordPaths};
use serde::{Deserialize, Serialize};

pub use plugin::{parse_plugin_meta, PluginMeta};

/// Maximum JS plugin source size read from `index.js` (1 MiB).
pub(crate) const MAX_PLUGIN_BYTES: u64 = 1024 * 1024;
/// Bounded channel capacity for runtime commands (prevents unbounded heap growth on GW bursts).
const RUNTIME_CHANNEL_CAPACITY: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HttpDecision {
    Allow,
    Cancel,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginStatus {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub enabled: bool,
    pub loaded: bool,
    pub last_error: Option<String>,
}

pub(crate) enum RuntimeCmd {
    Reload {
        plugins: Vec<(PluginMeta, String, bool)>,
        reply: Sender<Vec<PluginStatus>>,
    },
    HttpRequest {
        method: String,
        path: String,
        reply: Sender<HttpDecision>,
    },
    GatewayDispatch {
        event: String,
        payload_json: String,
    },
}

fn read_plugin_source_bounded(path: &Path) -> Result<String> {
    let pre_meta = fs::metadata(path)?;
    if !pre_meta.is_file() {
        anyhow::bail!("plugin source is not a regular file: {}", path.display());
    }
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        anyhow::bail!("plugin source is not a regular file: {}", path.display());
    }
    if meta.len() > MAX_PLUGIN_BYTES {
        anyhow::bail!(
            "plugin source {} exceeds 1 MiB limit ({} bytes)",
            path.display(),
            meta.len()
        );
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
    file.take(MAX_PLUGIN_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_PLUGIN_BYTES {
        anyhow::bail!("plugin source {} exceeds 1 MiB limit", path.display());
    }
    String::from_utf8(buf)
        .map_err(|e| anyhow::anyhow!("plugin source {} is not valid UTF-8: {e}", path.display()))
}

pub struct PluginRuntime {
    tx: SyncSender<RuntimeCmd>,
    statuses: RwLock<Vec<PluginStatus>>,
}

static GLOBAL_RUNTIME: OnceLock<PluginRuntime> = OnceLock::new();

impl PluginRuntime {
    pub fn global() -> &'static Self {
        GLOBAL_RUNTIME.get_or_init(Self::spawn_worker)
    }

    pub fn spawn_worker() -> Self {
        let (tx, rx) = mpsc::sync_channel::<RuntimeCmd>(RUNTIME_CHANNEL_CAPACITY);
        let _ = std::thread::Builder::new()
            .name("phencord-quickjs".to_owned())
            .spawn(move || worker::run_worker(rx));

        Self {
            tx,
            statuses: RwLock::new(Vec::new()),
        }
    }

    /// Scans `paths.plugins_dir`, loads enabled plugins into a fresh QuickJS context,
    /// and updates the cached plugin status list.
    pub fn reload_from_disk(
        &self,
        paths: &PhencordPaths,
        cfg: &PhencordConfig,
    ) -> Result<Vec<PluginStatus>> {
        let mut discovered: BTreeMap<String, (PluginMeta, String, bool)> = BTreeMap::new();
        if paths.plugins_dir.is_dir() {
            match (
                fs::canonicalize(&paths.plugins_dir),
                fs::read_dir(&paths.plugins_dir),
            ) {
                (Ok(canon_plugins_dir), Ok(entries)) => {
                    for entry in entries {
                        let entry = match entry {
                            Ok(e) => e,
                            Err(e) => {
                                log::warn!("runtime: failed to read plugin dir entry: {e}");
                                continue;
                            }
                        };
                        let path = entry.path();
                        let canon_dir = match fs::canonicalize(&path) {
                            Ok(p) => p,
                            Err(e) => {
                                log::warn!(
                                    "runtime: skipping unreadable plugin path {}: {e}",
                                    path.display()
                                );
                                continue;
                            }
                        };
                        if !canon_dir.starts_with(&canon_plugins_dir) {
                            log::warn!(
                                "runtime: skipping plugin symlink escaping plugins dir: {}",
                                path.display()
                            );
                            continue;
                        }
                        if !canon_dir.is_dir() {
                            continue;
                        }

                        let index_js = path.join("index.js");
                        let canon_index = match fs::canonicalize(&index_js) {
                            Ok(p) => p,
                            Err(_) => continue,
                        };
                        if !canon_index.starts_with(&canon_plugins_dir) {
                            log::warn!(
                                "runtime: skipping index.js symlink escaping plugins dir: {}",
                                index_js.display()
                            );
                            continue;
                        }

                        let source = match read_plugin_source_bounded(&canon_index) {
                            Ok(s) => s,
                            Err(e) => {
                                log::warn!(
                                    "runtime: skipping unreadable plugin {}: {e}",
                                    index_js.display()
                                );
                                continue;
                            }
                        };

                        // Key plugin enablement strictly by directory name so a plugin cannot
                        // spoof `// @id no-telemetry` to auto-enable itself.
                        let folder_id = entry.file_name().to_string_lossy().into_owned();
                        let mut meta = parse_plugin_meta(&source);
                        if !meta.id.is_empty() && meta.id != folder_id {
                            log::warn!(
                                "runtime: ignoring mismatched @id '{}' in plugin folder '{}'",
                                meta.id,
                                folder_id
                            );
                        }
                        meta.id = folder_id.clone();

                        let enabled = cfg.plugins.get(&folder_id).copied().unwrap_or(false);
                        discovered.insert(folder_id, (meta, source, enabled));
                    }
                }
                (Err(e), _) | (_, Err(e)) => {
                    log::warn!(
                        "runtime: failed to scan plugins dir {}: {e}",
                        paths.plugins_dir.display()
                    );
                }
            }
        }

        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(RuntimeCmd::Reload {
                plugins: discovered.into_values().collect(),
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("QuickJS runtime thread exited"))?;

        let statuses = reply_rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|e| anyhow::anyhow!("QuickJS plugin reload timed out: {e}"))?;
        if let Ok(mut guard) = self.statuses.write() {
            *guard = statuses.clone();
        }
        Ok(statuses)
    }

    pub fn on_http_request(&self, method: &str, path: &str) -> HttpDecision {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self
            .tx
            .try_send(RuntimeCmd::HttpRequest {
                method: method.to_owned(),
                path: path.to_owned(),
                reply: reply_tx,
            })
            .is_err()
        {
            return HttpDecision::Allow;
        }
        reply_rx
            .recv_timeout(Duration::from_millis(250))
            .unwrap_or(HttpDecision::Allow)
    }

    pub fn on_gateway_dispatch(&self, event: &str, payload_json: &str) {
        let _ = self.tx.try_send(RuntimeCmd::GatewayDispatch {
            event: event.to_owned(),
            payload_json: payload_json.to_owned(),
        });
    }

    pub fn statuses(&self) -> Vec<PluginStatus> {
        self.statuses
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}
