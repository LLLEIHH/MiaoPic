//! 33×33×33 GPU 3D LUT 烘培与 2D Strip（1089×33 RGBA8）打包缓存（供缩略图网格防过饱和与软打样）。

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use half::f16;
use moxcms::{
    BarycentricWeightScale, ColorProfile, DataColorSpace, InterpolationMethod, Layout,
    RenderingIntent, TransformOptions,
};
use parking_lot::Mutex;

use crate::media::hdr::math::sanitize_f32_for_f16;

use super::{ColorCore, WorkingSpace};

pub const LUT_GRID_SIZE: usize = 33;
pub const LUT_3D_F16_LEN: usize = LUT_GRID_SIZE * LUT_GRID_SIZE * LUT_GRID_SIZE * 4;
pub const LUT_STRIP_WIDTH: u32 = (LUT_GRID_SIZE * LUT_GRID_SIZE) as u32; // 1089
pub const LUT_STRIP_HEIGHT: u32 = LUT_GRID_SIZE as u32; // 33

fn lut_grid_inputs() -> &'static [f32] {
    static GRID: OnceLock<Vec<f32>> = OnceLock::new();
    GRID.get_or_init(|| {
        let mut v = Vec::with_capacity(LUT_GRID_SIZE * LUT_GRID_SIZE * LUT_GRID_SIZE * 3);
        let denom = (LUT_GRID_SIZE - 1) as f32;
        for b in 0..LUT_GRID_SIZE {
            for g in 0..LUT_GRID_SIZE {
                for r in 0..LUT_GRID_SIZE {
                    v.push(r as f32 / denom);
                    v.push(g as f32 / denom);
                    v.push(b as f32 / denom);
                }
            }
        }
        v
    })
}

type StripCacheMap = HashMap<[u8; 32], Arc<[u8]>>;
type CanvasLutCacheMap = HashMap<[u8; 32], Arc<[u16]>>;

fn strip_cache() -> &'static Mutex<StripCacheMap> {
    static CACHE: OnceLock<Mutex<StripCacheMap>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(8)))
}

fn canvas_lut_cache() -> &'static Mutex<CanvasLutCacheMap> {
    static CACHE: OnceLock<Mutex<CanvasLutCacheMap>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(8)))
}

