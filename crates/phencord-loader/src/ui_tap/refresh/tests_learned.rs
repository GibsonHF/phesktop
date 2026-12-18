//! Learned-container throttling and trailing-timer retry tests for `ui_tap::refresh`.

use std::time::Instant;

use super::tests::{
    deliver, ms, set_main_window, set_relayout, set_tap, set_timer, setup, take_relayouts,
    take_timers, WINDOW,
};
use super::{
    forget_window, host_window_changed, learned, on_trailing, request_refresh, saw_main_window,
    LEARN_REFRESH_GAP, MAX_REFRESH_RETRIES,
};

#[test]
fn learned_containers_get_a_relayout_now_and_one_at_the_end_of_the_gap() {
    let _g = setup(Some(true), Some(true));
    set_main_window(WINDOW);
    let t0 = Instant::now();
    learned(t0);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW], "the first one at once");
    learned(t0 + ms(50));
    learned(t0 + ms(100));
    deliver();
    assert!(take_relayouts().is_empty(), "inside the gap");
    assert_eq!(take_timers(), [ms(200)], "one timer for the end of the gap");
    on_trailing(t0 + ms(250));
    deliver();
    assert_eq!(take_relayouts(), [WINDOW], "at the end of the gap");
    learned(t0 + ms(300));
    assert_eq!(take_timers(), [ms(200)], "a new gap starts with it");
    on_trailing(t0 + ms(500));
    deliver();
    learned(t0 + ms(800));
    deliver();
    assert_eq!(take_relayouts(), [WINDOW, WINDOW]);
    assert!(take_timers().is_empty());
}

#[test]
fn a_trailing_relayout_without_a_timer_does_not_block_later_ones() {
    let _g = setup(Some(true), Some(true));
    set_main_window(WINDOW);
    let t0 = Instant::now();
    learned(t0);
    deliver();
    set_timer(Some(false));
    learned(t0 + ms(50));
    set_timer(Some(true));
    learned(t0 + ms(60));
    assert_eq!(take_timers(), [ms(200), ms(190)]);
}

#[test]
fn a_destroyed_host_window_takes_its_timer_along() {
    let _g = setup(Some(true), Some(true));
    set_main_window(WINDOW);
    let t0 = Instant::now();
    learned(t0);
    deliver();
    learned(t0 + ms(50));
    forget_window();
    // The old window's timer is dead (`TRAILING` cleared), while its work is preserved as
    // `REFRESH_WANTED` for a surviving window to claim via `saw_main_window`.
    on_trailing(t0 + ms(250));
    deliver();
    assert_eq!(take_relayouts(), [WINDOW], "the timer died with the window");
    saw_main_window(WINDOW);
    deliver();
    assert_eq!(
        take_relayouts(),
        [WINDOW],
        "preserved work runs once a surviving window is seen again"
    );
    learned(t0 + ms(100));
    assert_eq!(
        take_timers(),
        [ms(200), ms(150)],
        "the next one gets a timer again"
    );
}

#[test]
fn forget_window_converts_pending_trailing_and_learned_work_into_refresh_wanted() {
    // Pending refresh survives watched-window destruction via REFRESH_WANTED.
    let _g = setup(Some(true), Some(true));
    set_main_window(WINDOW);
    request_refresh();
    forget_window();
    assert!(take_relayouts().is_empty());
    saw_main_window(WINDOW + 1);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW + 1]);

    // Idle forget_window leaves REFRESH_WANTED false.
    forget_window();
    saw_main_window(WINDOW + 2);
    deliver();
    assert!(take_relayouts().is_empty());
}

#[test]
fn a_new_host_window_gets_the_timer_again() {
    let _g = setup(Some(true), Some(true));
    set_main_window(WINDOW);
    let t0 = Instant::now();
    learned(t0);
    deliver();
    learned(t0 + ms(50));
    host_window_changed();
    assert_eq!(take_timers(), [ms(200), LEARN_REFRESH_GAP]);
    host_window_changed();
    on_trailing(t0 + ms(300));
    host_window_changed();
    assert_eq!(take_timers(), [LEARN_REFRESH_GAP], "nothing left to time");
}

