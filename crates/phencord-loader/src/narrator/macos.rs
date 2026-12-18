//! macOS `AVFoundation` `AVSpeechSynthesizer` backend for `VcNarrator`.

use std::ffi::{c_char, c_void, CStr};
#[cfg(not(test))]
use std::ffi::CString;
#[cfg(not(test))]
use std::ptr;
#[cfg(not(test))]
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
#[cfg(not(test))]
use std::sync::{LazyLock, Mutex, PoisonError};

#[cfg(not(test))]
use super::queue::{av_speech_rate, av_speech_volume, NarratorQueue, MAX_QUEUED_UTTERANCES};
#[cfg(not(test))]
use super::NarratorUtterance;

/// `AVSpeechBoundaryImmediate` (`NSInteger = 0`): stop current speech and drop queued items.
#[cfg(not(test))]
const AV_SPEECH_BOUNDARY_IMMEDIATE: isize = 0;

#[cfg(not(test))]
static SYNTH_PTR: AtomicUsize = AtomicUsize::new(0);
#[cfg(not(test))]
static SYNTH_MAY_EXIST: AtomicBool = AtomicBool::new(false);
#[cfg(not(test))]
static DRAIN_SCHEDULED: AtomicBool = AtomicBool::new(false);
#[cfg(not(test))]
static GENERATION: AtomicU64 = AtomicU64::new(0);
#[cfg(not(test))]
static QUEUE: LazyLock<Mutex<NarratorQueue>> =
    LazyLock::new(|| Mutex::new(NarratorQueue::new(MAX_QUEUED_UTTERANCES)));