/// 烘培 `33×33×33` RGBA32F GPU 3D LUT（排列顺序 `b` 最外层、`g` 中层、`r` 最内层）。
///
/// 支持可选的印刷软打样中间 Profile（`工作空间 → [软打样 ICC] → 屏幕 ICC`）。
pub fn build_3d_lut_33_f32(
    src_space: WorkingSpace,
    screen_icc: &[u8],
    soft_proof_icc: Option<&[u8]>,
    proof_intent: RenderingIntent,
) -> Result<Vec<f32>, String> {
    let core = ColorCore::global();
    let src_prof = match src_space {
        WorkingSpace::Srgb8 => core.srgb_profile(),
        WorkingSpace::LinearDisplayP3Fp16 => core.linear_display_p3_profile(),
    };
    let dst_prof = ColorProfile::new_from_slice(screen_icc)
        .map_err(|e| format!("解析屏幕 ICC 失败: {e:?}"))?;
    if dst_prof.color_space != DataColorSpace::Rgb {
        return Err(format!("屏幕 ICC 必须是 RGB 色彩空间，实际为 {:?}", dst_prof.color_space));
    }

    let grid_in = lut_grid_inputs();
    let mut rgb_mid = vec![0.0f32; grid_in.len()];
    let rel_opts = TransformOptions {
        rendering_intent: RenderingIntent::RelativeColorimetric,
        allow_use_cicp_transfer: true,
        prefer_fixed_point: false,
        interpolation_method: InterpolationMethod::Tetrahedral,
        barycentric_weight_scale: BarycentricWeightScale::High,
        allow_extended_range_rgb_xyz: false,
    };

    if let Some(proof_bytes) = soft_proof_icc {
        let proof_prof = ColorProfile::new_from_slice(proof_bytes)
            .map_err(|e| format!("解析软打样 ICC 失败: {e:?}"))?;
        let proof_opts = TransformOptions {
            rendering_intent: proof_intent,
            ..rel_opts
        };
        let proof_layout = match proof_prof.color_space {
            DataColorSpace::Cmyk => Layout::Rgba,
            DataColorSpace::Rgb => Layout::Rgb,
            other => return Err(format!("不支持的软打样色彩空间: {other:?}")),
        };
        let proof_ch = proof_layout.channels();
        let mut proof_buf = vec![0.0f32; LUT_GRID_SIZE * LUT_GRID_SIZE * LUT_GRID_SIZE * proof_ch];
        let t_to_proof = src_prof
            .create_transform_f32(Layout::Rgb, &proof_prof, proof_layout, proof_opts)
            .map_err(|e| {
                format!(
                    "当前软打样 ICC 缺少双向 BToA 查表（如 8KB 精简内置配置），请选择系统印刷 ICC 或导入本地双向 CMYK .icc/.icm（{e:?}）"
                )
            })?;
        t_to_proof
            .transform(grid_in, &mut proof_buf)
            .map_err(|e| format!("执行软打样前段变换失败: {e:?}"))?;

        let t_to_screen = proof_prof
            .create_transform_f32(proof_layout, &dst_prof, Layout::Rgb, rel_opts)
            .map_err(|e| format!("创建软打样屏幕变换失败: {e:?}"))?;
        t_to_screen
            .transform(&proof_buf, &mut rgb_mid)
            .map_err(|e| format!("执行软打样屏幕变换失败: {e:?}"))?;
    } else {
        let t_direct = src_prof
            .create_transform_f32(Layout::Rgb, &dst_prof, Layout::Rgb, rel_opts)
            .map_err(|e| format!("创建屏幕 3D LUT 变换失败: {e:?}"))?;
        t_direct
            .transform(grid_in, &mut rgb_mid)
            .map_err(|e| format!("执行屏幕 3D LUT 变换失败: {e:?}"))?;
    }

    let mut rgba_out = Vec::with_capacity(LUT_GRID_SIZE * LUT_GRID_SIZE * LUT_GRID_SIZE * 4);
    for chunk in rgb_mid.chunks_exact(3) {
        rgba_out.extend_from_slice(&[
            chunk[0].clamp(0.0, 1.0),
            chunk[1].clamp(0.0, 1.0),
            chunk[2].clamp(0.0, 1.0),
            1.0,
        ]);
    }
    Ok(rgba_out)
}

/// 烘培并缓存供 QML `ShaderEffect` 采样的 `1089×33` RGBA8 2D Strip LUT（`WorkingSpace::Srgb8 → screen_icc`）。
///
/// 布局：像素 `(x = b * 33 + r, y = g)`；着色器中每个 `b` 切片在 X 轴内严守半纹素边界，零跨片渗色。
pub fn build_srgb_to_screen_strip_rgba8(screen_icc: &[u8]) -> Result<Arc<[u8]>, String> {
    let key = *blake3::hash(screen_icc).as_bytes();
    if let Some(hit) = strip_cache().lock().get(&key) {
        return Ok(Arc::clone(hit));
    }

    let lut_f32 = build_3d_lut_33_f32(
        WorkingSpace::Srgb8,
        screen_icc,
        None,
        RenderingIntent::RelativeColorimetric,
    )?;

    let w = LUT_STRIP_WIDTH as usize;
    let h = LUT_STRIP_HEIGHT as usize;
    let mut strip = vec![0u8; w * h * 4];
    for b in 0..LUT_GRID_SIZE {
        for g in 0..LUT_GRID_SIZE {
            for r in 0..LUT_GRID_SIZE {
                let src_idx = ((b * LUT_GRID_SIZE + g) * LUT_GRID_SIZE + r) * 4;
                let dst_idx = (g * w + b * LUT_GRID_SIZE + r) * 4;
                strip[dst_idx] = (lut_f32[src_idx] * 255.0).round().clamp(0.0, 255.0) as u8;
                strip[dst_idx + 1] = (lut_f32[src_idx + 1] * 255.0).round().clamp(0.0, 255.0) as u8;
                strip[dst_idx + 2] = (lut_f32[src_idx + 2] * 255.0).round().clamp(0.0, 255.0) as u8;
                strip[dst_idx + 3] = 255;
            }
        }
    }

    let arc: Arc<[u8]> = Arc::from(strip.into_boxed_slice());
    let mut guard = strip_cache().lock();
    if guard.len() >= 16 {
        guard.clear();
    }
    guard.insert(key, Arc::clone(&arc));
    Ok(arc)
}

