//! Event-driven AppKit + Metal backdrop backend for macOS (`arm64` and Intel `x86_64`).
//!
//! Installs a dedicated `NSView` + `CAMetalLayer` below GPUI's `CAMetalLayer` (`NSWindowBelow`),
//! sets GPUI's layer to non-opaque once our backdrop has rendered, and only redraws on
//! wallpaper change or window resize (zero 120 FPS spin loop, ~0% idle CPU/GPU).

#[macro_use]
mod objc;
mod metal;
mod view;

use std::ffi::c_void;
use std::ptr;
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use anyhow::Result;
use phencord_common::BackdropConfig;

use self::metal::{draw_once, init_metal, upload_texture};
use self::objc::{dispatch_sync_f, AutoreleasePool, OwnedId, _dispatch_main_q};
use self::view::{sync_backdrop_view_on_main, WindowProbe};
use crate::picture::DecodedImage;

struct SharedJob {
    image: Option<Arc<DecodedImage>>,
    config: BackdropConfig,
    generation: u64,
    enabled: bool,
}

struct WorkerState {
    mu: Mutex<SharedJob>,
    cv: Condvar,
}

static WORKER: OnceLock<Arc<WorkerState>> = OnceLock::new();

fn worker_state() -> Arc<WorkerState> {
    WORKER
        .get_or_init(|| {
            let state = Arc::new(WorkerState {
                mu: Mutex::new(SharedJob {
                    image: None,
                    config: BackdropConfig::default(),
                    generation: 0,
                    enabled: false,
                }),
                cv: Condvar::new(),
            });
            let clone = Arc::clone(&state);
            let _ = std::thread::Builder::new()
                .name("phencord-backdrop-metal".to_owned())
                .spawn(move || render_worker(clone));
            state
        })
        .clone()
}

pub fn update(image: DecodedImage, config: BackdropConfig) -> Result<()> {
    if !config.dim.is_finite() || !config.blur.is_finite() || !config.surface_opacity.is_finite() {
        anyhow::bail!("backdrop config contains non-finite float value");
    }
    let st = worker_state();
    let mut g = st.mu.lock().unwrap_or_else(PoisonError::into_inner);
    g.image = Some(Arc::new(image));
    g.config = config;
    g.enabled = true;
    g.generation = g.generation.wrapping_add(1);
    st.cv.notify_all();
    Ok(())
}

pub fn disable() {
    if let Some(st) = WORKER.get() {
        let mut g = st.mu.lock().unwrap_or_else(PoisonError::into_inner);
        g.enabled = false;
        g.image = None;
        g.generation = g.generation.wrapping_add(1);
        st.cv.notify_all();
    }
    crate::set_drawn(false);
}