#[link(name = "AVFoundation", kind = "framework")]
#[link(name = "objc")]
unsafe extern "C" {
    #[cfg(not(test))]
    static _dispatch_main_q: c_void;
    #[cfg(not(test))]
    fn dispatch_async_f(
        queue: *const c_void,
        context: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    #[cfg(test)]
    fn class_getInstanceMethod(cls: *mut c_void, sel: *mut c_void) -> *mut c_void;
    #[cfg(test)]
    fn class_getClassMethod(cls: *mut c_void, sel: *mut c_void) -> *mut c_void;
    #[cfg(not(test))]
    fn objc_msgSend();
    #[cfg(not(test))]
    fn objc_autoreleasePoolPush() -> *mut c_void;
    #[cfg(not(test))]
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[cfg(not(test))]
struct AutoreleasePool(*mut c_void);

#[cfg(not(test))]
impl AutoreleasePool {
    /// # Safety
    /// Must be dropped in LIFO order on the same thread that created it.
    #[inline]
    unsafe fn new() -> Self {
        // SAFETY: Paired with `objc_autoreleasePoolPop` in `Drop` on the same thread.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

#[cfg(not(test))]
impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        // SAFETY: `self.0` was returned by `objc_autoreleasePoolPush` on this thread.
        unsafe { objc_autoreleasePoolPop(self.0) };
    }
}

#[inline]
unsafe fn sel(name: &CStr) -> *mut c_void {
    // SAFETY: `name` is a NUL-terminated static ObjC selector name.
    unsafe { sel_registerName(name.as_ptr()) }
}

#[cfg(not(test))]
unsafe fn rust_to_nsstring(s: &str) -> *mut c_void {
    let Ok(cstr) = CString::new(s) else {
        return ptr::null_mut();
    };
    // SAFETY: Invoking `+[NSString stringWithUTF8String:]` with a valid NUL-terminated UTF-8 string.
    unsafe {
        let cls = objc_getClass(c"NSString".as_ptr());
        if cls.is_null() {
            return ptr::null_mut();
        }
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        f(cls, sel(c"stringWithUTF8String:"), cstr.as_ptr())
    }
}

#[cfg(not(test))]
unsafe fn stop_synth_immediate(synth: *mut c_void) {
    if synth.is_null() {
        return;
    }
    // SAFETY: Caller runs on `_dispatch_main_q` inside an autorelease pool with our singleton synth.
    unsafe {
        let msg_stop: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) -> u8 =
            std::mem::transmute(objc_msgSend as *const ());
        let _ = msg_stop(
            synth,
            sel(c"stopSpeakingAtBoundary:"),
            AV_SPEECH_BOUNDARY_IMMEDIATE,
        );
    }
}

#[cfg(not(test))]
unsafe extern "C" fn drain_on_main(_ctx: *mut c_void) {
    DRAIN_SCHEDULED.store(false, Ordering::SeqCst);
    let (batch_gen, need_stop_first, batch) = QUEUE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .drain_live();
    if batch.is_empty() {
        return;
    }
    // SAFETY: Dispatched onto `_dispatch_main_q`; manages singleton `AVSpeechSynthesizer`
    // inside a scoped autorelease pool using verified `AVFoundation` selectors.
    let _ = std::panic::catch_unwind(|| unsafe {
        let _pool = AutoreleasePool::new();
        let msg0_ptr: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        let msg1_ptr: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(objc_msgSend as *const ());
        let msg1_void: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(objc_msgSend as *const ());
        let msg1_f32: unsafe extern "C" fn(*mut c_void, *mut c_void, f32) =
            std::mem::transmute(objc_msgSend as *const ());

        let mut synth = SYNTH_PTR.load(Ordering::Acquire) as *mut c_void;
        if need_stop_first {
            stop_synth_immediate(synth);
        }
        if GENERATION.load(Ordering::Acquire) != batch_gen {
            return;
        }
        if synth.is_null() {
            let cls = objc_getClass(c"AVSpeechSynthesizer".as_ptr());
            if cls.is_null() {
                return;
            }
            let alloc = msg0_ptr(cls, sel(c"alloc"));
            if alloc.is_null() {
                return;
            }
            synth = msg0_ptr(alloc, sel(c"init"));
            if synth.is_null() {
                return;
            }
            SYNTH_PTR.store(synth as usize, Ordering::Release);
        }

        let utt_cls = objc_getClass(c"AVSpeechUtterance".as_ptr());
        if utt_cls.is_null() {
            return;
        }
        let voice_cls = objc_getClass(c"AVSpeechSynthesisVoice".as_ptr());
        let sel_utt = sel(c"speechUtteranceWithString:");
        let sel_voice_id = sel(c"voiceWithIdentifier:");
        let sel_set_voice = sel(c"setVoice:");
        let sel_set_vol = sel(c"setVolume:");
        let sel_set_rate = sel(c"setRate:");
        let sel_speak = sel(c"speakUtterance:");

        for utt in &batch {
            if GENERATION.load(Ordering::Acquire) != batch_gen {
                break;
            }
            let ns_text = rust_to_nsstring(&utt.text);
            if ns_text.is_null() {
                continue;
            }
            let av_utt = msg1_ptr(utt_cls, sel_utt, ns_text);
            if av_utt.is_null() {
                continue;
            }
            if let Some(ref voice_id) = utt.voice {
                if !voice_cls.is_null() {
                    let ns_voice = rust_to_nsstring(voice_id);
                    if !ns_voice.is_null() {
                        let voice_obj = msg1_ptr(voice_cls, sel_voice_id, ns_voice);
                        if !voice_obj.is_null() {
                            msg1_void(av_utt, sel_set_voice, voice_obj);
                        }
                    }
                }
            }
            msg1_f32(av_utt, sel_set_vol, av_speech_volume(utt.volume));
            msg1_f32(av_utt, sel_set_rate, av_speech_rate(utt.rate));
            // `-[AVSpeechSynthesizer speakUtterance:]` queues natively without cutting off speech.
            msg1_void(synth, sel_speak, av_utt);
        }
    });
}

#[cfg(not(test))]
unsafe extern "C" fn stop_on_main(ctx: *mut c_void) {
    let target_gen = ctx as usize as u64;
    let should_stop = QUEUE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .consume_stop_up_to(target_gen);
    if !should_stop {
        return;
    }
    let synth = SYNTH_PTR.load(Ordering::Acquire) as *mut c_void;
    if synth.is_null() {
        return;
    }
    // SAFETY: Runs on `_dispatch_main_q` for our owned singleton `AVSpeechSynthesizer`.
    let _ = std::panic::catch_unwind(|| unsafe {
        let _pool = AutoreleasePool::new();
        stop_synth_immediate(synth);
    });
}

#[cfg(not(test))]
pub(super) fn speak(utterance: NarratorUtterance) {
    let enqueued = QUEUE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .enqueue(utterance)
        .is_some();
    if !enqueued {
        return;
    }
    SYNTH_MAY_EXIST.store(true, Ordering::Release);
    if !DRAIN_SCHEDULED.swap(true, Ordering::SeqCst) {
        // SAFETY: `_dispatch_main_q` is GCD's static main queue.
        unsafe {
            dispatch_async_f(
                &_dispatch_main_q as *const c_void,
                ptr::null_mut(),
                drain_on_main,
            );
        }
    }
}

#[cfg(not(test))]
pub(super) fn stop() {
    let next_gen = {
        let mut q = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
        let g = q.cancel_all();
        // Publish `GENERATION` while still holding `QUEUE` so `speak()`/`drain_on_main`
        // can never observe a newer queue generation paired with an older atomic generation.
        GENERATION.store(g, Ordering::Release);
        g
    };
    if !SYNTH_MAY_EXIST.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: `_dispatch_main_q` is GCD's static main queue; `next_gen` is passed by value.
    unsafe {
        dispatch_async_f(
            &_dispatch_main_q as *const c_void,
            next_gen as usize as *mut c_void,
            stop_on_main,
        );
    }
}

#[cfg(test)]
pub(super) fn verify_av_speech_runtime_available() -> bool {
    // SAFETY: Read-only Objective-C class and method lookups in `AVFoundation`.
    unsafe {
        let synth_cls = objc_getClass(c"AVSpeechSynthesizer".as_ptr());
        let utt_cls = objc_getClass(c"AVSpeechUtterance".as_ptr());
        let voice_cls = objc_getClass(c"AVSpeechSynthesisVoice".as_ptr());
        if synth_cls.is_null() || utt_cls.is_null() || voice_cls.is_null() {
            return false;
        }
        !class_getInstanceMethod(synth_cls, sel(c"speakUtterance:")).is_null()
            && !class_getInstanceMethod(synth_cls, sel(c"stopSpeakingAtBoundary:")).is_null()
            && !class_getClassMethod(utt_cls, sel(c"speechUtteranceWithString:")).is_null()
            && !class_getClassMethod(voice_cls, sel(c"voiceWithIdentifier:")).is_null()
    }
}
