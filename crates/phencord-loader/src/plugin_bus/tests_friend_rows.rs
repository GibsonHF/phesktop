use std::collections::HashMap;
use std::sync::{MutexGuard, PoisonError};

use phencord_hook::x64::MidContext;

use super::{
    friend_rows_hook, plan_order, set_wanted, Plan, RowKey, REQUESTS, ROW_HEADER_KEY_OFFSET,
    ROW_SIZE, ROW_TAG_OFFSET, ROW_USER_ID_OFFSET, SINCE, VIEW_ROWS_LEN_DELTA, VIEW_ROWS_OFFSET,
    WANTED,
};

const ROWS_OFFSET: usize = 0x378;

const ROW_WORDS: usize = ROW_SIZE / 8;

fn lock() -> MutexGuard<'static, ()> {
    crate::plugins::api::THEME_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn header(key: u64) -> RowKey {
    RowKey { tag: 2, header: key, user_id: 0 }
}

fn user(id: u64) -> RowKey {
    RowKey { tag: 0, header: 0, user_id: id }
}

fn dates(entries: &[(u64, i64)]) -> impl Fn(u64) -> Option<i64> + '_ {
    move |id| entries.iter().find(|(user, _)| *user == id).map(|(_, since)| *since)
}

fn cache(entries: &[(u64, u8, i64)]) {
    let fresh: HashMap<u64, (u8, i64)> = entries
        .iter()
        .map(|&(id, kind, since)| (id, (kind, since)))
        .collect();
    *SINCE.lock().unwrap_or_else(PoisonError::into_inner) = Some(fresh);
}

fn row_words(key: RowKey) -> [u64; ROW_WORDS] {
    let mut words = [0u64; ROW_WORDS];
    words[ROW_TAG_OFFSET / 8] = key.tag;
    words[ROW_HEADER_KEY_OFFSET / 8] = key.header;
    words[ROW_USER_ID_OFFSET / 8] = key.user_id;
    words
}

struct FakeView {
    view: Vec<u64>,
    rows: Vec<u64>,
}

impl FakeView {
    fn new(keys: &[RowKey]) -> Self {
        Self::at(ROWS_OFFSET, keys)
    }

    fn at(offset: usize, keys: &[RowKey]) -> Self {
        let rows: Vec<u64> = keys.iter().flat_map(|&key| row_words(key)).collect();
        let mut view = vec![0u64; 0x400 / 8];
        view[offset / 8] = rows.as_ptr() as u64;
        view[(offset + VIEW_ROWS_LEN_DELTA) / 8] = keys.len() as u64;
        VIEW_ROWS_OFFSET.store(offset, std::sync::atomic::Ordering::Release);
        Self { view, rows }
    }

    fn user_ids(&self) -> Vec<u64> {
        self.rows
            .chunks(ROW_WORDS)
            .map(|row| row[ROW_USER_ID_OFFSET / 8])
            .collect()
    }

    fn fire(&mut self) {
        let mut ctx = MidContext {
            r15: 0,
            r14: self.view.as_mut_ptr() as u64,
            r13: 0,
            r12: 0,
            r11: 0,
            r10: 0,
            r9: 0,
            r8: 0,
            rdi: 0,
            rsi: 0,
            rbp: 0,
            rbx: 0,
            rdx: 0,
            rcx: 0,
            rax: 0,
            rflags: 0,
        };
        friend_rows_hook(&mut ctx);
    }
}

fn pending_rows() -> Vec<RowKey> {
    vec![
        header(2),
        user(10),
        user(11),
        user(12),
        header(3),
        user(20),
        user(21),
    ]
}

fn reset(wanted: bool) {
    WANTED.store(wanted, std::sync::atomic::Ordering::Release);
    *REQUESTS.lock().unwrap_or_else(PoisonError::into_inner) = Some(std::time::Instant::now());
}

#[test]
fn newest_request_comes_first_within_each_pending_section() {
    let since = [(10, 100), (11, 300), (12, 200), (20, 50), (21, 70)];
    let plan = plan_order(&pending_rows(), dates(&since));
    assert_eq!(plan, Plan::Reorder(vec![0, 2, 3, 1, 4, 6, 5]));
}