/// 生成恒等 `1089×33` RGBA8 2D Strip LUT（缓存 `Arc<[u8]>` 供 FFI 零拷贝复用）。
pub fn identity_strip_rgba8_arc() -> Arc<[u8]> {
    static IDENT: OnceLock<Arc<[u8]>> = OnceLock::new();
    Arc::clone(IDENT.get_or_init(|| Arc::from(identity_strip_rgba8().into_boxed_slice())))
}

/// 生成恒等 `1089×33` RGBA8 2D Strip LUT（用于安全占位或测试对照）。
pub fn identity_strip_rgba8() -> Vec<u8> {
    let w = LUT_STRIP_WIDTH as usize;
    let h = LUT_STRIP_HEIGHT as usize;
    let mut strip = vec![0u8; w * h * 4];
    for b in 0..LUT_GRID_SIZE {
        for g in 0..LUT_GRID_SIZE {
            for r in 0..LUT_GRID_SIZE {
                let dst_idx = (g * w + b * LUT_GRID_SIZE + r) * 4;
                strip[dst_idx] = ((r * 255 + 16) / 32) as u8;
                strip[dst_idx + 1] = ((g * 255 + 16) / 32) as u8;
                strip[dst_idx + 2] = ((b * 255 + 16) / 32) as u8;
                strip[dst_idx + 3] = 255;
            }
        }
    }
    strip
}

