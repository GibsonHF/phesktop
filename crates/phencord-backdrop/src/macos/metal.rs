use std::ffi::{c_char, c_void, CString};
use std::ptr;

use phencord_common::{BackdropConfig, BackdropFit};

use super::objc::{
    cls, sel, AutoreleasePool, Id, MTLCreateSystemDefaultDevice, MTLOrigin, MTLRegion, MTLSize,
    OwnedId,
};
use crate::picture::DecodedImage;

const MSL_SOURCE: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct Uniforms {
    float2 viewSize;
    float2 texSize;
    float dim;
    float blur;
    uint fitMode;
    uint _pad;
};

struct VSOut {
    float4 pos [[position]];
    float2 uv;
};

vertex VSOut phencord_vs(uint vid [[vertex_id]]) {
    float2 pos[3] = { float2(-1.0, -1.0), float2(3.0, -1.0), float2(-1.0, 3.0) };
    VSOut o;
    o.pos = float4(pos[vid], 0.0, 1.0);
    o.uv = float2((pos[vid].x + 1.0) * 0.5, 1.0 - (pos[vid].y + 1.0) * 0.5);
    return o;
}

float2 map_uv(float2 uv, float2 viewSize, float2 texSize, uint fitMode) {
    if (fitMode == 2u) return uv;
    float viewAspect = viewSize.x / max(viewSize.y, 1.0);
    float texAspect = texSize.x / max(texSize.y, 1.0);
    float2 scale = float2(1.0, 1.0);
    if (fitMode == 0u) {
        if (viewAspect > texAspect) {
            scale.y = texAspect / viewAspect;
        } else {
            scale.x = viewAspect / texAspect;
        }
    } else {
        if (viewAspect > texAspect) {
            scale.x = viewAspect / texAspect;
        } else {
            scale.y = texAspect / viewAspect;
        }
    }
    return (uv - 0.5) * scale + 0.5;
}