#[test]
fn a_container_learned_while_relayout_is_pending_does_not_arm_trailing() {
    let _g = setup(Some(true), Some(true));
    set_main_window(WINDOW);
    let t0 = Instant::now();
    learned(t0);
    // Second container learned in the same frame before the immediate relayout runs.
    learned(t0 + ms(1));
    assert!(take_timers().is_empty(), "pending relayout already covers it");
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
    // A container learned after that relayout ran (still inside the gap) still arms trailing.
    learned(t0 + ms(50));
    assert_eq!(take_timers(), [ms(200)]);
    on_trailing(t0 + ms(250));
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn containers_learned_before_main_window_do_not_arm_trailing() {
    let _g = setup(Some(true), Some(true));
    set_tap(true);
    let t0 = Instant::now();
    learned(t0);
    learned(t0 + ms(1));
    assert!(take_timers().is_empty(), "wanted relayout already covers both");
    saw_main_window(WINDOW);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn a_container_learned_while_pending_retries_via_trailing_when_given_up() {
    let _g = setup(Some(true), Some(false));
    set_main_window(WINDOW);
    // Unrelated refresh is already in flight when a container is learned.
    request_refresh();
    let t0 = Instant::now();
    learned(t0);
    assert!(take_timers().is_empty(), "wait to see if in-flight succeeds");
    // In-flight request fails all bounded retries and is given up.
    deliver();
    assert_eq!(take_relayouts().len(), MAX_REFRESH_RETRIES as usize + 1);
    assert_eq!(
        take_timers(),
        [LEARN_REFRESH_GAP],
        "given-up request must arm one trailing retry for the learned container"
    );
    // Once the window stops being busy, the trailing timer lays it out.
    set_relayout(Some(true));
    on_trailing(t0 + LEARN_REFRESH_GAP);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn containers_learned_while_wanted_retry_via_trailing_when_promoted_request_is_given_up() {
    let _g = setup(Some(true), Some(false));
    set_tap(true);
    let t0 = Instant::now();
    learned(t0);
    learned(t0 + ms(1));
    assert!(take_timers().is_empty());
    saw_main_window(WINDOW);
    deliver();
    assert_eq!(take_relayouts().len(), MAX_REFRESH_RETRIES as usize + 1);
    assert_eq!(take_timers(), [LEARN_REFRESH_GAP]);
    set_relayout(Some(true));
    on_trailing(t0 + LEARN_REFRESH_GAP);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);
}

#[test]
fn given_up_learned_relayout_stops_after_one_trailing_retry_on_busy_window() {
    let _g = setup(Some(true), Some(false));
    set_main_window(WINDOW);
    let t0 = Instant::now();
    learned(t0);
    learned(t0 + ms(1));
    deliver();
    assert_eq!(take_timers(), [LEARN_REFRESH_GAP]);
    take_relayouts();
    // Window stays busy during the trailing retry too: must not re-arm forever.
    on_trailing(t0 + LEARN_REFRESH_GAP);
    deliver();
    assert_eq!(take_relayouts().len(), MAX_REFRESH_RETRIES as usize + 1);
    assert!(take_timers().is_empty(), "bounded: no second trailing timer");
}

#[test]
fn given_up_plain_refresh_does_not_arm_trailing_timer() {
    let _g = setup(Some(true), Some(false));
    set_main_window(WINDOW);
    request_refresh();
    deliver();
    assert_eq!(take_relayouts().len(), MAX_REFRESH_RETRIES as usize + 1);
    assert!(
        take_timers().is_empty(),
        "no learned containers were waiting on this request"
    );
}

#[test]
fn successful_relayout_clears_learned_in_flight_for_later_plain_refreshes() {
    let _g = setup(Some(true), Some(true));
    set_main_window(WINDOW);
    let t0 = Instant::now();
    learned(t0);
    deliver();
    assert_eq!(take_relayouts(), [WINDOW]);

    // A later plain refresh that fails all retries must not inherit a stale LEARNED_IN_FLIGHT.
    set_relayout(Some(false));
    request_refresh();
    deliver();
    assert_eq!(take_relayouts().len(), MAX_REFRESH_RETRIES as usize + 1);
    assert!(
        take_timers().is_empty(),
        "successful relayout must clear LEARNED_IN_FLIGHT"
    );
}

#[test]
fn forget_window_clears_learned_in_flight_for_later_plain_refreshes() {
    let _g = setup(Some(true), Some(true));
    set_main_window(WINDOW);
    let t0 = Instant::now();
    // Leaves LEARNED_IN_FLIGHT = true while the request is still pending.
    learned(t0);
    forget_window();

    // After a new window arrives, a given-up plain refresh must not arm a trailing timer.
    set_main_window(WINDOW);
    set_relayout(Some(false));
    request_refresh();
    deliver();
    assert_eq!(take_relayouts().len(), MAX_REFRESH_RETRIES as usize + 1);
    assert!(
        take_timers().is_empty(),
        "forget_window must clear LEARNED_IN_FLIGHT"
    );
}