fn render_worker(state: Arc<WorkerState>) {
    // SAFETY: Initializes an owned Metal device/queue/pipeline inside its own autorelease pool.
    let Some(mut metal) = (unsafe { init_metal() }) else {
        crate::set_drawn(false);
        return;
    };

    let mut last_size = (0u32, 0u32);
    let mut last_layer_ptr = 0usize;
    let mut last_drawn_gen = 0u64;
    let mut last_attempted_gen = 0u64;
    let mut needs_backoff = false;

    loop {
        // SAFETY: Drains autoreleased ObjC/Metal objects allocated during this render iteration.
        let _pool = unsafe { AutoreleasePool::new() };

        let (enabled, image, cfg, gen) = {
            let guard = state.mu.lock().unwrap_or_else(PoisonError::into_inner);
            let retrying_same = needs_backoff && guard.generation == last_attempted_gen;
            let guard = if guard.generation == last_drawn_gen || retrying_same {
                let wait_dur = if retrying_same {
                    Duration::from_millis(250)
                } else if guard.enabled {
                    Duration::from_millis(500)
                } else {
                    Duration::from_secs(60)
                };
                state
                    .cv
                    .wait_timeout(guard, wait_dur)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            } else {
                guard
            };
            (
                guard.enabled,
                guard.image.clone(),
                guard.config.clone(),
                guard.generation,
            )
        };
        needs_backoff = false;

        let mut probe = WindowProbe {
            device: metal.device,
            enable: enabled,
            layer: ptr::null_mut(),
            width_px: 0,
            height_px: 0,
            created: false,
        };
        // SAFETY: Runs on a background thread with `state.mu` released; `&mut probe` remains
        // valid on the stack until `dispatch_sync_f` returns.
        unsafe {
            dispatch_sync_f(
                &_dispatch_main_q as *const c_void,
                (&mut probe as *mut WindowProbe).cast(),
                sync_backdrop_view_on_main,
            );
        }
        // Take ownership of the retained CAMetalLayer so it is always released even on early paths.
        let layer_guard = OwnedId(probe.layer);

        if !enabled || image.is_none() {
            crate::set_drawn(false);
            last_drawn_gen = gen;
            last_size = (0, 0);
            last_layer_ptr = 0;
            drop(layer_guard);
            continue;
        }

        if let Some(ref img) = image {
            // SAFETY: `metal` is exclusively owned by this worker thread and `_pool` is active.
            if metal.uploaded_gen != gen && unsafe { upload_texture(&mut metal, img) } {
                metal.uploaded_gen = gen;
            }
        }

        let size = (probe.width_px, probe.height_px);
        let layer_ptr = layer_guard.get() as usize;
        if layer_guard.is_null() {
            last_layer_ptr = 0;
        }
        let needs_draw = !layer_guard.is_null()
            && (probe.created
                || layer_ptr != last_layer_ptr
                || gen != last_drawn_gen
                || size != last_size);
        // SAFETY: `layer_guard` retains a valid `CAMetalLayer`, `metal` is initialized, and `_pool` is active.
        if needs_draw && unsafe { draw_once(&metal, layer_guard.get(), size.0, size.1, &cfg) } {
            crate::set_drawn(true);
            last_drawn_gen = gen;
            last_size = size;
            last_layer_ptr = layer_ptr;
        } else if last_drawn_gen != gen || needs_draw {
            last_attempted_gen = gen;
            needs_backoff = true;
        }
        drop(layer_guard);
    }
}

#[cfg(test)]
mod tests {
    use super::metal::{build_uniforms, init_metal, upload_texture};
    use super::objc::AutoreleasePool;
    use super::*;

    #[test]
    fn metal_shader_compiles_and_uploads_texture_on_gpu() {
        // SAFETY: Initializes an owned Metal context for this test (dropped at end of scope).
        let Some(mut ctx) = (unsafe { init_metal() }) else {
            if std::env::var_os("CI").is_some() {
                // Headless CI macOS VMs may not expose a Metal GPU device.
                return;
            }
            panic!("Metal device and shader pipeline should initialize");
        };
        // SAFETY: Balances autorelease pool push/pop on the test thread.
        let _pool = unsafe { AutoreleasePool::new() };
        let img = DecodedImage {
            width: 32,
            height: 32,
            rgba: vec![128u8; 32 * 32 * 4],
        };
        // SAFETY: `ctx` is validly initialized and `_pool` is active on this thread.
        assert!(unsafe { upload_texture(&mut ctx, &img) });
        assert_eq!(ctx.tex_size, (32, 32));

        // Invalid dimensions and truncated buffers must be rejected cleanly.
        let zero = DecodedImage {
            width: 0,
            height: 32,
            rgba: vec![0u8; 128],
        };
        // SAFETY: `upload_texture` validates dimensions before dereferencing `img.rgba`.
        assert!(!unsafe { upload_texture(&mut ctx, &zero) });

        let truncated = DecodedImage {
            width: 32,
            height: 32,
            rgba: vec![0u8; 16],
        };
        // SAFETY: `upload_texture` checks `img.rgba.len() >= min_bytes` before Metal FFI calls.
        assert!(!unsafe { upload_texture(&mut ctx, &truncated) });
    }

    #[test]
    fn uniforms_reject_non_finite_values() {
        let mut cfg = BackdropConfig::default();
        assert!(build_uniforms(100, 100, (32, 32), &cfg).is_some());

        cfg.blur = f32::NAN;
        assert!(build_uniforms(100, 100, (32, 32), &cfg).is_none());

        cfg.blur = 8.0;
        cfg.dim = f32::INFINITY;
        assert!(build_uniforms(100, 100, (32, 32), &cfg).is_none());

        cfg.dim = 0.5;
        cfg.surface_opacity = f32::NEG_INFINITY;
        assert!(build_uniforms(100, 100, (32, 32), &cfg).is_none());
    }
}
