//! Runtime per-platform and signature-scan plugin availability evaluation and caching.
//!
//! Computes each built-in plugin's availability and optional partial-availability modal note
//! once against the running Discord binary's [`ScanReport`] and OS/architecture facts, then
//! caches the results so Settings UI cards do zero per-frame recomputation.

mod menus;
mod plugin_rules;
mod rules;
mod scan;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use phencord_sigscan::ScanReport;

use super::api::PluginSpec;
use super::registry::{canonical_plugin_id, FAKENITRO_SPEC, REGISTRY};
use super::support::{static_plugin_support, PluginSupport};

#[cfg(test)]
pub(super) use rules::CAP_SCAN_CHECKS;
pub use scan::ScanAvailability;

/// Target operating system for per-platform availability rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetOs {
    Windows,
    MacOs,
    Linux,
    Other,
}

impl TargetOs {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
            Self::Linux => "Linux",
            Self::Other => "this platform",
        }
    }

    pub const fn unavailable_badge(self) -> &'static str {
        match self {
            Self::Windows => "Not available on Windows",
            Self::MacOs => "Not available on macOS",
            Self::Linux => "Not available on Linux",
            Self::Other => "Not available on this platform",
        }
    }
}

/// Target CPU architecture for ABI-specific hook layouts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetArch {
    X64,
    Arm64,
    Other,
}

/// Why a plugin cannot run on the current platform or Discord build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnavailabilityKind {
    /// One or more required hooks/offsets were not found in the running Discord binary.
    Scan,
    /// The required OS-level integration or UI-thread bridge does not exist on this OS.
    Os,
    /// An ABI-specific struct layout has not been verified for this OS + CPU architecture.
    Arch,
}

/// OS + CPU architecture evaluated against per-platform plugin rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetPlatform {
    pub os: TargetOs,
    pub arch: TargetArch,
}

impl TargetPlatform {
    #[cfg(test)]
    pub const WINDOWS_X64: Self = Self { os: TargetOs::Windows, arch: TargetArch::X64 };
    #[cfg(test)]
    pub const WINDOWS_ARM64: Self = Self { os: TargetOs::Windows, arch: TargetArch::Arm64 };
    #[cfg(test)]
    pub const MACOS_ARM64: Self = Self { os: TargetOs::MacOs, arch: TargetArch::Arm64 };
    #[cfg(test)]
    pub const MACOS_X64: Self = Self { os: TargetOs::MacOs, arch: TargetArch::X64 };
    #[cfg(test)]
    pub const LINUX_X64: Self = Self { os: TargetOs::Linux, arch: TargetArch::X64 };
    #[cfg(test)]
    pub const LINUX_ARM64: Self = Self { os: TargetOs::Linux, arch: TargetArch::Arm64 };

    /// Compile-time target platform of this loader build.
    pub const fn current() -> Self {
        let os = if cfg!(target_os = "windows") {
            TargetOs::Windows
        } else if cfg!(target_os = "macos") {
            TargetOs::MacOs
        } else if cfg!(target_os = "linux") {
            TargetOs::Linux
        } else {
            TargetOs::Other
        };
        let arch = if cfg!(target_arch = "x86_64") {
            TargetArch::X64
        } else if cfg!(target_arch = "aarch64") {
            TargetArch::Arm64
        } else {
            TargetArch::Other
        };
        Self { os, arch }
    }

    /// Whether OS-level desktop hooks and UI-thread scheduling exist on this OS
    /// (`native_input`, UI tap refresh, `narrator`, `spotify`, OS toasts, `open_in_app`, `system_badge`).
    pub const fn has_desktop_os_hooks(self) -> bool {
        matches!(self.os, TargetOs::Windows | TargetOs::MacOs)
    }

    /// Whether the OS services that need no UI-thread bridge exist on this target: desktop
    /// notifications, the Spotify media bridge and speech synthesis (`phencord_backdrop::toast`,
    /// `spotify`, `narrator`). Linux x86_64 provides them over D-Bus and speech-dispatcher.
    pub const fn has_os_services(self) -> bool {
        self.has_desktop_os_hooks()
            || matches!((self.os, self.arch), (TargetOs::Linux, TargetArch::X64))
    }

    /// Whether `SoundCmd::Play` (one-shot sound) field offsets are verified on this target
    /// (`plugin_bus::audio_voice::ONE_SHOT`).
    pub const fn has_one_shot_sound_layout(self) -> bool {
        matches!(
            (self.os, self.arch),
            (TargetOs::Windows, TargetArch::X64)
                | (TargetOs::MacOs, TargetArch::Arm64)
                | (TargetOs::Linux, TargetArch::X64)
        )
    }

