use std::sync::{MutexGuard, PoisonError};

use phencord_common::SubsystemStatus;

use super::*;

struct HealthGuard {
    _lock: Option<MutexGuard<'static, ()>>,
    prev: Option<SubsystemStatus>,
}

impl HealthGuard {
    fn acquire() -> Self {
        let lock = crate::plugins::api::THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut guard = Self::under_lock();
        guard._lock = Some(lock);
        guard
    }

    fn under_lock() -> Self {
        let prev = health::snapshot().subsystems.get("system_badge").cloned();
        Self { _lock: None, prev }
    }
}

impl Drop for HealthGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(prev) => {
                health::set_subsystem("system_badge", prev.state, prev.detail.clone());
            }
            None => {
                health::remove_subsystem("system_badge");
            }
        }
    }
}

#[test]
fn swizzle_health_reports_active_on_success_and_is_idempotent() {
    let _guard = HealthGuard::acquire();
    let hooked = AtomicBool::new(false);
    let mut installs = 0usize;

    let ok = ensure_swizzled_with(
        &hooked,
        // SAFETY: Real AppKit class/selector lookup; no method mutation performed.
        || unsafe { lookup_instance_method(c"NSDockTile", c"setBadgeLabel:") },
        |method, orig| {
            assert!(!method.is_null());
            assert!(!orig.is_null());
            installs += 1;
        },
    );
    assert!(ok);
    assert_eq!(installs, 1);
    assert!(hooked.load(Ordering::Acquire));

    let status = health::snapshot()
        .subsystems
        .get("system_badge")
        .cloned()
        .expect("system_badge health entry should be recorded");
    assert_eq!(status.state, HookState::Active);
    assert_eq!(status.detail, "NSDockTile swizzled");

    // Once hooked, subsequent calls do not re-lookup or overwrite Active health.
    let ok2 = ensure_swizzled_with(
        &hooked,
        || Err::<(usize, usize), _>("should not run"),
        |_, _| installs += 1,
    );
    assert!(ok2);
    assert_eq!(installs, 1);
    assert_eq!(
        health::snapshot()
            .subsystems
            .get("system_badge")
            .map(|s| s.state),
        Some(HookState::Active)
    );
}

#[test]
fn swizzle_health_reports_failed_on_lookup_failure() {
    let _guard = HealthGuard::acquire();
    let hooked = AtomicBool::new(false);

    let ok_cls = ensure_swizzled_with(
        &hooked,
        // SAFETY: Static NUL-terminated non-existent class name.
        || unsafe { lookup_instance_method(c"PhencordMissingDockTileClass", c"setBadgeLabel:") },
        |_, _| panic!("install must not run on missing class"),
    );
    assert!(!ok_cls);
    assert!(!hooked.load(Ordering::Acquire));
    let cls_status = health::snapshot()
        .subsystems
        .get("system_badge")
        .cloned()
        .expect("system_badge Failed status should be recorded");
    assert_eq!(cls_status.state, HookState::Failed);
    assert_eq!(cls_status.detail, "NSDockTile class not found");

    let ok_sel = ensure_swizzled_with(
        &hooked,
        // SAFETY: Static NUL-terminated non-existent selector name.
        || unsafe { lookup_instance_method(c"NSDockTile", c"phencordMissingSetBadgeLabel:") },
        |_, _| panic!("install must not run on missing selector"),
    );
    assert!(!ok_sel);
    assert!(!hooked.load(Ordering::Acquire));
    let sel_status = health::snapshot()
        .subsystems
        .get("system_badge")
        .cloned()
        .expect("system_badge Failed status should be recorded");
    assert_eq!(sel_status.state, HookState::Failed);
    assert_eq!(sel_status.detail, "-[NSDockTile setBadgeLabel:] not found");
}

#[test]
fn health_guard_restores_absent_entry_on_drop() {
    let _lock = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let _outer = HealthGuard::under_lock();
    health::remove_subsystem("system_badge");
    assert!(!health::snapshot().subsystems.contains_key("system_badge"));

    {
        let _inner = HealthGuard::under_lock();
        health::set_subsystem("system_badge", HookState::Failed, "temporary test entry");
        assert!(health::snapshot().subsystems.contains_key("system_badge"));
    }

    let after = health::snapshot().subsystems.get("system_badge").cloned();
    assert!(
        after.is_none(),
        "expected HealthGuard::drop to remove previously absent system_badge entry, got {after:?}"
    );
}
