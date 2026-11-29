//! 自研双可变字体渲染引擎 FFI 桥接（零拷贝顶点流 + 持锁同步脏矩形回调上传）。

use std::ffi::{c_char, c_void, CStr};
use std::path::Path;
use std::ptr;
use std::sync::Mutex;

use miaopic_text::{
    AtlasDirtyRect, GlyphVertex, TextLayoutRequest, TextRenderEngine, UserRenderPreset,
};

use crate::error::{ffi_catch_unwind, MiaoFfiErrorCode, MiaoFfiResult};

/// 线程安全的不透明文本引擎句柄（包裹 `Mutex<TextRenderEngine>`）。
pub struct MiaoTextEngineHandle {
    engine: Mutex<TextRenderEngine>,
}

/// 跨 FFI 零拷贝传输的单个字形顶点（16B，严格对齐 `miaopic_text::GlyphVertex`）。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MiaoFfiGlyphVertex {
    pub x: f32,
    pub y: f32,
    pub u: f32,
    pub v: f32,
}

/// 需增量上传至 GPU `QRhiTexture::R8` 的脏矩形区域。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MiaoFfiAtlasDirtyRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// C 侧发起文本排版与光栅化的请求结构体。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MiaoFfiTextLayoutRequest {
    pub text: *const c_char,
    pub logical_font_size: f32,
    pub base_weight: u16,
    /// `<= 0` 表示不限宽。
    pub max_logical_width: f32,
    pub enable_ligatures: bool,
    pub is_dark_theme: bool,
    /// `0 = Auto`, `1 = Crisp`, `2 = Smooth`。
    pub preset: u8,
    pub dpr: f32,
    pub origin_x_logical: f32,
    pub origin_y_logical: f32,
    /// `0` 表示不限行，`1` 表示单行。
    pub max_lines: u32,
    pub elide_right: bool,
}

/// 文本排版与零拷贝顶点流结果（用完后须调用 `miaopic_text_layout_free`）。
#[repr(C)]
pub struct MiaoFfiTextLayoutResult {
    pub code: MiaoFfiErrorCode,
    pub logical_width: f32,
    pub logical_height: f32,
    pub gamma_scale: f32,
    pub atlas_generation: u64,
    pub vertices_ptr: *mut MiaoFfiGlyphVertex,
    pub vertices_len: usize,
}

/// 持锁期间同步触发的 R8 图集脏矩形上传回调，实现零拷贝 4MB 图集直传 GPU。
pub type MiaoFfiAtlasUploadCallback = Option<
    extern "C" fn(
        atlas_size: u32,
        atlas_generation: u64,
        pixels_ptr: *const u8,
        pixels_len: usize,
        dirty_rects_ptr: *const MiaoFfiAtlasDirtyRect,
        dirty_rects_len: usize,
        user_data: *mut c_void,
    ),
>;

impl MiaoFfiTextLayoutResult {
    fn err(code: MiaoFfiErrorCode) -> Self {
        Self {
            code,
            logical_width: 0.0,
            logical_height: 0.0,
            gamma_scale: 1.0,
            atlas_generation: 0,
            vertices_ptr: ptr::null_mut(),
            vertices_len: 0,
        }
    }
}

pub(crate) unsafe fn create_text_engine_impl(
    fonts_dir: *const c_char,
    initial_dpr: f32,
    out_handle: *mut *mut MiaoTextEngineHandle,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        if out_handle.is_null() {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "out_handle 不能为空");
        }
        *out_handle = ptr::null_mut();

        let dir_str = if fonts_dir.is_null() {
            None
        } else {
            match CStr::from_ptr(fonts_dir).to_str() {
                Ok(s) if !s.trim().is_empty() => Some(s),
                Ok(_) => None,
                Err(_) => {
                    return MiaoFfiResult::err(
                        MiaoFfiErrorCode::InvalidArgs,
                        "fonts_dir 非合法 UTF-8",
                    );
                }
            }
        };

        let dpr = if initial_dpr.is_finite() && initial_dpr > 0.25 {
            initial_dpr
        } else {
            1.0
        };

        match TextRenderEngine::new(dir_str.map(Path::new), dpr) {
            Ok(engine) => {
                let boxed = Box::new(MiaoTextEngineHandle {
                    engine: Mutex::new(engine),
                });
                *out_handle = Box::into_raw(boxed);
                MiaoFfiResult::ok()
            }
            Err(msg) => MiaoFfiResult::err(MiaoFfiErrorCode::DecodeFailed, msg),
        }
    })
}

pub(crate) unsafe fn destroy_text_engine_impl(handle: *mut MiaoTextEngineHandle) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        if !handle.is_null() {
            drop(Box::from_raw(handle));
        }
        MiaoFfiResult::ok()
    })
}