    /// Whether work can be posted to Discord's UI thread on this target (`Windows`, `macOS`, and
    /// `Linux x86_64` through the `epoll_wait` wakeup in `native_input::linux`).
    pub const fn has_ui_thread_bridge(self) -> bool {
        matches!(self.os, TargetOs::Windows | TargetOs::MacOs)
            || matches!((self.os, self.arch), (TargetOs::Linux, TargetArch::X64))
    }

    /// Whether Discord Phoenix actions struct layouts and calling conventions are mapped on this
    /// target (`Windows x64`, `macOS arm64`, and `Linux x86_64`).
    pub const fn has_actions_layout(self) -> bool {
        matches!(
            (self.os, self.arch),
            (TargetOs::Windows, TargetArch::X64)
                | (TargetOs::MacOs, TargetArch::Arm64)
                | (TargetOs::Linux, TargetArch::X64)
        )
    }

    /// Human-readable OS + architecture name for architecture-gated rules.
    pub const fn arch_label(self) -> &'static str {
        match (self.os, self.arch) {
            (TargetOs::Windows, TargetArch::Arm64) => "Windows arm64",
            (TargetOs::Windows, TargetArch::X64) => "Windows x64",
            (TargetOs::MacOs, TargetArch::X64) => "Intel Mac",
            (TargetOs::MacOs, TargetArch::Arm64) => "Apple Silicon Mac",
            _ => self.os.label(),
        }
    }

    /// Card pill and modal heading text matching the scope of `kind`.
    pub const fn unavailable_badge(self, kind: UnavailabilityKind) -> &'static str {
        match kind {
            UnavailabilityKind::Arch => match (self.os, self.arch) {
                (TargetOs::Windows, TargetArch::Arm64) => "Not available on Windows arm64",
                (TargetOs::MacOs, TargetArch::X64) => "Not available on Intel Mac",
                _ => self.os.unavailable_badge(),
            },
            UnavailabilityKind::Scan | UnavailabilityKind::Os => self.os.unavailable_badge(),
        }
    }
}

/// Modal note shown when a plugin stays `Native` and activates with part of its hooks missing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartialNotice {
    pub title: Arc<str>,
    pub body: Arc<str>,
}

#[derive(Clone, Debug)]
pub(super) struct CachedEntry {
    pub(super) support: PluginSupport,
    pub(super) partial: Option<PartialNotice>,
    pub(super) modal_notice: Option<(Arc<str>, Arc<str>)>,
}

/// Single production and test evaluation path for one plugin on `(platform, scan)`.
pub(super) fn support_entry(
    spec: &PluginSpec,
    platform: TargetPlatform,
    scan: Option<&ScanAvailability>,
) -> CachedEntry {
    let base = static_plugin_support(spec.id);
    if !base.is_working() {
        let modal_notice = base.modal_notice();
        return CachedEntry {
            support: base,
            partial: None,
            modal_notice,
        };
    }
    let eval = rules::evaluate(spec, platform, scan);
    match eval.unavailable {
        Some(reason) => {
            let support = PluginSupport::UnavailableOnPlatform {
                platform: reason.platform,
                kind: reason.kind,
                missing: reason.missing,
            };
            let modal_notice = support.modal_notice();
            CachedEntry {
                support,
                partial: None,
                modal_notice,
            }
        }
        None => {
            let modal_notice = eval
                .partial
                .as_ref()
                .map(|p| (Arc::clone(&p.title), Arc::clone(&p.body)));
            CachedEntry {
                support: PluginSupport::Native,
                partial: eval.partial,
                modal_notice,
            }
        }
    }
}

struct AvailabilityCache {
    fakenitro: CachedEntry,
    plugins: Vec<CachedEntry>,
}

impl AvailabilityCache {
    fn build(platform: TargetPlatform, scan: Option<&ScanAvailability>) -> Self {
        let fakenitro = support_entry(&FAKENITRO_SPEC, platform, scan);
        let plugins = REGISTRY
            .plugins
            .iter()
            .map(|p| support_entry(p.spec(), platform, scan))
            .collect();
        Self { fakenitro, plugins }
    }

