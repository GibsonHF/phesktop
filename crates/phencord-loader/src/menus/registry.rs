//! Safe registry, callback slot table, ID + label deduplication, and lazy feature state for
//! context menus, search-query policies, and floating motion fade overrides.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use crate::plugins::api::menus::{
    MenuClickHandler, MenuContributor, MenuItemSpec, MenuKind, MenuTarget, SearchQueryPolicy,
    SearchQuerySnapshot,
};

const MAX_ITEMS_PER_MENU: usize = 32;
const MAX_LIVE_SLOTS: usize = 4096;

struct ContributorEntry {
    plugin_id: &'static str,
    kinds: Vec<MenuKind>,
    contributor: MenuContributor,
}

struct ClickSlot {
    plugin_id: &'static str,
    target: MenuTarget,
    on_click: MenuClickHandler,
}

/// Prepared native menu row backed by a registered callback slot token.
pub(crate) struct PreparedMenuItem {
    pub(crate) id: String,
    pub(super) label: String,
    pub(super) icon: Option<&'static str>,
    pub(super) danger: bool,
    pub(super) slot_id: u64,
}

#[derive(Default)]
struct MenuRegistry {
    contributors: Vec<ContributorEntry>,
    slots: HashMap<u64, ClickSlot>,
    motion_disable_owners: HashSet<&'static str>,
    search_policies: BTreeMap<&'static str, SearchQueryPolicy>,
    last_search: Option<SearchQuerySnapshot>,
    total_searches: u64,
    #[cfg(test)]
    active_overrides: HashMap<&'static str, bool>,
}

static REGISTRY: LazyLock<Mutex<MenuRegistry>> = LazyLock::new(|| Mutex::new(MenuRegistry::default()));
static NEXT_SLOT_ID: AtomicU64 = AtomicU64::new(1);
static MOTION_FADE_DISABLED: AtomicBool = AtomicBool::new(false);
static HAS_SEARCH_POLICY: AtomicBool = AtomicBool::new(false);

fn lock_reg() -> std::sync::MutexGuard<'static, MenuRegistry> {
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_plugin_active(plugin_id: &'static str) -> bool {
    #[cfg(test)]
    if let Some(&forced) = lock_reg().active_overrides.get(plugin_id) {
        return forced;
    }
    crate::plugins::is_active(plugin_id)
}

/// Normalizes a visible menu label (`trim` + ASCII lowercase) for label-based deduplication
/// against native Discord items whose `id` is `None`.
pub(super) fn normalize_menu_label(label: &str) -> String {
    label.trim().to_ascii_lowercase()
}

/// Registers or replaces the context-menu contributor for `plugin_id`.
/// Returns `(needs_pipeline1, needs_pipeline2)`.
pub(super) fn register_contributor(
    plugin_id: &'static str,
    kinds: &[MenuKind],
    contributor: MenuContributor,
) -> (bool, bool) {
    let mut reg = lock_reg();
    reg.contributors.retain(|c| c.plugin_id != plugin_id);
    if kinds.is_empty() {
        return (false, false);
    }
    let needs_p1 = kinds.iter().any(|k| k.is_pipeline1());
    let needs_p2 = kinds.iter().any(|k| k.is_pipeline2());
    reg.contributors.push(ContributorEntry {
        plugin_id,
        kinds: kinds.to_vec(),
        contributor,
    });
    (needs_p1, needs_p2)
}

/// Unregisters every menu contributor, pending callback slot, search policy, and motion flag
/// owned by `plugin_id`.
pub(super) fn unregister_plugin(plugin_id: &'static str) {
    let mut reg = lock_reg();
    reg.contributors.retain(|c| c.plugin_id != plugin_id);
    reg.slots.retain(|_, slot| slot.plugin_id != plugin_id);
    reg.motion_disable_owners.remove(plugin_id);
    MOTION_FADE_DISABLED.store(!reg.motion_disable_owners.is_empty(), Ordering::Release);
    reg.search_policies.remove(plugin_id);
    HAS_SEARCH_POLICY.store(
        reg.search_policies.values().any(|p| p.is_active()),
        Ordering::Release,
    );
}