/// 烘培并缓存供 Lightbox `QRhiTexture::ThreeDimensional`（`33×33×33 RGBA16F`）采样的精看 3D LUT。
///
/// - 输入域采用 **Display P3（带 sRGB 感知整形曲线）**，与 `hdr_image.frag` 采样前的 `linearToSrgb(clamp(p3_lin, 0, 1))`
///   严密匹配，彻底消除线性 3D LUT 在暗部 0..50/255 区间仅占 1 格的精度断层；
/// - `soft_proof_icc` 为 `Some` 时串联 `Display P3 → [CMYK 软打样 ICC] → 目标输出空间`；
/// - `output_linear_scrgb == true` 时输出未截断的线性 Rec.709 scRGB（支持 HDR 交换链保留广色域负值）；
///   否则输出到目标显示器 ICC（未提供时输出标准 sRGB）。
pub fn build_canvas_3d_lut_33_rgba16f(
    screen_icc: Option<&[u8]>,
    soft_proof_icc: Option<&[u8]>,
    proof_intent: RenderingIntent,
    output_linear_scrgb: bool,
) -> Result<Arc<[u16]>, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&[u8::from(output_linear_scrgb), proof_intent as u8]);
    if let Some(s) = screen_icc {
        hasher.update(&(s.len() as u64).to_le_bytes());
        hasher.update(s);
    } else {
        hasher.update(&0u64.to_le_bytes());
    }
    if let Some(p) = soft_proof_icc {
        hasher.update(&(p.len() as u64).to_le_bytes());
        hasher.update(p);
    } else {
        hasher.update(&0u64.to_le_bytes());
    }
    let key = *hasher.finalize().as_bytes();
    if let Some(hit) = canvas_lut_cache().lock().get(&key) {
        return Ok(Arc::clone(hit));
    }

    let core = ColorCore::global();
    let src_prof = core.display_p3_profile();
    let owned_screen: Option<ColorProfile> = if output_linear_scrgb {
        None
    } else if let Some(bytes) = screen_icc.filter(|b| !b.is_empty()) {
        let p = ColorProfile::new_from_slice(bytes)
            .map_err(|e| format!("解析屏幕 ICC 失败: {e:?}"))?;
        if p.color_space != DataColorSpace::Rgb {
            return Err(format!("屏幕 ICC 必须是 RGB 色彩空间，实际为 {:?}", p.color_space));
        }
        Some(p)
    } else {
        None
    };
    let dst_prof = if output_linear_scrgb {
        core.linear_srgb_profile()
    } else {
        owned_screen.as_ref().unwrap_or_else(|| core.srgb_profile())
    };

    let grid_in = lut_grid_inputs();
    let mut rgb_out = vec![0.0f32; grid_in.len()];
    let dst_opts = TransformOptions {
        rendering_intent: RenderingIntent::RelativeColorimetric,
        allow_use_cicp_transfer: true,
        prefer_fixed_point: false,
        interpolation_method: InterpolationMethod::Tetrahedral,
        barycentric_weight_scale: BarycentricWeightScale::High,
        allow_extended_range_rgb_xyz: output_linear_scrgb,
    };

    if let Some(proof_bytes) = soft_proof_icc {
        let proof_prof = ColorProfile::new_from_slice(proof_bytes)
            .map_err(|e| format!("解析软打样 ICC 失败: {e:?}"))?;
        let proof_opts = TransformOptions {
            rendering_intent: proof_intent,
            allow_extended_range_rgb_xyz: false,
            ..dst_opts
        };
        let proof_layout = match proof_prof.color_space {
            DataColorSpace::Cmyk => Layout::Rgba,
            DataColorSpace::Rgb => Layout::Rgb,
            other => return Err(format!("不支持的软打样色彩空间: {other:?}")),
        };
        let mut proof_buf =
            vec![0.0f32; LUT_GRID_SIZE * LUT_GRID_SIZE * LUT_GRID_SIZE * proof_layout.channels()];
        let t_to_proof = src_prof
            .create_transform_f32(Layout::Rgb, &proof_prof, proof_layout, proof_opts)
            .map_err(|e| {
                format!(
                    "当前软打样 ICC 缺少双向 BToA 查表（如 8KB 精简内置配置），请在「色彩管理」选择本机印刷 ICC 或导入双向 CMYK .icc/.icm（{e:?}）"
                )
            })?;
        t_to_proof
            .transform(grid_in, &mut proof_buf)
            .map_err(|e| format!("执行软打样前段变换失败: {e:?}"))?;
        let t_to_dst = proof_prof
            .create_transform_f32(proof_layout, dst_prof, Layout::Rgb, dst_opts)
            .map_err(|e| format!("创建软打样输出变换失败: {e:?}"))?;
        t_to_dst
            .transform(&proof_buf, &mut rgb_out)
            .map_err(|e| format!("执行软打样输出变换失败: {e:?}"))?;
    } else {
        let t_direct = src_prof
            .create_transform_f32(Layout::Rgb, dst_prof, Layout::Rgb, dst_opts)
            .map_err(|e| format!("创建画布 3D LUT 变换失败: {e:?}"))?;
        t_direct
            .transform(grid_in, &mut rgb_out)
            .map_err(|e| format!("执行画布 3D LUT 变换失败: {e:?}"))?;
    }

    let one_f16 = f16::from_f32(1.0).to_bits();
    let mut lut_f16 = Vec::with_capacity(LUT_3D_F16_LEN);
    for chunk in rgb_out.chunks_exact(3) {
        let map_c = |v: f32| {
            let s = if output_linear_scrgb {
                sanitize_f32_for_f16(v)
            } else {
                v.clamp(0.0, 1.0)
            };
            f16::from_f32(s).to_bits()
        };
        lut_f16.push(map_c(chunk[0]));
        lut_f16.push(map_c(chunk[1]));
        lut_f16.push(map_c(chunk[2]));
        lut_f16.push(one_f16);
    }

    let arc: Arc<[u16]> = Arc::from(lut_f16.into_boxed_slice());
    let mut guard = canvas_lut_cache().lock();
    if guard.len() >= 16 {
        guard.clear();
    }
    guard.insert(key, Arc::clone(&arc));
    Ok(arc)
}

/// 生成恒等 `33×33×33` RGBA16F 3D LUT（安全占位与单测对照）。
pub fn identity_3d_lut_rgba16f_arc() -> Arc<[u16]> {
    static IDENT: OnceLock<Arc<[u16]>> = OnceLock::new();
    Arc::clone(IDENT.get_or_init(|| {
        let denom = (LUT_GRID_SIZE - 1) as f32;
        let one_f16 = f16::from_f32(1.0).to_bits();
        let mut out = Vec::with_capacity(LUT_3D_F16_LEN);
        for b in 0..LUT_GRID_SIZE {
            let bf = f16::from_f32(b as f32 / denom).to_bits();
            for g in 0..LUT_GRID_SIZE {
                let gf = f16::from_f32(g as f32 / denom).to_bits();
                for r in 0..LUT_GRID_SIZE {
                    out.push(f16::from_f32(r as f32 / denom).to_bits());
                    out.push(gf);
                    out.push(bf);
                    out.push(one_f16);
                }
            }
        }
        Arc::from(out.into_boxed_slice())
    }))
}