    fn get(&self, plugin_id: &str) -> Option<&CachedEntry> {
        let cid = canonical_plugin_id(plugin_id);
        if cid == FAKENITRO_SPEC.id {
            return Some(&self.fakenitro);
        }
        let &idx = REGISTRY.by_id.get(cid)?;
        self.plugins.get(idx)
    }
}

static RUNTIME_SCAN: LazyLock<RwLock<Option<ScanAvailability>>> =
    LazyLock::new(|| RwLock::new(None));
static CACHE: LazyLock<RwLock<Option<Arc<AvailabilityCache>>>> =
    LazyLock::new(|| RwLock::new(None));
static CACHE_BUILDS: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
static TEST_PLATFORM_OVERRIDE: LazyLock<RwLock<Option<TargetPlatform>>> =
    LazyLock::new(|| RwLock::new(None));

fn current_platform() -> TargetPlatform {
    #[cfg(test)]
    if let Some(p) = *TEST_PLATFORM_OVERRIDE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
    {
        return p;
    }
    TargetPlatform::current()
}

fn current_scan() -> Option<ScanAvailability> {
    *RUNTIME_SCAN.read().unwrap_or_else(PoisonError::into_inner)
}

fn rebuild_cache() {
    let platform = current_platform();
    let scan = current_scan();
    let built = Arc::new(AvailabilityCache::build(platform, scan.as_ref()));
    *CACHE.write().unwrap_or_else(PoisonError::into_inner) = Some(built);
    CACHE_BUILDS.fetch_add(1, Ordering::AcqRel);
}

fn cache_snapshot() -> Arc<AvailabilityCache> {
    if let Some(existing) = CACHE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        return Arc::clone(existing);
    }
    let platform = current_platform();
    let scan = current_scan();
    let mut guard = CACHE.write().unwrap_or_else(PoisonError::into_inner);
    if let Some(existing) = guard.as_ref() {
        return Arc::clone(existing);
    }
    let built = Arc::new(AvailabilityCache::build(platform, scan.as_ref()));
    *guard = Some(Arc::clone(&built));
    CACHE_BUILDS.fetch_add(1, Ordering::AcqRel);
    built
}

/// Records the live Discord binary's signature scan and precomputes cached plugin availability.
pub fn set_runtime_scan(report: &ScanReport) {
    let snapshot = ScanAvailability::from_report(report);
    *RUNTIME_SCAN.write().unwrap_or_else(PoisonError::into_inner) = Some(snapshot);
    rebuild_cache();
}

/// O(1), zero-allocation lookup of a plugin's cached runtime support status.
pub(super) fn cached_support(plugin_id: &str) -> Option<PluginSupport> {
    let cache = cache_snapshot();
    cache.get(plugin_id).map(|e| e.support.clone())
}

/// O(1), zero-allocation lookup of a plugin's cached partial-availability notice.
pub(super) fn cached_partial_notice(plugin_id: &str) -> Option<(Arc<str>, Arc<str>)> {
    let cache = cache_snapshot();
    cache
        .get(plugin_id)?
        .partial
        .as_ref()
        .map(|p| (Arc::clone(&p.title), Arc::clone(&p.body)))
}

/// O(1), zero-allocation lookup of a plugin's precomputed modal warning card `(title, body)`.
pub(super) fn cached_modal_notice(plugin_id: &str) -> Option<(Arc<str>, Arc<str>)> {
    let cache = cache_snapshot();
    cache
        .get(plugin_id)?
        .modal_notice
        .as_ref()
        .map(|(t, b)| (Arc::clone(t), Arc::clone(b)))
}

#[cfg(test)]
pub(super) fn cache_build_count() -> u64 {
    CACHE_BUILDS.load(Ordering::Acquire)
}

#[cfg(test)]
pub(super) fn set_runtime_scan_for_tests(scan: Option<ScanAvailability>) {
    *RUNTIME_SCAN.write().unwrap_or_else(PoisonError::into_inner) = scan;
    *CACHE.write().unwrap_or_else(PoisonError::into_inner) = None;
}

#[cfg(test)]
pub(crate) fn set_platform_for_tests(platform: Option<TargetPlatform>) {
    *TEST_PLATFORM_OVERRIDE
        .write()
        .unwrap_or_else(PoisonError::into_inner) = platform;
    *CACHE.write().unwrap_or_else(PoisonError::into_inner) = None;
}

#[cfg(test)]
pub(super) fn reset_for_tests() {
    set_runtime_scan_for_tests(None);
    set_platform_for_tests(None);
}
