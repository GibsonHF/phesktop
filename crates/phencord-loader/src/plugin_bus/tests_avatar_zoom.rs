use std::sync::atomic::Ordering;
use std::sync::{MutexGuard, PoisonError};

use phencord_hook::memory::TrampolinePage;
use phencord_sigscan::{AvatarZoomSigs, FloatLoadSite, PluginHookSigs};

use super::{disp_to, set_wanted, sync_avatar_zoom, CELL, WANTED, WRITTEN_SLIDER_BITS};
use crate::plugin_bus::retry::SyncOutcome;

const CLAMP_AT: usize = 0x00;
const SLIDER_AT: usize = 0x10;
const CONST_AT: usize = 0x40;
const STOCK_MAX: f32 = 2.0;

struct FakeText {
    page: TrampolinePage,
    sigs: PluginHookSigs,
    _guard: MutexGuard<'static, ()>,
}

fn insn(opcode: [u8; 4], insn_va: usize, const_va: usize) -> Vec<u8> {
    let mut bytes = opcode.to_vec();
    bytes.extend_from_slice(&((const_va as isize - (insn_va + 8) as isize) as i32).to_le_bytes());
    bytes
}

fn site(at: usize) -> FloatLoadSite {
    FloatLoadSite {
        disp_rva: (at + 4) as u64,
        orig_disp: (CONST_AT as isize - (at + 8) as isize) as i32,
    }
}

impl FakeText {
    fn new() -> Self {
        let guard = crate::plugins::api::THEME_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        WANTED.store(false, Ordering::Release);
        CELL.store(0, Ordering::Release);
        WRITTEN_SLIDER_BITS.store(0, Ordering::Release);
        let page = TrampolinePage::from_builder_near(CELL.as_ptr() as usize, 0x100, |va| {
            let mut code = vec![0xcc; 0x100];
            let clamp = insn([0xf3, 0x0f, 0x10, 0x25], va + CLAMP_AT, va + CONST_AT);
            let slider = insn([0xf3, 0x0f, 0x10, 0x0d], va + SLIDER_AT, va + CONST_AT);
            code[CLAMP_AT..CLAMP_AT + 8].copy_from_slice(&clamp);
            code[SLIDER_AT..SLIDER_AT + 8].copy_from_slice(&slider);
            code[CONST_AT..CONST_AT + 4].copy_from_slice(&STOCK_MAX.to_le_bytes());
            Ok(code)
        })
        .expect("fake text page");
        let sigs = PluginHookSigs {
            avatar_zoom: Some(AvatarZoomSigs {
                slider_max: site(SLIDER_AT),
                clamp_max: site(CLAMP_AT),
                slider_max_is_immediate: false,
            }),
            ..PluginHookSigs::default()
        };
        Self {
            page,
            sigs,
            _guard: guard,
        }
    }

    fn into_immediate_slider(mut self) -> Self {
        let movabs = [0x48, 0xb8, 0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x40];
        // SAFETY: the fake text page is mapped and `patch_bytes` handles its protection.
        unsafe { phencord_hook::patch_bytes(self.base() + SLIDER_AT, &movabs) }
            .expect("write movabs");
        if let Some(zoom) = self.sigs.avatar_zoom.as_mut() {
            zoom.slider_max = FloatLoadSite {
                disp_rva: (SLIDER_AT + 6) as u64,
                orig_disp: STOCK_MAX.to_bits() as i32,
            };
            zoom.slider_max_is_immediate = true;
        }
        self
    }

    fn immediate_max(&self) -> f32 {
        // SAFETY: the immediate lies inside the mapped fake text page.
        unsafe { std::ptr::read_unaligned((self.base() + SLIDER_AT + 6) as *const f32) }
    }

    fn base(&self) -> usize {
        self.page.as_ptr() as usize
    }

    fn sync(&self) -> SyncOutcome {
        let mut outcome = SyncOutcome::default();
        // SAFETY: `base` is the fake text page the signatures were built against.
        unsafe { sync_avatar_zoom(self.base(), &self.sigs, &mut outcome) };
        outcome
    }

