//! Windows SAPI 5 COM `ISpVoice` backend for `VcNarrator`.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};

use super::queue::{NarratorQueue, MAX_QUEUED_UTTERANCES};
use super::NarratorUtterance;

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const CLSCTX_ALL: u32 = 23;
const SPF_ASYNC: u32 = 1;
const SPF_PURGEBEFORESPEAK: u32 = 2;
const SPF_IS_NOT_XML: u32 = 16;

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// CLSID_SpVoice {96749377-3391-11D2-9EE3-00C04F797396}
const CLSID_SP_VOICE: Guid = Guid {
    data1: 0x9674_9377,
    data2: 0x3391,
    data3: 0x11d2,
    data4: [0x9e, 0xe3, 0x00, 0xc0, 0x4f, 0x79, 0x73, 0x96],
};

// IID_ISpVoice {6C44DF74-72B9-4992-A1EC-EF996E0422D4}
const IID_ISP_VOICE: Guid = Guid {
    data1: 0x6c44_df74,
    data2: 0x72b9,
    data3: 0x4992,
    data4: [0xa1, 0xec, 0xef, 0x99, 0x6e, 0x04, 0x22, 0xd4],
};

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
    fn CoCreateInstance(
        rclsid: *const Guid,
        p_unk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> i32;
    fn CoUninitialize();
}

struct WorkerState {
    queue: Mutex<NarratorQueue>,
    cv: Condvar,
}

static GENERATION: AtomicU64 = AtomicU64::new(0);
static WORKER: OnceLock<Arc<WorkerState>> = OnceLock::new();

fn worker() -> &'static Arc<WorkerState> {
    WORKER.get_or_init(|| {
        let state = Arc::new(WorkerState {
            queue: Mutex::new(NarratorQueue::new(MAX_QUEUED_UTTERANCES)),
            cv: Condvar::new(),
        });
        let worker_state = Arc::clone(&state);
        let _ = std::thread::Builder::new()
            .name("phencord-narrator".to_owned())
            // SAFETY: Dedicated STA COM thread initializes SAPI 5 `ISpVoice` using verified
            // `sapi.h` vtable slots (20=Speak, 28=SetRate, 30=SetVolume) for the process lifetime.
            .spawn(move || unsafe {
                let hr_init = CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED);
                let mut voice: *mut c_void = ptr::null_mut();
                let hr = CoCreateInstance(
                    &CLSID_SP_VOICE,
                    ptr::null_mut(),
                    CLSCTX_ALL,
                    &IID_ISP_VOICE,
                    &mut voice,
                );
                if hr < 0 || voice.is_null() {
                    log::warn!("narrator: SAPI ISpVoice init failed (hr={hr:#x})");
                    if hr_init >= 0 {
                        CoUninitialize();
                    }
                    return;
                }
                let vtbl = *(voice as *const *const *const c_void);
                let speak_fn: unsafe extern "system" fn(
                    *mut c_void,
                    *const u16,
                    u32,
                    *mut u32,
                ) -> i32 = std::mem::transmute(*vtbl.add(20));
                let set_rate_fn: unsafe extern "system" fn(*mut c_void, i32) -> i32 =
                    std::mem::transmute(*vtbl.add(28));
                let set_vol_fn: unsafe extern "system" fn(*mut c_void, u16) -> i32 =
                    std::mem::transmute(*vtbl.add(30));

                loop {
                    let (batch_gen, need_stop, batch) = {
                        let mut q = worker_state
                            .queue
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        loop {
                            let stopped = q.consume_stop_up_to(u64::MAX);
                            let (gen, need_stop_before, batch) = q.drain_live();
                            let should_stop = stopped || need_stop_before;
                            if should_stop || !batch.is_empty() {
                                break (gen, should_stop, batch);
                            }
                            q = worker_state
                                .cv
                                .wait(q)
                                .unwrap_or_else(PoisonError::into_inner);
                        }
                    };
                    if need_stop {
                        let empty: [u16; 1] = [0];
                        let _ = speak_fn(
                            voice,
                            empty.as_ptr(),
                            SPF_ASYNC | SPF_PURGEBEFORESPEAK | SPF_IS_NOT_XML,
                            ptr::null_mut(),
                        );
                    }
                    for utt in &batch {
                        if GENERATION.load(Ordering::Acquire) != batch_gen {
                            break;
                        }
                        let vol = (utt.volume.clamp(0.0, 1.0) * 100.0).round() as u16;
                        let rate = ((utt.rate.clamp(0.1, 2.0) - 1.0) * 6.0)
                            .round()
                            .clamp(-10.0, 10.0) as i32;
                        let _ = set_vol_fn(voice, vol);
                        let _ = set_rate_fn(voice, rate);
                        let clean = utt.text.replace('\0', " ");
                        let wide: Vec<u16> = clean.encode_utf16().chain(Some(0)).collect();
                        // `SPF_ASYNC` queues the text behind any currently speaking utterance.
                        let _ = speak_fn(
                            voice,
                            wide.as_ptr(),
                            SPF_ASYNC | SPF_IS_NOT_XML,
                            ptr::null_mut(),
                        );
                    }
                }
            });
        state
    })
}

pub(super) fn speak(utterance: NarratorUtterance) {
    let state = worker();
    let enqueued = state
        .queue
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .enqueue(utterance)
        .is_some();
    if enqueued {
        state.cv.notify_one();
    }
}

pub(super) fn stop() {
    if let Some(state) = WORKER.get() {
        let mut q = state.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let g = q.cancel_all();
        GENERATION.store(g, Ordering::Release);
        drop(q);
        state.cv.notify_one();
    }
}