/// Updates floating motion fade suppression for `plugin_id`.
/// Returns `true` if motion hooks should be lazily attached.
pub(super) fn set_motion_fade_disabled(plugin_id: &'static str, disabled: bool) -> bool {
    let mut reg = lock_reg();
    if disabled {
        reg.motion_disable_owners.insert(plugin_id);
    } else {
        reg.motion_disable_owners.remove(plugin_id);
    }
    let active = !reg.motion_disable_owners.is_empty();
    MOTION_FADE_DISABLED.store(active, Ordering::Release);
    active
}

/// Fast lock-free check used by the floating-motion enter/exit detours.
#[inline]
pub(super) fn is_motion_fade_disabled() -> bool {
    MOTION_FADE_DISABLED.load(Ordering::Acquire)
}

/// Updates the search-query policy owned by `plugin_id`.
/// Returns `true` iff at least one policy is active and search hooks should attach lazily.
pub(super) fn set_search_query_policy(
    plugin_id: &'static str,
    policy: Option<SearchQueryPolicy>,
) -> bool {
    let mut reg = lock_reg();
    match policy {
        Some(p) => {
            reg.search_policies.insert(plugin_id, p);
        }
        None => {
            reg.search_policies.remove(plugin_id);
        }
    }
    let any = reg.search_policies.values().any(|p| p.is_active());
    HAS_SEARCH_POLICY.store(any, Ordering::Release);
    any
}

/// Fast lock-free check whether any plugin installed an active search-query policy.
#[inline]
pub(super) fn has_search_policy() -> bool {
    HAS_SEARCH_POLICY.load(Ordering::Acquire)
}