    fn loaded_max(&self, at: usize) -> f32 {
        let field = self.base() + at + 4;
        // SAFETY: both addresses are inside the fake text page or the constant page it points to.
        unsafe {
            let disp = std::ptr::read_unaligned(field as *const i32);
            let target = (field + 4).wrapping_add_signed(disp as isize);
            std::ptr::read_unaligned(target as *const f32)
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        // SAFETY: the fake text page is mapped for at least 0x100 readable bytes.
        unsafe { std::slice::from_raw_parts(self.base() as *const u8, 0x20) }.to_vec()
    }

    fn shared_constant(&self) -> f32 {
        // SAFETY: the constant sits inside the mapped fake text page.
        unsafe { std::ptr::read_unaligned((self.base() + CONST_AT) as *const f32) }
    }

    fn corrupt(&self, at: usize) {
        // SAFETY: the page is mapped and `patch_bytes` handles its protection.
        unsafe { phencord_hook::patch_bytes(self.base() + at + 4, &[1, 2, 3, 4]) }
            .expect("corrupt site");
    }
}

impl Drop for FakeText {
    fn drop(&mut self) {
        WANTED.store(false, Ordering::Release);
        CELL.store(0, Ordering::Release);
        WRITTEN_SLIDER_BITS.store(0, Ordering::Release);
    }
}

#[test]
fn enabling_points_both_loads_at_the_configured_max() {
    let text = FakeText::new();
    assert_eq!(text.loaded_max(SLIDER_AT), STOCK_MAX);
    assert_eq!(text.loaded_max(CLAMP_AT), STOCK_MAX);

    set_wanted(true, 6.0);
    let outcome = text.sync();
    assert_eq!(outcome, SyncOutcome::default());
    assert_eq!(text.loaded_max(SLIDER_AT), 6.0);
    assert_eq!(text.loaded_max(CLAMP_AT), 6.0);

    assert_eq!(text.shared_constant(), STOCK_MAX);
}

#[test]
fn changing_the_multiplier_reuses_the_constant_page() {
    let text = FakeText::new();
    set_wanted(true, 4.0);
    text.sync();
    let cell = CELL.load(Ordering::Acquire);
    assert_ne!(cell, 0);

    set_wanted(true, 11.0);
    assert_eq!(text.sync(), SyncOutcome::default());
    assert_eq!(CELL.load(Ordering::Acquire), cell);
    assert_eq!(text.loaded_max(SLIDER_AT), 11.0);
    assert_eq!(text.loaded_max(CLAMP_AT), 11.0);
}

#[test]
fn disabling_restores_the_original_bytes() {
    let text = FakeText::new();
    let before = text.snapshot();
    set_wanted(true, 8.0);
    text.sync();
    set_wanted(false, 8.0);
    assert_eq!(text.sync(), SyncOutcome::default());
    assert_eq!(text.snapshot(), before);
    assert_eq!(text.loaded_max(SLIDER_AT), STOCK_MAX);
    assert_eq!(text.loaded_max(CLAMP_AT), STOCK_MAX);
}

#[test]
fn disabled_plugin_never_touches_the_text() {
    let text = FakeText::new();
    let before = text.snapshot();
    assert_eq!(text.sync(), SyncOutcome::default());
    assert_eq!(text.snapshot(), before);
    assert_eq!(CELL.load(Ordering::Acquire), 0);
}

#[test]
fn unexpected_site_bytes_leave_both_loads_alone() {
    let text = FakeText::new();
    text.corrupt(SLIDER_AT);
    set_wanted(true, 6.0);
    let outcome = text.sync();
    assert!(outcome.failed);
    assert_eq!(text.loaded_max(CLAMP_AT), STOCK_MAX);
}

#[test]
fn missing_sites_do_nothing() {
    let mut text = FakeText::new();
    text.sigs.avatar_zoom = None;
    set_wanted(true, 6.0);
    assert_eq!(text.sync(), SyncOutcome::default());
    assert_eq!(CELL.load(Ordering::Acquire), 0);
}

#[test]
fn displacement_must_fit_a_rip_relative_operand() {
    assert_eq!(disp_to(0x2000, 0x1000), Some(0x1000 - 4));
    assert_eq!(disp_to(0x1000, 0x2000), Some(-0x1000 - 4));
    assert_eq!(disp_to(0x1_0000_0000_0000, 0x1000), None);
}

#[test]
fn an_immediate_slider_max_is_rewritten_with_the_clamp_and_restored_with_it() {
    let text = FakeText::new().into_immediate_slider();
    let before = text.snapshot();
    set_wanted(true, 6.0);
    assert_eq!(text.sync(), SyncOutcome::default());
    assert_eq!(text.immediate_max(), 6.0);
    assert_eq!(text.loaded_max(CLAMP_AT), 6.0);

    set_wanted(true, 11.0);
    assert_eq!(text.sync(), SyncOutcome::default());
    assert_eq!(text.immediate_max(), 11.0);
    assert_eq!(text.loaded_max(CLAMP_AT), 11.0);

    set_wanted(false, 11.0);
    assert_eq!(text.sync(), SyncOutcome::default());
    assert_eq!(text.snapshot(), before);
}

#[test]
fn an_unexpected_immediate_leaves_both_sites_alone() {
    let text = FakeText::new().into_immediate_slider();
    // SAFETY: the fake text page is mapped and `patch_bytes` handles its protection.
    unsafe { phencord_hook::patch_bytes(text.base() + SLIDER_AT + 6, &[1, 2, 3, 4]) }
        .expect("corrupt immediate");
    set_wanted(true, 6.0);
    assert!(text.sync().failed);
    assert_eq!(text.loaded_max(CLAMP_AT), STOCK_MAX);
}