pub(crate) unsafe fn text_engine_info_impl(handle: *const MiaoTextEngineHandle) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let Some(handle_ref) = handle.as_ref() else {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "text handle 不能为空");
        };
        let Ok(guard) = handle_ref.engine.lock() else {
            return MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, "text engine mutex poisoned");
        };
        let info = guard.info();
        let payload = serde_json::json!({
            "monoFamily": info.mono_family,
            "cjkFamily": info.cjk_family,
            "usingBundledMono": info.using_bundled_mono,
            "usingBundledCjk": info.using_bundled_cjk,
            "atlasSize": guard.atlas_size(),
            "atlasGeneration": guard.atlas_generation(),
            "cachedGlyphs": guard.cached_glyph_count(),
        });
        MiaoFfiResult::ok_json(payload.to_string())
    })
}

pub(crate) unsafe fn layout_text_impl(
    handle: *const MiaoTextEngineHandle,
    req: MiaoFfiTextLayoutRequest,
) -> MiaoFfiTextLayoutResult {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(handle_ref) = handle.as_ref() else {
            return MiaoFfiTextLayoutResult::err(MiaoFfiErrorCode::InvalidArgs);
        };
        let text = if req.text.is_null() {
            ""
        } else {
            match CStr::from_ptr(req.text).to_str() {
                Ok(s) => s,
                Err(_) => return MiaoFfiTextLayoutResult::err(MiaoFfiErrorCode::InvalidArgs),
            }
        };

        let Ok(mut guard) = handle_ref.engine.lock() else {
            return MiaoFfiTextLayoutResult::err(MiaoFfiErrorCode::Unknown);
        };

        let rust_req = TextLayoutRequest {
            text,
            logical_font_size: req.logical_font_size,
            base_weight: req.base_weight,
            max_logical_width: (req.max_logical_width > 0.0).then_some(req.max_logical_width),
            enable_ligatures: req.enable_ligatures,
            is_dark_theme: req.is_dark_theme,
            preset: UserRenderPreset::from_u8(req.preset),
            dpr: req.dpr,
            origin_x_logical: req.origin_x_logical,
            origin_y_logical: req.origin_y_logical,
            max_lines: req.max_lines,
            elide_right: req.elide_right,
        };

        let out = guard.layout_text(&rust_req);
        let ffi_verts: Box<[MiaoFfiGlyphVertex]> = out
            .vertices
            .into_iter()
            .map(|v: GlyphVertex| MiaoFfiGlyphVertex {
                x: v.x,
                y: v.y,
                u: v.u,
                v: v.v,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let len = ffi_verts.len();
        let ptr = if len == 0 {
            ptr::null_mut()
        } else {
            Box::into_raw(ffi_verts) as *mut MiaoFfiGlyphVertex
        };

        MiaoFfiTextLayoutResult {
            code: MiaoFfiErrorCode::Ok,
            logical_width: out.logical_width,
            logical_height: out.logical_height,
            gamma_scale: out.gamma_scale,
            atlas_generation: out.atlas_generation,
            vertices_ptr: ptr,
            vertices_len: len,
        }
    }));

    match outcome {
        Ok(res) => res,
        Err(_) => MiaoFfiTextLayoutResult::err(MiaoFfiErrorCode::Unknown),
    }
}

pub(crate) unsafe fn free_text_layout_impl(result: MiaoFfiTextLayoutResult) {
    if !result.vertices_ptr.is_null() && result.vertices_len > 0 {
        let slice_ptr = ptr::slice_from_raw_parts_mut(result.vertices_ptr, result.vertices_len);
        drop(Box::from_raw(slice_ptr));
    }
}

pub(crate) unsafe fn consume_atlas_updates_impl(
    handle: *const MiaoTextEngineHandle,
    force_full_upload: bool,
    callback: MiaoFfiAtlasUploadCallback,
    user_data: *mut c_void,
) -> MiaoFfiResult {
    ffi_catch_unwind(|| {
        let Some(handle_ref) = handle.as_ref() else {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "text handle 不能为空");
        };
        let Some(cb) = callback else {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "callback 不能为空");
        };
        let Ok(mut guard) = handle_ref.engine.lock() else {
            return MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, "text engine mutex poisoned");
        };

        let size = guard.atlas_size();
        let generation = guard.atlas_generation();
        let full_rect = [MiaoFfiAtlasDirtyRect {
            x: 0,
            y: 0,
            w: size,
            h: size,
        }];

        if force_full_upload {
            let pixels = guard.atlas_pixels();
            cb(
                size,
                generation,
                pixels.as_ptr(),
                pixels.len(),
                full_rect.as_ptr(),
                full_rect.len(),
                user_data,
            );
            guard.clear_dirty_rects();
        } else if !guard.dirty_rects().is_empty() {
            let rects: Vec<MiaoFfiAtlasDirtyRect> = guard
                .dirty_rects()
                .iter()
                .map(|r: &AtlasDirtyRect| MiaoFfiAtlasDirtyRect {
                    x: r.x,
                    y: r.y,
                    w: r.w,
                    h: r.h,
                })
                .collect();
            let pixels = guard.atlas_pixels();
            cb(
                size,
                generation,
                pixels.as_ptr(),
                pixels.len(),
                rects.as_ptr(),
                rects.len(),
                user_data,
            );
            guard.clear_dirty_rects();
        }

        MiaoFfiResult::ok()
    })
}

#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;
