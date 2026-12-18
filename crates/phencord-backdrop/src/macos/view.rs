use std::ffi::{c_char, c_void};
use std::ptr;

use super::objc::{cls, msg_send_rect, sel, AutoreleasePool, CGRect, CGSize, Id, OwnedId};

pub(super) struct WindowProbe {
    pub(super) device: Id,
    pub(super) enable: bool,
    /// Retained (+1) `CAMetalLayer` handed back to `render_worker`; caller MUST release.
    pub(super) layer: Id,
    pub(super) width_px: u32,
    pub(super) height_px: u32,
    /// True when this probe attached a brand-new blank `NSView` + `CAMetalLayer`.
    pub(super) created: bool,
}

pub(super) extern "C" fn sync_backdrop_view_on_main(raw: *mut c_void) {
    // SAFETY: `dispatch_sync_f` passes `&mut WindowProbe` on the caller's stack, which remains
    // live and exclusively borrowed until this synchronous main-queue callback returns.
    let probe = unsafe { &mut *(raw as *mut WindowProbe) };
    // SAFETY: Executed synchronously on macOS's main queue (`_dispatch_main_q`), satisfying AppKit
    // main-thread requirements; wrapped in an autorelease pool and checking null before messaging.
    unsafe {
        let _pool = AutoreleasePool::new();
        let ns_app_cls = cls(c"NSApplication");
        let app: Id = msg_send!(ns_app_cls, sel(c"sharedApplication") => Id);
        if app.is_null() {
            return;
        }
        let windows: Id = msg_send!(app, sel(c"windows") => Id);
        if windows.is_null() {
            return;
        }
        let count: usize = msg_send!(windows, sel(c"count") => usize);
        let ns_view_cls = cls(c"NSView");
        let ns_string_cls = cls(c"NSString");
        let metal_layer_cls = cls(c"CAMetalLayer");
        let marker_id: Id = msg_send!(
            ns_string_cls,
            sel(c"stringWithUTF8String:");
            (c"dev.phencord.backdrop".as_ptr(), *const c_char)
            => Id
        );

        for i in 0..count {
            let win: Id = msg_send!(windows, sel(c"objectAtIndex:"); (i, usize) => Id);
            if win.is_null() {
                continue;
            }
            let visible: i8 = msg_send!(win, sel(c"isVisible") => i8);
            if visible == 0 {
                continue;
            }
            let style: usize = msg_send!(win, sel(c"styleMask") => usize);
            if (style & 1) == 0 {
                continue;
            }
            let content: Id = msg_send!(win, sel(c"contentView") => Id);
            if content.is_null() {
                continue;
            }
            let bounds = msg_send_rect(content, sel(c"bounds"));
            let scale: f64 = msg_send!(win, sel(c"backingScaleFactor") => f64);
            let scale = if scale.is_finite() && scale > 0.0 {
                scale
            } else {
                1.0
            };

            let subviews: Id = msg_send!(content, sel(c"subviews") => Id);
            let sub_cnt: usize = if subviews.is_null() {
                0
            } else {
                msg_send!(subviews, sel(c"count") => usize)
            };

            let mut host_view: Id = ptr::null_mut();
            let mut gpui_layer: Id = ptr::null_mut();
            for j in 0..sub_cnt {
                let sv: Id = msg_send!(subviews, sel(c"objectAtIndex:"); (j, usize) => Id);
                let sv_id: Id = msg_send!(sv, sel(c"identifier") => Id);
                let is_ours: i8 = if !sv_id.is_null() {
                    msg_send!(sv_id, sel(c"isEqualToString:"); (marker_id, Id) => i8)
                } else {
                    0
                };
                if is_ours != 0 {
                    host_view = sv;
                    continue;
                }
                let layer: Id = msg_send!(sv, sel(c"layer") => Id);
                if !layer.is_null() && gpui_layer.is_null() {
                    let is_metal: i8 =
                        msg_send!(layer, sel(c"isKindOfClass:"); (metal_layer_cls, Id) => i8);
                    if is_metal != 0 {
                        gpui_layer = layer;
                    }
                }
            }
            if gpui_layer.is_null() {
                let root_layer: Id = msg_send!(content, sel(c"layer") => Id);
                if !root_layer.is_null() {
                    gpui_layer = root_layer;
                }
            }

            if !probe.enable {
                if !host_view.is_null() {
                    msg_send!(host_view, sel(c"removeFromSuperview") => ());
                }
                if !gpui_layer.is_null() {
                    msg_send!(gpui_layer, sel(c"setOpaque:"); (1i8, i8) => ());
                }
                return;
            }

            if host_view.is_null() {
                let alloc: Id = msg_send!(ns_view_cls, sel(c"alloc") => Id);
                let view =
                    OwnedId(msg_send!(alloc, sel(c"initWithFrame:"); (bounds, CGRect) => Id));
                if view.is_null() {
                    return;
                }
                msg_send!(view.get(), sel(c"setIdentifier:"); (marker_id, Id) => ());
                msg_send!(view.get(), sel(c"setAutoresizingMask:"); (18usize, usize) => ());
                let layer: Id = msg_send!(metal_layer_cls, sel(c"layer") => Id);
                if layer.is_null() {
                    return;
                }
                msg_send!(layer, sel(c"setDevice:"); (probe.device, Id) => ());
                msg_send!(layer, sel(c"setPixelFormat:"); (80usize, usize) => ());
                msg_send!(layer, sel(c"setOpaque:"); (1i8, i8) => ());
                msg_send!(view.get(), sel(c"setLayer:"); (layer, Id) => ());
                msg_send!(view.get(), sel(c"setWantsLayer:"); (1i8, i8) => ());
                msg_send!(
                    content,
                    sel(c"addSubview:positioned:relativeTo:");
                    (view.get(), Id),
                    (-1isize, isize),
                    (ptr::null_mut(), Id)
                    => ()
                );
                host_view = view.get();
                probe.created = true;
                // `content` now retains `view`; drop releases our +1 `alloc`/`init` ownership.
            } else {
                msg_send!(host_view, sel(c"setFrame:"); (bounds, CGRect) => ());
            }

            let layer: Id = msg_send!(host_view, sel(c"layer") => Id);
            if !layer.is_null() {
                let w_px = (bounds.size.width * scale).round().max(1.0) as u32;
                let h_px = (bounds.size.height * scale).round().max(1.0) as u32;
                let drawable_size = CGSize {
                    width: w_px as f64,
                    height: h_px as f64,
                };
                msg_send!(layer, sel(c"setDrawableSize:"); (drawable_size, CGSize) => ());
                msg_send!(layer, sel(c"setContentsScale:"); (scale, f64) => ());
                if !gpui_layer.is_null() {
                    msg_send!(gpui_layer, sel(c"setOpaque:"); (0i8, i8) => ());
                }
                // Retain the layer on the main thread so it stays alive even if Discord closes the window.
                probe.layer = msg_send!(layer, sel(c"retain") => Id);
                probe.width_px = w_px;
                probe.height_px = h_px;
            }
            return;
        }
    }
}
