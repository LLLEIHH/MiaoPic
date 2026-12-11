//! 色彩管理 FFI 桥接（CMYK 3 层 ICC 发现/导入/切换、屏幕 ICC 探测、1089×33 2D Strip 3D LUT 零拷贝烘培）。

use std::ffi::{c_char, c_void};
use std::fs;
use std::ptr;
use std::sync::Arc;

use miaopic_core::color_core::{
    self, CmykProfileEntry, ColorCore, DisplayIccInfo, BUILTIN_CMYK_ID, LUT_GRID_SIZE,
    LUT_STRIP_HEIGHT, LUT_STRIP_WIDTH,
};
use serde::Serialize;

use crate::error::{free_ffi_result, into_c_string, MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{ffi_try, json_ok, opt_cstr, opt_path, req_path};
use crate::media::MiaoFfiImageResult;

const MAX_DISPLAY_ICC_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CmykStatePayload {
    active_name: String,
    active_source: String,
    active_path: Option<String>,
    profiles: Vec<CmykProfileEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CmykImportPayload {
    imported: CmykProfileEntry,
    active_name: String,
    active_source: String,
    active_path: Option<String>,
    profiles: Vec<CmykProfileEntry>,
}

fn current_cmyk_payload() -> CmykStatePayload {
    let core = ColorCore::global();
    let (active_name, active_source, active_path) = core.active_cmyk_summary();
    CmykStatePayload {
        active_name,
        active_source,
        active_path,
        profiles: core.list_cmyk_profiles(),
    }
}

/// 初始化或刷新用户个人 CMYK ICC 目录，并返回当前全部可用 CMYK 配置清单。
#[no_mangle]
pub unsafe extern "C" fn miaopic_color_init_user_dir(user_icc_dir: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        if let Some(dir) = opt_path(user_icc_dir, "user_icc_dir")? {
            ColorCore::global().refresh_user_icc_dir(&dir);
        }
        Ok(json_ok(&current_cmyk_payload()))
    })
}

/// 列出全部可用默认 CMYK ICC（内置 CC0-1.0 + 系统只读发现 + 用户个人导入）。
#[no_mangle]
pub extern "C" fn miaopic_color_list_cmyk_profiles() -> MiaoFfiResult {
    ffi_try(|| Ok(json_ok(&current_cmyk_payload())))
}

/// 切换未嵌 ICC 的 CMYK 素材默认兜底 Profile（传空或 `builtin:cgats001-micro` 切回内置 CC0）。
#[no_mangle]
pub unsafe extern "C" fn miaopic_color_set_cmyk_profile(
    profile_id_or_path: *const c_char,
    is_user: bool,
) -> MiaoFfiResult {
    ffi_try(|| {
        let raw = opt_cstr(profile_id_or_path, "profile_id_or_path")?
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let core = ColorCore::global();
        if raw.is_empty() || raw == BUILTIN_CMYK_ID {
            core.set_cmyk_fallback_builtin()
                .map_err(|e| MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, e))?;
        } else {
            let local_path = raw
                .strip_prefix("user:")
                .or_else(|| raw.strip_prefix("system:"))
                .unwrap_or(&raw);
            core.set_cmyk_fallback_path(std::path::Path::new(local_path), is_user)
                .map_err(|e| MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, e))?;
        }
        Ok(json_ok(&current_cmyk_payload()))
    })
}

/// 校验并导入用户本地 `.icc/.icm` 到用户配置目录，自动激活为默认 CMYK 兜底。
#[no_mangle]
pub unsafe extern "C" fn miaopic_color_import_cmyk_icc(
    src_path: *const c_char,
    user_icc_dir: *const c_char,
) -> MiaoFfiResult {
    ffi_try(|| {
        let src = req_path(src_path, "src_path")?;
        let dir = req_path(user_icc_dir, "user_icc_dir")?;
        let core = ColorCore::global();
        let imported = core
            .import_and_activate_user_cmyk_icc(&src, &dir)
            .map_err(|e| MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, e))?;
        let (active_name, active_source, active_path) = core.active_cmyk_summary();
        Ok(json_ok(&CmykImportPayload {
            imported,
            active_name,
            active_source,
            active_path,
            profiles: core.list_cmyk_profiles(),
        }))
    })
}

/// 探测本机显示器 RGB ICC 文件的有效性、描述名、是否标准 sRGB 及是否广色域。
#[no_mangle]
pub unsafe extern "C" fn miaopic_color_probe_icc_info(icc_path: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        let Some(path) = opt_path(icc_path, "icc_path")? else {
            return Ok(json_ok(&DisplayIccInfo {
                valid: false,
                name: String::new(),
                is_identity_srgb: true,
                is_wide_gamut: false,
                path: String::new(),
            }));
        };
        Ok(json_ok(&color_core::probe_display_icc_file(&path)))
    })
}