fragment float4 phencord_fs(
    VSOut in [[stage_in]],
    texture2d<float> img [[texture(0)]],
    constant Uniforms& u [[buffer(0)]]
) {
    constexpr sampler s(address::clamp_to_edge, filter::linear);
    float2 uv = map_uv(in.uv, u.viewSize, u.texSize, u.fitMode);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return float4(0.05, 0.05, 0.08, 1.0);
    }

    float4 col;
    if (u.blur <= 0.5) {
        col = img.sample(s, uv);
    } else {
        float2 px = (u.blur / max(u.viewSize, float2(1.0)));
        col = img.sample(s, uv) * 0.25;
        col += img.sample(s, uv + float2( px.x,  0.0)) * 0.125;
        col += img.sample(s, uv + float2(-px.x,  0.0)) * 0.125;
        col += img.sample(s, uv + float2( 0.0,  px.y)) * 0.125;
        col += img.sample(s, uv + float2( 0.0, -px.y)) * 0.125;
        col += img.sample(s, uv + float2( px.x,  px.y) * 0.7) * 0.0625;
        col += img.sample(s, uv + float2(-px.x,  px.y) * 0.7) * 0.0625;
        col += img.sample(s, uv + float2( px.x, -px.y) * 0.7) * 0.0625;
        col += img.sample(s, uv + float2(-px.x, -px.y) * 0.7) * 0.0625;
    }

    float keep = clamp(1.0 - u.dim, 0.0, 1.0);
    return float4(col.rgb * keep, 1.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Uniforms {
    view_size: [f32; 2],
    tex_size: [f32; 2],
    dim: f32,
    blur: f32,
    fit_mode: u32,
    _pad: u32,
}

pub(super) fn build_uniforms(
    w: u32,
    h: u32,
    tex_size: (u32, u32),
    cfg: &BackdropConfig,
) -> Option<Uniforms> {
    if !cfg.dim.is_finite() || !cfg.blur.is_finite() || !cfg.surface_opacity.is_finite() {
        return None;
    }
    let fit_mode = match cfg.fit {
        BackdropFit::Cover => 0,
        BackdropFit::Contain => 1,
        BackdropFit::Stretch => 2,
    };
    Some(Uniforms {
        view_size: [w as f32, h as f32],
        tex_size: [tex_size.0 as f32, tex_size.1 as f32],
        dim: cfg.dim.clamp(0.0, 1.0),
        blur: cfg.blur.clamp(0.0, 64.0),
        fit_mode,
        _pad: 0,
    })
}

pub(super) struct MetalContext {
    pub(super) device: Id,
    queue: Id,
    pipeline: Id,
    texture: Id,
    pub(super) tex_size: (u32, u32),
    pub(super) uploaded_gen: u64,
}

impl Drop for MetalContext {
    fn drop(&mut self) {
        // SAFETY: `MetalContext` exclusively owns +1 Metal references to each non-null handle;
        // drained inside a local autorelease pool and nulled immediately after release.
        unsafe {
            let _pool = AutoreleasePool::new();
            for obj in [self.texture, self.pipeline, self.queue, self.device] {
                if !obj.is_null() {
                    msg_send!(obj, sel(c"release") => ());
                }
            }
        }
        self.texture = ptr::null_mut();
        self.pipeline = ptr::null_mut();
        self.queue = ptr::null_mut();
        self.device = ptr::null_mut();
    }
}

/// # Safety
/// Must be called on macOS with Metal framework linked; returns owned +1 Metal handles.
pub(super) unsafe fn init_metal() -> Option<MetalContext> {
    // SAFETY: Autorelease pool drains temporary NSString/NSError objects before returning.
    let _pool = unsafe { AutoreleasePool::new() };

    // SAFETY: `MTLCreateSystemDefaultDevice` returns a +1 `MTLDevice` or null; owned by `OwnedId`.
    let device = OwnedId(unsafe { MTLCreateSystemDefaultDevice() });
    if device.is_null() {
        log::warn!("backdrop: MTLCreateSystemDefaultDevice returned null");
        return None;
    }

    // SAFETY: `device` is non-null; `newCommandQueue` returns a +1 `MTLCommandQueue` or null.
    let queue = OwnedId(unsafe { msg_send!(device.get(), sel(c"newCommandQueue") => Id) });
    if queue.is_null() {
        return None;
    }

    // SAFETY: `NSString` class lookup and UTF-8 string creation with NUL-terminated `c_src`.
    let ns_string_cls = unsafe { cls(c"NSString") };
    let c_src = CString::new(MSL_SOURCE).ok()?;
    let src_ns: Id = unsafe {
        msg_send!(ns_string_cls, sel(c"stringWithUTF8String:"); (c_src.as_ptr(), *const c_char) => Id)
    };
    if src_ns.is_null() {
        return None;
    }

    let mut err: Id = ptr::null_mut();
    // SAFETY: `device` and `src_ns` are non-null; returns +1 `MTLLibrary` owned by `OwnedId`.
    let library = OwnedId(unsafe {
        msg_send!(
            device.get(),
            sel(c"newLibraryWithSource:options:error:");
            (src_ns, Id),
            (ptr::null_mut(), Id),
            (&mut err as *mut Id, *mut Id)
            => Id
        )
    });
    if library.is_null() {
        log::error!("backdrop: failed to compile embedded MSL shader");
        return None;
    }

    // SAFETY: Static NUL-terminated function names passed to `NSString` and `MTLLibrary`.
    let (vs_fn, fs_fn) = unsafe {
        let vs_name = msg_send!(ns_string_cls, sel(c"stringWithUTF8String:"); (c"phencord_vs".as_ptr(), *const c_char) => Id);
        let fs_name = msg_send!(ns_string_cls, sel(c"stringWithUTF8String:"); (c"phencord_fs".as_ptr(), *const c_char) => Id);
        (
            OwnedId(msg_send!(library.get(), sel(c"newFunctionWithName:"); (vs_name, Id) => Id)),
            OwnedId(msg_send!(library.get(), sel(c"newFunctionWithName:"); (fs_name, Id) => Id)),
        )
    };
    if vs_fn.is_null() || fs_fn.is_null() {
        return None;
    }

    // SAFETY: Allocates +1 `MTLRenderPipelineDescriptor` (released by `OwnedId`) and configures it.
    let desc = OwnedId(unsafe { msg_send!(cls(c"MTLRenderPipelineDescriptor"), sel(c"new") => Id) });
    if desc.is_null() {
        return None;
    }
    // SAFETY: `desc`, `vs_fn`, and `fs_fn` are non-null valid Metal objects.
    unsafe {
        msg_send!(desc.get(), sel(c"setVertexFunction:"); (vs_fn.get(), Id) => ());
        msg_send!(desc.get(), sel(c"setFragmentFunction:"); (fs_fn.get(), Id) => ());
        let attachments: Id = msg_send!(desc.get(), sel(c"colorAttachments") => Id);
        if attachments.is_null() {
            return None;
        }
        let att0: Id =
            msg_send!(attachments, sel(c"objectAtIndexedSubscript:"); (0usize, usize) => Id);
        if att0.is_null() {
            return None;
        }
        msg_send!(att0, sel(c"setPixelFormat:"); (80usize, usize) => ());
    }

    let mut pipe_err: Id = ptr::null_mut();
    // SAFETY: `device` and `desc` are non-null; returns +1 `MTLRenderPipelineState` or null.
    let pipeline = OwnedId(unsafe {
        msg_send!(
            device.get(),
            sel(c"newRenderPipelineStateWithDescriptor:error:");
            (desc.get(), Id),
            (&mut pipe_err as *mut Id, *mut Id)
            => Id
        )
    });
    if pipeline.is_null() {
        log::error!("backdrop: failed to create MTLRenderPipelineState");
        return None;
    }

    // `desc`, `fs_fn`, `vs_fn`, and `library` are released automatically on scope exit.
    Some(MetalContext {
        device: device.into_raw(),
        queue: queue.into_raw(),
        pipeline: pipeline.into_raw(),
        texture: ptr::null_mut(),
        tex_size: (0, 0),
        uploaded_gen: 0,
    })
}

/// # Safety
/// Caller must hold an active autorelease pool and pass a validly initialized `MetalContext`.
pub(super) unsafe fn upload_texture(ctx: &mut MetalContext, img: &DecodedImage) -> bool {
    let expected_bytes = (img.width as usize)
        .checked_mul(img.height as usize)
        .and_then(|px| px.checked_mul(4));
    let Some(min_bytes) = expected_bytes else {
        return false;
    };
    if img.width == 0 || img.height == 0 || img.rgba.len() < min_bytes {
        log::warn!(
            "backdrop: rejecting invalid decoded image {}x{} ({} bytes)",
            img.width,
            img.height,
            img.rgba.len()
        );
        return false;
    }
    let Some(bytes_per_row) = (img.width as usize).checked_mul(4) else {
        return false;
    };

    if !ctx.texture.is_null() {
        // SAFETY: `ctx.texture` is an owned +1 `MTLTexture`; nulled immediately after release.
        unsafe { msg_send!(ctx.texture, sel(c"release") => ()) };
        ctx.texture = ptr::null_mut();
    }
    // SAFETY: Validated non-zero dimensions and `img.rgba.len() >= min_bytes`; `ctx.device` is live
    // and caller holds an active autorelease pool for the autoreleased `MTLTextureDescriptor`.
    let tex: Id = unsafe {
        let desc_cls = cls(c"MTLTextureDescriptor");
        let desc: Id = msg_send!(
            desc_cls,
            sel(c"texture2DDescriptorWithPixelFormat:width:height:mipmapped:");
            (70usize, usize),
            (img.width as usize, usize),
            (img.height as usize, usize),
            (0i8, i8)
            => Id
        );
        if desc.is_null() {
            return false;
        }
        let tex: Id = msg_send!(ctx.device, sel(c"newTextureWithDescriptor:"); (desc, Id) => Id);
        if tex.is_null() {
            return false;
        }
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: img.width as usize,
                height: img.height as usize,
                depth: 1,
            },
        };
        msg_send!(
            tex,
            sel(c"replaceRegion:mipmapLevel:withBytes:bytesPerRow:");
            (region, MTLRegion),
            (0usize, usize),
            (img.rgba.as_ptr().cast::<c_void>(), *const c_void),
            (bytes_per_row, usize)
            => ()
        );
        tex
    };

    ctx.texture = tex;
    ctx.tex_size = (img.width, img.height);
    true
}