#[test]
fn already_sorted_sections_are_kept() {
    let since = [(10, 300), (11, 200), (12, 100), (20, 70), (21, 50)];
    assert_eq!(plan_order(&pending_rows(), dates(&since)), Plan::Keep);
}

#[test]
fn equal_dates_keep_their_current_order() {
    let since = [(10, 5), (11, 5), (12, 5), (20, 1), (21, 1)];
    assert_eq!(plan_order(&pending_rows(), dates(&since)), Plan::Keep);
}

#[test]
fn rows_without_a_known_date_leave_the_whole_list_alone() {
    let since = [(10, 100), (11, 300), (12, 200)];
    assert_eq!(plan_order(&pending_rows(), dates(&since)), Plan::MissingData);
}

#[test]
fn other_sections_are_never_reordered() {
    let rows = [header(1), user(1), user(2), header(5), user(3), user(4)];
    let since = [(1, 1), (2, 2), (3, 3), (4, 4)];
    assert_eq!(plan_order(&rows, dates(&since)), Plan::Keep);
}

#[test]
fn hook_reorders_the_host_rows_in_place() {
    let _guard = lock();
    reset(true);
    cache(&[(10, 3, 100), (11, 3, 300), (12, 3, 200), (20, 4, 50), (21, 4, 70)]);
    let mut host = FakeView::new(&pending_rows());
    host.fire();
    assert_eq!(host.user_ids(), vec![0, 11, 12, 10, 0, 21, 20]);
    assert_eq!(host.rows[0], 2);
    assert_eq!(host.rows[4 * ROW_WORDS], 2);
    set_wanted(false);
}

#[test]
fn hook_does_nothing_when_the_plugin_is_off() {
    let _guard = lock();
    reset(false);
    cache(&[(10, 3, 100), (11, 3, 300), (12, 3, 200), (20, 4, 50), (21, 4, 70)]);
    let mut host = FakeView::new(&pending_rows());
    host.fire();
    assert_eq!(host.user_ids(), vec![0, 10, 11, 12, 0, 20, 21]);
}

#[test]
fn hook_refuses_rows_that_are_not_pending_relationships() {
    let _guard = lock();
    reset(true);
    cache(&[(10, 1, 100), (11, 3, 300), (12, 3, 200), (20, 4, 50), (21, 4, 70)]);
    let mut host = FakeView::new(&pending_rows());
    host.fire();
    assert_eq!(host.user_ids(), vec![0, 10, 11, 12, 0, 20, 21]);
    set_wanted(false);
}

#[test]
fn hook_ignores_implausible_row_vectors() {
    let _guard = lock();
    reset(true);
    cache(&[]);
    let mut host = FakeView::new(&pending_rows());
    host.view[(ROWS_OFFSET + VIEW_ROWS_LEN_DELTA) / 8] = 1 << 40;
    host.fire();
    host.view[(ROWS_OFFSET + VIEW_ROWS_LEN_DELTA) / 8] = 7;
    host.view[ROWS_OFFSET / 8] = 0x1003;
    host.fire();
    assert_eq!(host.user_ids(), vec![0, 10, 11, 12, 0, 20, 21]);
    set_wanted(false);
}

#[test]
fn undated_requests_sort_after_dated_ones() {
    let _guard = lock();
    reset(true);
    cache(&[(10, 3, i64::MIN), (11, 3, 300), (12, 3, 200), (20, 4, 50), (21, 4, 70)]);
    let mut host = FakeView::new(&pending_rows());
    host.fire();
    assert_eq!(host.user_ids(), vec![0, 11, 12, 10, 0, 21, 20]);
    set_wanted(false);
}

#[test]
fn hook_reads_the_rows_vec_where_the_scan_found_it() {
    let _guard = lock();
    reset(true);
    cache(&[(10, 3, 100), (11, 3, 300), (12, 3, 200), (20, 4, 50), (21, 4, 70)]);
    let mut host = FakeView::at(0x3e8, &pending_rows());
    host.fire();
    assert_eq!(host.user_ids(), vec![0, 11, 12, 10, 0, 21, 20]);
    let mut host = FakeView::at(0x3e8, &pending_rows());
    VIEW_ROWS_OFFSET.store(0, std::sync::atomic::Ordering::Release);
    host.fire();
    assert_eq!(host.user_ids(), vec![0, 10, 11, 12, 0, 20, 21]);
    set_wanted(false);
}
