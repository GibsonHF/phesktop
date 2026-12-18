use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::*;

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Toggle(usize, u64, u8),
    CollapseAll(usize),
    SilentSet(usize, u64, u8),
}

static SERIAL: Mutex<()> = Mutex::new(());
static CALLS: Mutex<Vec<Call>> = Mutex::new(Vec::new());
static NOW_EXPANDED: Mutex<u8> = Mutex::new(1);

const CTX: usize = 0x7000;
const FOLDER: u64 = 4242;

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn record(call: Call) {
    CALLS.lock().unwrap_or_else(PoisonError::into_inner).push(call);
}

fn calls() -> Vec<Call> {
    std::mem::take(&mut *CALLS.lock().unwrap_or_else(PoisonError::into_inner))
}

unsafe extern "C" fn fake_toggle(ctx: usize, folder_id: u64, was_expanded: u8) -> u8 {
    record(Call::Toggle(ctx, folder_id, was_expanded));
    *NOW_EXPANDED.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe extern "C" fn fake_silent_set(ctx: usize, folder_id: u64, expanded: u8) {
    record(Call::SilentSet(ctx, folder_id, expanded));
}

unsafe extern "C" fn fake_collapse_all(ctx: usize) {
    record(Call::CollapseAll(ctx));
}

fn arm(close_others: bool, now_expanded: u8) {
    calls();
    *NOW_EXPANDED.lock().unwrap_or_else(PoisonError::into_inner) = now_expanded;
    ORIG_TOGGLE.store(fake_toggle as *const () as usize, Ordering::Release);
    SILENT_SET.store(fake_silent_set as *const () as usize, Ordering::Release);
    COLLAPSE_ALL.store(fake_collapse_all as *const () as usize, Ordering::Release);
    configure(true, close_others);
}

fn run(was_expanded: u8) -> u8 {
    unsafe { detour_toggle(CTX, FOLDER, was_expanded) }
}

#[test]
fn opening_a_folder_collapses_everything_then_reopens_it() {
    let _serial = serial();
    arm(true, 1);
    assert_eq!(run(0), 1);
    assert_eq!(
        calls(),
        vec![
            Call::Toggle(CTX, FOLDER, 0),
            Call::CollapseAll(CTX),
            Call::SilentSet(CTX, FOLDER, 1),
        ]
    );
}

#[test]
fn closing_a_folder_only_runs_the_original() {
    let _serial = serial();
    arm(true, 0);
    assert_eq!(run(1), 0);
    assert_eq!(calls(), vec![Call::Toggle(CTX, FOLDER, 1)]);
}

#[test]
fn a_toggle_that_did_not_open_the_folder_is_left_alone() {
    let _serial = serial();
    arm(true, 0);
    assert_eq!(run(0), 0);
    assert_eq!(calls(), vec![Call::Toggle(CTX, FOLDER, 0)]);
}

#[test]
fn does_nothing_while_close_others_is_off() {
    let _serial = serial();
    arm(false, 1);
    assert_eq!(run(0), 1);
    assert_eq!(calls(), vec![Call::Toggle(CTX, FOLDER, 0)]);
}

#[test]
fn does_nothing_once_the_plugin_is_disabled() {
    let _serial = serial();
    arm(true, 1);
    configure(false, false);
    assert_eq!(run(0), 1);
    assert_eq!(calls(), vec![Call::Toggle(CTX, FOLDER, 0)]);
}

#[test]
fn never_collapses_without_the_silent_set_to_reopen_the_folder() {
    let _serial = serial();
    arm(true, 1);
    SILENT_SET.store(0, Ordering::Release);
    assert_eq!(run(0), 1);
    assert_eq!(calls(), vec![Call::Toggle(CTX, FOLDER, 0)]);
}

#[test]
fn never_acts_on_a_null_context() {
    let _serial = serial();
    arm(true, 1);
    assert_eq!(unsafe { detour_toggle(0, FOLDER, 0) }, 1);
    assert_eq!(calls(), vec![Call::Toggle(0, FOLDER, 0)]);
}

#[test]
fn only_a_closed_to_open_transition_counts_as_opening() {
    assert!(opened_by_toggle(0, 1));
    assert!(!opened_by_toggle(1, 0));
    assert!(!opened_by_toggle(0, 0));
    assert!(!opened_by_toggle(1, 1));
}