/// 烘培并零拷贝返回供缩略图网格 `rounded_clip.frag` 使用的 `1089×33` RGBA8 2D Strip LUT。
///
/// 当 `screen_icc_path` 为空、无效或读取失败时，安全返回恒等 LUT（绝不返回空缓冲导致着色器采样异常）。
#[no_mangle]
pub unsafe extern "C" fn miaopic_color_build_grid_lut_strip(
    screen_icc_path: *const c_char,
) -> MiaoFfiImageResult {
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let strip_arc: Arc<[u8]> = opt_path(screen_icc_path, "screen_icc_path")
            .ok()
            .flatten()
            .and_then(|p| {
                let meta = fs::metadata(&p).ok()?;
                if meta.len() == 0 || meta.len() > MAX_DISPLAY_ICC_BYTES {
                    return None;
                }
                let bytes = fs::read(&p).ok()?;
                if ColorCore::is_identity_srgb_icc(&bytes) {
                    return None;
                }
                color_core::build_srgb_to_screen_strip_rgba8(&bytes).ok()
            })
            .unwrap_or_else(color_core::identity_strip_rgba8_arc);

        let rgba_ptr = strip_arc.as_ptr() as *mut u8;
        let rgba_len = strip_arc.len();
        let rgba_arc_ctx = Box::into_raw(Box::new(strip_arc)).cast::<c_void>();
        MiaoFfiImageResult {
            status: MiaoFfiResult::ok(),
            width: LUT_STRIP_WIDTH,
            height: LUT_STRIP_HEIGHT,
            natural_width: LUT_STRIP_WIDTH,
            natural_height: LUT_STRIP_HEIGHT,
            bit_depth: 8,
            from_cache: true,
            premultiplied: false,
            is_cropped: false,
            thumb_bucket: 0,
            thumb_tier: 1,
            upgrade_pending: false,
            color_mode: into_c_string("RGB"),
            cache_path: ptr::null_mut(),
            source_hash: ptr::null_mut(),
            rgba_ptr,
            rgba_len,
            rgba_cap: 0,
            rgba_arc_ctx,
        }
    }));
    inner.unwrap_or_else(|_| {
        MiaoFfiImageResult::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::Unknown,
            "构建屏幕 3D LUT 时发生异常",
        ))
    })
}

/// 精看画布 `33×33×33` RGBA16F GPU 3D LUT 零拷贝返回结构（支持屏幕校准与印刷 CMYK 软打样）。
#[repr(C)]
pub struct MiaoFfiLut3DResult {
    pub status: MiaoFfiResult,
    pub grid_size: u32,
    pub data_ptr: *const u16,
    pub data_len: usize,
    pub arc_ctx: *mut c_void,
}

impl MiaoFfiLut3DResult {
    fn from_error(status: MiaoFfiResult) -> Self {
        Self {
            status,
            grid_size: 0,
            data_ptr: ptr::null(),
            data_len: 0,
            arc_ctx: ptr::null_mut(),
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_u16_arc_free(ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !ctx.is_null() {
            drop(Box::from_raw(ctx.cast::<Arc<[u16]>>()));
        }
    }));
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_ffi_lut3d_result_free(result: MiaoFfiLut3DResult) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        free_ffi_result(result.status);
        if !result.arc_ctx.is_null() {
            drop(Box::from_raw(result.arc_ctx.cast::<Arc<[u16]>>()));
        }
    }));
}

/// 烘培并零拷贝返回供 Lightbox `QRhiTexture::ThreeDimensional` 采样的 `33×33×33` RGBA16F 3D LUT。
///
/// - `screen_icc_path`：当前屏幕 RGB ICC 路径（空表示标准 sRGB 或系统托管）；
/// - `soft_proof_icc_path`：可选印刷软打样 CMYK ICC 路径（空表示关闭软打样）；
/// - `proof_intent`：`0 = Perceptual`, `1 = RelativeColorimetric`；
/// - `output_linear_scrgb`：`true` 输出线性 scRGB（HDR 交换链），`false` 输出显示器校准 RGB（SDR 交换链）。
#[no_mangle]
pub unsafe extern "C" fn miaopic_color_build_canvas_lut_3d(
    screen_icc_path: *const c_char,
    soft_proof_icc_path: *const c_char,
    proof_intent: u8,
    output_linear_scrgb: bool,
) -> MiaoFfiLut3DResult {
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let read_icc = |p_raw: *const c_char, label: &str| -> Result<Option<Vec<u8>>, MiaoFfiResult> {
            let Some(p) = opt_path(p_raw, label)? else {
                return Ok(None);
            };
            let meta = fs::metadata(&p)
                .map_err(|e| MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("无法读取 {label}: {e}")))?;
            if meta.len() == 0 || meta.len() > MAX_DISPLAY_ICC_BYTES {
                return Err(MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{label} 文件为空或超出 16 MB 上限")));
            }
            let bytes = fs::read(&p)
                .map_err(|e| MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("读取 {label} 失败: {e}")))?;
            Ok(Some(bytes))
        };

        let screen_bytes = match read_icc(screen_icc_path, "screen_icc_path") {
            Ok(v) => v,
            Err(err) => return MiaoFfiLut3DResult::from_error(err),
        };
        let proof_bytes = match read_icc(soft_proof_icc_path, "soft_proof_icc_path") {
            Ok(v) => v,
            Err(err) => return MiaoFfiLut3DResult::from_error(err),
        };

        let lut_arc = match color_core::build_canvas_3d_lut_33_rgba16f(
            screen_bytes.as_deref(),
            proof_bytes.as_deref(),
            color_core::rendering_intent_from_u8(proof_intent),
            output_linear_scrgb,
        ) {
            Ok(v) => v,
            Err(msg) => {
                return MiaoFfiLut3DResult::from_error(MiaoFfiResult::err(
                    MiaoFfiErrorCode::InvalidArgs,
                    msg,
                ))
            }
        };

        let data_ptr = lut_arc.as_ptr();
        let data_len = lut_arc.len();
        let arc_ctx = Box::into_raw(Box::new(lut_arc)).cast::<c_void>();
        MiaoFfiLut3DResult {
            status: MiaoFfiResult::ok(),
            grid_size: LUT_GRID_SIZE as u32,
            data_ptr,
            data_len,
            arc_ctx,
        }
    }));
    inner.unwrap_or_else(|_| {
        MiaoFfiLut3DResult::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::Unknown,
            "构建画布 3D LUT 时发生异常",
        ))
    })
}