/// Computes the merged effective search-query policy across active owners.
pub(super) fn effective_search_policy() -> SearchQueryPolicy {
    let owners: Vec<(&'static str, SearchQueryPolicy)> = lock_reg()
        .search_policies
        .iter()
        .map(|(&id, &p)| (id, p))
        .collect();
    let mut merged = SearchQueryPolicy::default();
    for (plugin_id, policy) in owners {
        if !is_plugin_active(plugin_id) {
            continue;
        }
        if merged.include_nsfw.is_none() && policy.include_nsfw.is_some() {
            merged.include_nsfw = policy.include_nsfw;
        }
        if matches!(
            merged.sort,
            crate::plugins::api::menus::SearchSortMode::Default
        ) && !matches!(
            policy.sort,
            crate::plugins::api::menus::SearchSortMode::Default
        ) {
            merged.sort = policy.sort;
        }
    }
    merged
}

/// Records the latest observed search-query parameters.
pub(super) fn record_search_snapshot(
    offset: u32,
    sort: u8,
    include_nsfw: Option<bool>,
    mention_everyone: Option<bool>,
) {
    let mut reg = lock_reg();
    reg.total_searches = reg.total_searches.saturating_add(1);
    reg.last_search = Some(SearchQuerySnapshot {
        offset,
        sort,
        include_nsfw,
        mention_everyone,
        total_queries: reg.total_searches,
    });
}

/// Returns the last observed search-query snapshot, if any.
pub(super) fn last_search_snapshot() -> Option<SearchQuerySnapshot> {
    lock_reg().last_search
}

/// Collects specs from active contributors matching `target.kind` without registering slots.
fn gather_raw_specs(target: &MenuTarget) -> Vec<(&'static str, Vec<MenuItemSpec>)> {
    let snapshot: Vec<(&'static str, MenuContributor)> = {
        let reg = lock_reg();
        reg.contributors
            .iter()
            .filter(|c| c.kinds.contains(&target.kind))
            .map(|c| (c.plugin_id, c.contributor.clone()))
            .collect()
    };
    let mut out = Vec::new();
    for (plugin_id, cb) in snapshot {
        if !is_plugin_active(plugin_id) {
            continue;
        }
        let res = panic::catch_unwind(AssertUnwindSafe(|| cb(target)));
        if let Ok(items) = res {
            if !items.is_empty() {
                out.push((plugin_id, items));
            }
        }
    }
    out
}

/// Collects deduplicated native menu items for `target`, skipping any item whose `id` OR
/// normalized visible `label` is already present in `existing_ids` / `existing_labels`.
pub(super) fn collect_prepared_items(
    target: &MenuTarget,
    existing_ids: &HashSet<String>,
    existing_labels: &HashSet<String>,
) -> Vec<PreparedMenuItem> {
    let grouped = gather_raw_specs(target);
    if grouped.is_empty() {
        return Vec::new();
    }

    let mut seen_ids: HashSet<String> = existing_ids.clone();
    let mut seen_labels: HashSet<String> = existing_labels.clone();
    let mut prepared = Vec::new();
    let mut reg = lock_reg();
    if reg.slots.len() >= MAX_LIVE_SLOTS {
        // Evict the oldest half of slot IDs if Discord never drops an orphaned menu.
        let mut keys: Vec<u64> = reg.slots.keys().copied().collect();
        keys.sort_unstable();
        for k in keys.into_iter().take(MAX_LIVE_SLOTS / 2) {
            reg.slots.remove(&k);
        }
    }

    for (plugin_id, items) in grouped {
        for item in items {
            if prepared.len() >= MAX_ITEMS_PER_MENU {
                break;
            }
            let norm_label = normalize_menu_label(&item.label);
            if item.id.is_empty()
                || norm_label.is_empty()
                || seen_ids.contains(&item.id)
                || seen_labels.contains(&norm_label)
            {
                continue;
            }
            seen_ids.insert(item.id.clone());
            seen_labels.insert(norm_label);
            let slot_id = NEXT_SLOT_ID.fetch_add(1, Ordering::Relaxed);
            reg.slots.insert(
                slot_id,
                ClickSlot {
                    plugin_id,
                    target: target.clone(),
                    on_click: item.on_click,
                },
            );
            prepared.push(PreparedMenuItem {
                id: item.id,
                label: item.label,
                icon: item.icon,
                danger: item.danger,
                slot_id,
            });
        }
    }
    prepared
}

/// Invokes a registered click slot iff its owning plugin is still active.
pub(super) fn invoke_slot(slot_id: u64) -> bool {
    let entry = {
        let reg = lock_reg();
        reg.slots
            .get(&slot_id)
            .map(|s| (s.plugin_id, s.target.clone(), s.on_click.clone()))
    };
    let Some((plugin_id, target, on_click)) = entry else {
        return false;
    };
    if !is_plugin_active(plugin_id) {
        return false;
    }
    let _ = panic::catch_unwind(AssertUnwindSafe(|| {
        crate::actions::with_plugin_scope(plugin_id, || on_click(target));
    }));
    true
}

/// Releases a callback slot when Discord drops the menu item's `RcBox`.
pub(super) fn release_slot(slot_id: u64) -> bool {
    lock_reg().slots.remove(&slot_id).is_some()
}

/// Returns `true` when at least one contributor is registered for any Pipeline 1 menu kind.
pub(super) fn has_pipeline1_contributors() -> bool {
    lock_reg()
        .contributors
        .iter()
        .any(|c| c.kinds.iter().any(|k| k.is_pipeline1()))
}

/// Returns `true` when at least one contributor is registered for any Pipeline 2 menu kind.
pub(super) fn has_pipeline2_contributors() -> bool {
    lock_reg()
        .contributors
        .iter()
        .any(|c| c.kinds.iter().any(|k| k.is_pipeline2()))
}

#[cfg(test)]
pub(super) fn collect_items_for_tests(target: &MenuTarget) -> Vec<MenuItemSpec> {
    let mut seen_ids = HashSet::new();
    let mut seen_labels = HashSet::new();
    let mut out = Vec::new();
    for (_, items) in gather_raw_specs(target) {
        for item in items {
            let norm = normalize_menu_label(&item.label);
            if !item.id.is_empty()
                && !norm.is_empty()
                && !seen_ids.contains(&item.id)
                && !seen_labels.contains(&norm)
            {
                seen_ids.insert(item.id.clone());
                seen_labels.insert(norm);
                out.push(item);
            }
        }
    }
    out
}

#[cfg(test)]
pub(super) fn pending_slot_count() -> usize {
    lock_reg().slots.len()
}

#[cfg(test)]
pub(super) fn set_active_override_for_tests(plugin_id: &'static str, active: Option<bool>) {
    let mut reg = lock_reg();
    match active {
        Some(v) => {
            reg.active_overrides.insert(plugin_id, v);
        }
        None => {
            reg.active_overrides.remove(plugin_id);
        }
    }
}

#[cfg(test)]
pub(super) fn reset_for_tests() {
    let mut reg = lock_reg();
    *reg = MenuRegistry::default();
    MOTION_FADE_DISABLED.store(false, Ordering::Release);
    HAS_SEARCH_POLICY.store(false, Ordering::Release);
}