/// # Safety
/// Caller must hold an active autorelease pool, a valid `MetalContext`, and a live `CAMetalLayer`.
pub(super) unsafe fn draw_once(
    ctx: &MetalContext,
    layer: Id,
    w: u32,
    h: u32,
    cfg: &BackdropConfig,
) -> bool {
    if layer.is_null() || ctx.texture.is_null() || w == 0 || h == 0 {
        return false;
    }
    let Some(uniforms) = build_uniforms(w, h, ctx.tex_size, cfg) else {
        log::warn!("backdrop: rejecting non-finite uniform values");
        return false;
    };
    // SAFETY: `layer`, `ctx.queue`, `ctx.pipeline`, and `ctx.texture` are non-null valid Metal
    // objects; every intermediate ObjC object is null-checked and drained by the caller's pool;
    // `&uniforms` stays live across `setFragmentBytes:length:atIndex:` (which copies bytes).
    unsafe {
        let drawable: Id = msg_send!(layer, sel(c"nextDrawable") => Id);
        if drawable.is_null() {
            return false;
        }
        let target_tex: Id = msg_send!(drawable, sel(c"texture") => Id);
        if target_tex.is_null() {
            return false;
        }
        let pass_cls = cls(c"MTLRenderPassDescriptor");
        let pass: Id = msg_send!(pass_cls, sel(c"renderPassDescriptor") => Id);
        if pass.is_null() {
            return false;
        }
        let attachments: Id = msg_send!(pass, sel(c"colorAttachments") => Id);
        if attachments.is_null() {
            return false;
        }
        let att0: Id =
            msg_send!(attachments, sel(c"objectAtIndexedSubscript:"); (0usize, usize) => Id);
        if att0.is_null() {
            return false;
        }
        msg_send!(att0, sel(c"setTexture:"); (target_tex, Id) => ());
        msg_send!(att0, sel(c"setLoadAction:"); (0usize, usize) => ());
        msg_send!(att0, sel(c"setStoreAction:"); (1usize, usize) => ());

        let cmd_buf: Id = msg_send!(ctx.queue, sel(c"commandBuffer") => Id);
        if cmd_buf.is_null() {
            return false;
        }
        let enc: Id =
            msg_send!(cmd_buf, sel(c"renderCommandEncoderWithDescriptor:"); (pass, Id) => Id);
        if enc.is_null() {
            return false;
        }

        msg_send!(enc, sel(c"setRenderPipelineState:"); (ctx.pipeline, Id) => ());
        msg_send!(enc, sel(c"setFragmentTexture:atIndex:"); (ctx.texture, Id), (0usize, usize) => ());
        msg_send!(
            enc,
            sel(c"setFragmentBytes:length:atIndex:");
            ((&uniforms as *const Uniforms).cast::<c_void>(), *const c_void),
            (std::mem::size_of::<Uniforms>(), usize),
            (0usize, usize)
            => ()
        );
        msg_send!(
            enc,
            sel(c"drawPrimitives:vertexStart:vertexCount:");
            (3usize, usize),
            (0usize, usize),
            (3usize, usize)
            => ()
        );
        msg_send!(enc, sel(c"endEncoding") => ());
        msg_send!(cmd_buf, sel(c"presentDrawable:"); (drawable, Id) => ());
        msg_send!(cmd_buf, sel(c"commit") => ());
    }
    true
}
