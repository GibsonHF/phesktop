use super::*;

const STOCK: u64 = 600_000;
const MIN: u64 = 60_000;

#[test]
fn chosen_timeout_is_used_as_is_up_to_the_stock_period() {
    assert_eq!(
        effective_idle_threshold(Some(3 * MIN), STOCK, Some(0)),
        3 * MIN
    );
    assert_eq!(
        effective_idle_threshold(Some(3 * MIN), STOCK, None),
        3 * MIN
    );
    assert_eq!(
        effective_idle_threshold(Some(10 * MIN), STOCK, Some(0)),
        STOCK
    );
}

#[test]
fn long_timeout_is_reached_while_the_task_keeps_the_stock_cadence() {
    // Away for 0, 11 and 25 minutes with a 30 minute timeout: Discord's idle time stays below the
    // value, the task wakes at most one stock period later, and at 30 minutes it goes idle.
    assert_eq!(
        effective_idle_threshold(Some(30 * MIN), STOCK, Some(0)),
        10 * MIN
    );
    assert_eq!(
        effective_idle_threshold(Some(30 * MIN), STOCK, Some(11 * MIN)),
        21 * MIN
    );
    assert_eq!(
        effective_idle_threshold(Some(30 * MIN), STOCK, Some(25 * MIN)),
        30 * MIN
    );
    assert_eq!(
        effective_idle_threshold(Some(30 * MIN), STOCK, None),
        30 * MIN
    );
}

#[test]
fn never_idle_stays_ahead_of_the_idle_time() {
    assert_eq!(effective_idle_threshold(None, STOCK, Some(0)), STOCK);
    assert_eq!(
        effective_idle_threshold(None, STOCK, Some(45 * MIN)),
        55 * MIN
    );
    assert_eq!(
        effective_idle_threshold(None, STOCK, Some(u64::MAX)),
        u64::MAX
    );
    assert_eq!(effective_idle_threshold(None, STOCK, None), NEVER_IDLE_MS);
}

#[test]
fn threshold_is_written_only_into_a_validated_layout() {
    // First sight must hold the stock value, otherwise the field is not the threshold.
    assert_eq!(
        idle_threshold_write(0x1234_5678_9abc, STOCK, false, Some(MIN)),
        None
    );
    assert_eq!(
        idle_threshold_write(STOCK + 1, STOCK, false, Some(MIN)),
        None
    );
    assert_eq!(
        idle_threshold_write(STOCK, STOCK, false, Some(MIN)),
        Some(MIN)
    );
    assert_eq!(idle_threshold_write(STOCK, 0, true, Some(MIN)), None);
    // Validated: our own earlier value is replaced, nothing is written when it already matches.
    assert_eq!(
        idle_threshold_write(MIN, STOCK, true, Some(5 * MIN)),
        Some(5 * MIN)
    );
    assert_eq!(
        idle_threshold_write(5 * MIN, STOCK, true, Some(5 * MIN)),
        None
    );
}

#[test]
fn disabling_restores_the_stock_threshold() {
    assert_eq!(idle_threshold_write(MIN, STOCK, true, None), Some(STOCK));
    assert_eq!(idle_threshold_write(STOCK, STOCK, true, None), None);
    assert_eq!(idle_threshold_write(STOCK, STOCK, false, None), None);
}

#[test]
fn every_account_publishes_once_per_change() {
    let mut tracked = Vec::new();
    assert!(claim_publish(&mut tracked, 0xa000, 1));
    assert!(!claim_publish(&mut tracked, 0xa000, 1));
    assert!(claim_publish(&mut tracked, 0xb000, 1));
    assert!(!claim_publish(&mut tracked, 0xb000, 1));
    assert!(claim_publish(&mut tracked, 0xa000, 2));
    assert!(!claim_publish(&mut tracked, 0xa000, 2));
    assert!(claim_publish(&mut tracked, 0xb000, 3));
}

#[test]
fn tracked_accounts_stay_bounded() {
    let mut tracked = Vec::new();
    for client in 0..(MAX_TRACKED_CLIENTS + 4) {
        assert!(claim_publish(&mut tracked, 0x1000 + client, 1));
    }
    assert_eq!(tracked.len(), MAX_TRACKED_CLIENTS);
    assert!(!claim_publish(
        &mut tracked,
        0x1000 + MAX_TRACKED_CLIENTS + 3,
        1
    ));
}

#[test]
fn custom_idle_never_rewrites_a_presence_packet() {
    let _guard = crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let list = crate::plugins::permissions_rpc_dev::plugins();
    let idle = list
        .iter()
        .find(|p| p.spec().id == "customIdle")
        .expect("customIdle");
    for minutes in [0, 1, 10, 30] {
        let mut cfg = phencord_common::PhencordConfig::default();
        cfg.set_plugin_setting("customIdle", "idleTimeout", serde_json::json!(minutes));
        let ctx = crate::plugins::api::PluginContext::new(idle.spec(), &cfg);
        idle.on_enable(&ctx);
        for status in 0..=5 {
            assert_eq!(
                super::super::transform_outbound_presence_status(status, false),
                status
            );
        }
        idle.on_disable(&ctx);
    }
}
