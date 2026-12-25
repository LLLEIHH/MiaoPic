//! HDR 色彩数学与色调映射（统一归一化至线性 scRGB `RGBA16F`：`1.0` = 203 nits，保留广色域负值）。

use std::sync::OnceLock;

use half::f16;
use rayon::prelude::*;

pub const SDR_REF_WHITE_NITS: f32 = 203.0;
pub const PQ_MAX_NITS: f32 = 10_000.0;

// SMPTE ST 2084 (PQ) 常量
const PQ_M1: f32 = 2610.0 / 16384.0;
const PQ_M2: f32 = (2523.0 / 4096.0) * 128.0;
const PQ_C1: f32 = 3424.0 / 4096.0;
const PQ_C2: f32 = (2413.0 / 4096.0) * 32.0;
const PQ_C3: f32 = (2392.0 / 4096.0) * 32.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorPrimaries {
    #[default]
    Bt709,
    Bt2020,
    DisplayP3,
    AcesCg,
    Aces2065,
    Unknown(u8),
}

impl ColorPrimaries {
    pub fn from_cicp(code: u8) -> Self {
        match code {
            1 => Self::Bt709,
            9 => Self::Bt2020,
            11 | 12 => Self::DisplayP3,
            other => Self::Unknown(other),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bt709 => "Rec.709",
            Self::Bt2020 => "BT.2020",
            Self::DisplayP3 => "Display P3",
            Self::AcesCg => "ACEScg",
            Self::Aces2065 => "ACES2065-1",
            Self::Unknown(_) => "Wide RGB",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransferFunction {
    #[default]
    Srgb,
    Linear,
    Pq,
    Hlg,
    Unknown(u8),
}

impl TransferFunction {
    pub fn from_cicp(code: u8) -> Self {
        match code {
            1 | 6 | 13 | 14 | 15 => Self::Srgb,
            8 => Self::Linear,
            16 => Self::Pq,
            18 => Self::Hlg,
            other => Self::Unknown(other),
        }
    }

    pub fn is_hdr(self) -> bool {
        matches!(self, Self::Pq | Self::Hlg | Self::Linear)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Srgb => "sRGB",
            Self::Linear => "Linear",
            Self::Pq => "PQ",
            Self::Hlg => "HLG",
            Self::Unknown(_) => "Custom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cicp {
    pub primaries: ColorPrimaries,
    pub transfer: TransferFunction,
    pub matrix_coeffs: u8,
    pub full_range: bool,
}

impl Cicp {
    pub fn from_raw(primaries: u8, transfer: u8, matrix_coeffs: u8, full_range: bool) -> Self {
        Self {
            primaries: ColorPrimaries::from_cicp(primaries),
            transfer: TransferFunction::from_cicp(transfer),
            matrix_coeffs,
            full_range,
        }
    }

    pub fn is_hdr(self) -> bool {
        self.transfer.is_hdr()
    }

    pub fn profile_label(self) -> String {
        format!("{} {}", self.primaries.label(), self.transfer.label())
    }
}

pub type Mat3 = [[f32; 3]; 3];

pub const MAT3_IDENTITY: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

pub const MAT3_BT2020_TO_REC709: Mat3 = [
    [1.660_491, -0.587_641_1, -0.072_849_86],
    [-0.124_550_48, 1.132_899_9, -0.008_349_42],
    [-0.018_150_76, -0.100_578_9, 1.118_729_7],
];

pub const MAT3_P3_TO_REC709: Mat3 = [
    [1.224_940_2, -0.224_940_2, 0.0],
    [-0.042_056_95, 1.042_057, 0.0],
    [-0.019_637_55, -0.078_636_04, 1.098_273_6],
];

pub const MAT3_REC709_TO_P3: Mat3 = [
    [0.822_461_97, 0.177_538_03, 0.0],
    [0.033_194_2, 0.966_805_8, 0.0],
    [0.017_082_63, 0.072_397_44, 0.910_519_93],
];

pub const MAT3_ACESCG_TO_REC709: Mat3 = [
    [1.705_051, -0.621_792_1, -0.083_258_87],
    [-0.130_256_4, 1.140_804_8, -0.010_548_32],
    [-0.024_003_36, -0.128_968_97, 1.152_972_3],
];

pub const MAT3_ACES2065_TO_REC709: Mat3 = [
    [2.521_686, -1.134_131, -0.387_555_18],
    [-0.276_479_9, 1.372_719, -0.096_239_17],
    [-0.015_378_06, -0.152_975_34, 1.168_353_4],
];

pub fn primaries_to_rec709_matrix(primaries: ColorPrimaries) -> Mat3 {
    match primaries {
        ColorPrimaries::Bt709 | ColorPrimaries::Unknown(_) => MAT3_IDENTITY,
        ColorPrimaries::Bt2020 => MAT3_BT2020_TO_REC709,
        ColorPrimaries::DisplayP3 => MAT3_P3_TO_REC709,
        ColorPrimaries::AcesCg => MAT3_ACESCG_TO_REC709,
        ColorPrimaries::Aces2065 => MAT3_ACES2065_TO_REC709,
    }
}

#[inline]
pub fn mul_mat3(m: &Mat3, rgb: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * rgb[0] + m[0][1] * rgb[1] + m[0][2] * rgb[2],
        m[1][0] * rgb[0] + m[1][1] * rgb[1] + m[1][2] * rgb[2],
        m[2][0] * rgb[0] + m[2][1] * rgb[1] + m[2][2] * rgb[2],
    ]
}

fn mat3_mul_mat3(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut out = [[0.0f32; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            out[r][c] = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
        }
    }
    out
}

fn invert_mat3(m: &Mat3) -> Option<Mat3> {
    let (a, b, c) = (m[0][0] as f64, m[0][1] as f64, m[0][2] as f64);
    let (d, e, f) = (m[1][0] as f64, m[1][1] as f64, m[1][2] as f64);
    let (g, h, i) = (m[2][0] as f64, m[2][1] as f64, m[2][2] as f64);
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det.abs() < 1e-10 {
        return None;
    }
    let inv = 1.0 / det;
    Some([
        [((e * i - f * h) * inv) as f32, ((c * h - b * i) * inv) as f32, ((b * f - c * e) * inv) as f32],
        [((f * g - d * i) * inv) as f32, ((a * i - c * g) * inv) as f32, ((c * d - a * f) * inv) as f32],
        [((d * h - e * g) * inv) as f32, ((b * g - a * h) * inv) as f32, ((a * e - b * d) * inv) as f32],
    ])
}

/// 由 CIE xy 色度坐标 `[rx, ry, gx, gy, bx, by, wx, wy]` 构造到 Rec.709(D65) 线性 RGB 的 3×3 矩阵。
///
/// 严格校验有限性、非奇异原色三角形、白点锥体响应正性及最终矩阵数值界，抵御畸形 EXR 头导致的 NaN/Inf/巨幅增益爆炸；
/// 同时完整兼容 ACES2065-1 (AP0, `by = -0.077`) 与 ProPhoto RGB (`by = 0.0001`) 等虚原色空间。
pub fn chromaticities_to_rec709_matrix(c: [f32; 8]) -> Mat3 {
    if !c.iter().all(|v| v.is_finite() && v.abs() <= 2.0) {
        return MAT3_IDENTITY;
    }
    let [rx, ry, gx, gy, bx, by, wx, wy] = c;
    if [ry, gy, by].iter().any(|v| v.abs() < 1e-5) || !(1e-4..=1.0).contains(&wy) {
        return MAT3_IDENTITY;
    }
    // 校验原色三角形非退化（共线或面积接近 0 时拒绝）
    let tri_area2 = (gx - rx) * (by - ry) - (bx - rx) * (gy - ry);
    if !tri_area2.is_finite() || tri_area2.abs() < 1e-4 {
        return MAT3_IDENTITY;
    }
    const REC709: [f32; 8] = [0.64, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290];
    if c.iter().zip(REC709).all(|(a, b)| (a - b).abs() < 0.003) {
        return MAT3_IDENTITY;
    }

    let (xr, zr) = (rx / ry, (1.0 - rx - ry) / ry);
    let (xg, zg) = (gx / gy, (1.0 - gx - gy) / gy);
    let (xb, zb) = (bx / by, (1.0 - bx - by) / by);
    let prim_mat: Mat3 = [[xr, xg, xb], [1.0, 1.0, 1.0], [zr, zg, zb]];
    let prim_det = (xr as f64) * ((zb as f64) - (zg as f64))
        - (xg as f64) * ((zb as f64) - (zr as f64))
        + (xb as f64) * ((zg as f64) - (zr as f64));
    if !prim_det.is_finite() || prim_det.abs() < 1e-6 {
        return MAT3_IDENTITY;
    }
    let Some(inv_prim) = invert_mat3(&prim_mat) else {
        return MAT3_IDENTITY;
    };

    let src_white = [wx / wy, 1.0, (1.0 - wx - wy) / wy];
    let s = mul_mat3(&inv_prim, src_white);
    // 每个原色的 XYZ 总辐射量 s[i] / y_i 必须为严格正有限值（既兼容 ACES AP0 的负 by+负 s_b，又拦截反向/退化原色）
    let ys = [ry, gy, by];
    if s.iter()
        .zip(ys)
        .any(|(&si, yi)| !si.is_finite() || !(si / yi).is_finite() || (si / yi) <= 1e-5)
    {
        return MAT3_IDENTITY;
    }
    let rgb_to_xyz: Mat3 = [[xr * s[0], xg * s[1], xb * s[2]], s, [zr * s[0], zg * s[1], zb * s[2]]];

    const BRADFORD: Mat3 = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    const BRADFORD_INV: Mat3 = [
        [0.986_992_9, -0.147_054_3, 0.159_962_7],
        [0.432_305_3, 0.518_360_3, 0.049_291_2],
        [-0.008_528_7, 0.040_042_8, 0.968_486_7],
    ];
    const D65_WHITE: [f32; 3] = [0.950_47, 1.0, 1.088_83];
    const XYZ_TO_REC709: Mat3 = [
        [3.240_454_2, -1.537_138_5, -0.498_531_4],
        [-0.969_266, 1.876_010_8, 0.041_556],
        [0.055_643_4, -0.204_025_9, 1.057_225_2],
    ];

    let src_cone = mul_mat3(&BRADFORD, src_white);
    if src_cone.iter().any(|&v| !v.is_finite() || v <= 1e-4) {
        return MAT3_IDENTITY;
    }
    let dst_cone = mul_mat3(&BRADFORD, D65_WHITE);
    let scale_mat: Mat3 = [
        [dst_cone[0] / src_cone[0], 0.0, 0.0],
        [0.0, dst_cone[1] / src_cone[1], 0.0],
        [0.0, 0.0, dst_cone[2] / src_cone[2]],
    ];
    let adapt = mat3_mul_mat3(&BRADFORD_INV, &mat3_mul_mat3(&scale_mat, &BRADFORD));
    let out = mat3_mul_mat3(&XYZ_TO_REC709, &mat3_mul_mat3(&adapt, &rgb_to_xyz));
    if out.iter().flatten().any(|&v| !v.is_finite() || v.abs() > 1e4) {
        return MAT3_IDENTITY;
    }
    out
}

#[inline]
pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// sRGB 精确线性→非线性 EOTF（用于构建 4096 项查找表与精度基准回归）。
#[inline]
pub fn linear_to_srgb_exact(v: f32) -> f32 {
    let c = v.clamp(0.0, 1.0);
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

fn linear_to_srgb_lut() -> &'static [f32; 4097] {
    static LUT: OnceLock<Box<[f32; 4097]>> = OnceLock::new();
    LUT.get_or_init(|| {
        let v: Vec<f32> = (0..=4096)
            .map(|i| linear_to_srgb_exact(i as f32 / 4096.0))
            .collect();
        v.into_boxed_slice().try_into().expect("4097 entries")
    })
}

/// 高性能 sRGB 线性→非线性 EOTF：暗部 `<= 0.0031308` 精确线性直算，其余走 4096 项分段线性 LUT（最大误差 `< 2e-5`，全 256 级 8-bit 零偏差）。
#[inline]
pub fn linear_to_srgb(v: f32) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    if v >= 1.0 {
        return 1.0;
    }
    if v <= 0.003_130_8 {
        return v * 12.92;
    }
    let lut = linear_to_srgb_lut();
    let scaled = v * 4096.0;
    let idx = (scaled as usize).min(4095);
    let frac = scaled - idx as f32;
    let a = lut[idx];
    a + (lut[idx + 1] - a) * frac
}

/// SMPTE ST 2084 PQ EOTF：归一化信号 `V ∈ [0, 1]` → 线性 scRGB（`1.0` = 203 nits）。
#[inline]
pub fn pq_eotf_to_scrgb(v: f32) -> f32 {
    let vp = v.clamp(0.0, 1.0).powf(1.0 / PQ_M2);
    let num = (vp - PQ_C1).max(0.0);
    let den = (PQ_C2 - PQ_C3 * vp).max(1e-7);
    (num / den).powf(1.0 / PQ_M1) * (PQ_MAX_NITS / SDR_REF_WHITE_NITS)
}

/// SMPTE ST 2084 逆 EOTF（OETF）：绝对亮度（nits）→ PQ 信号 `[0, 1]`。
#[inline]
pub fn nits_to_pq(nits: f32) -> f32 {
    let ym = (nits / PQ_MAX_NITS).clamp(0.0, 1.0).powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * ym) / (1.0 + PQ_C3 * ym)).powf(PQ_M2)
}

/// ARIB STD-B67 HLG 逆 OETF + 系统 OOTF（`γ = 1.2`，峰值 1000 nits → scRGB）。
#[inline]
pub fn hlg_rgb_to_scrgb(rgb: [f32; 3], primaries: ColorPrimaries) -> [f32; 3] {
    let inv_oetf = |e: f32| {
        const A: f32 = 0.178_832_77;
        const B: f32 = 1.0 - 4.0 * A;
        const C: f32 = 0.559_910_7;
        let v = e.clamp(0.0, 1.0);
        if v <= 0.5 { (v * v) / 3.0 } else { (((v - C) / A).exp() + B) / 12.0 }
    };
    let (r, g, b) = (inv_oetf(rgb[0]), inv_oetf(rgb[1]), inv_oetf(rgb[2]));
    let ys = match primaries {
        ColorPrimaries::Bt2020 => 0.2627 * r + 0.6780 * g + 0.0593 * b,
        ColorPrimaries::DisplayP3 => 0.228_975 * r + 0.691_739 * g + 0.079_287 * b,
        _ => 0.2126 * r + 0.7152 * g + 0.0722 * b,
    };
    let gain = if ys > 1e-6 { ys.powf(0.2) } else { 0.0 } * (1000.0 / SDR_REF_WHITE_NITS);
    [r * gain, g * gain, b * gain]
}

/// 按 CICP 传输函数将归一化 RGB 线性化为 scRGB。
#[inline]
pub(crate) fn linearize_transfer(rgb: [f32; 3], tf: TransferFunction, primaries: ColorPrimaries) -> [f32; 3] {
    match tf {
        TransferFunction::Pq => [pq_eotf_to_scrgb(rgb[0]), pq_eotf_to_scrgb(rgb[1]), pq_eotf_to_scrgb(rgb[2])],
        TransferFunction::Hlg => hlg_rgb_to_scrgb(rgb, primaries),
        TransferFunction::Linear => rgb,
        TransferFunction::Srgb | TransferFunction::Unknown(_) => {
            [srgb_to_linear(rgb[0]), srgb_to_linear(rgb[1]), srgb_to_linear(rgb[2])]
        }
    }
}

/// 清理 `NaN` / `±Inf` 并限制到 half 浮点安全范围（保留负值以承载广色域）。
#[inline]
pub fn sanitize_f32_for_f16(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-65_000.0, 65_000.0) } else { 0.0 }
}

#[inline]
pub(crate) fn write_f16_rgba(dst: &mut [u16], rgb: [f32; 3], alpha: f32) {
    dst[0] = f16::from_f32(sanitize_f32_for_f16(rgb[0])).to_bits();
    dst[1] = f16::from_f32(sanitize_f32_for_f16(rgb[1])).to_bits();
    dst[2] = f16::from_f32(sanitize_f32_for_f16(rgb[2])).to_bits();
    let a = if alpha.is_finite() { alpha.clamp(0.0, 1.0) } else { 1.0 };
    dst[3] = f16::from_f32(a).to_bits();
}

#[inline]
pub(crate) fn write_f16_rgb_opaque(dst: &mut [u16], rgb: [f32; 3], one_f16: u16) {
    dst[0] = f16::from_f32(sanitize_f32_for_f16(rgb[0])).to_bits();
    dst[1] = f16::from_f32(sanitize_f32_for_f16(rgb[1])).to_bits();
    dst[2] = f16::from_f32(sanitize_f32_for_f16(rgb[2])).to_bits();
    dst[3] = one_f16;
}

pub fn srgb_u8_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| std::array::from_fn(|i| srgb_to_linear(i as f32 / 255.0)))
}

pub fn srgb_u8_to_f16_bits_lut() -> &'static [u16; 256] {
    static LUT: OnceLock<[u16; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let lin = srgb_u8_to_linear_lut();
        std::array::from_fn(|i| f16::from_f32(lin[i]).to_bits())
    })
}

pub fn u8_to_f16_bits_lut() -> &'static [u16; 256] {
    static LUT: OnceLock<[u16; 256]> = OnceLock::new();
    LUT.get_or_init(|| std::array::from_fn(|i| f16::from_f32(i as f32 / 255.0).to_bits()))
}

pub fn pq_u16_to_scrgb_lut() -> &'static [f32; 65536] {
    static LUT: OnceLock<Box<[f32; 65536]>> = OnceLock::new();
    LUT.get_or_init(|| {
        let v: Vec<f32> = (0..65536).map(|i| pq_eotf_to_scrgb(i as f32 / 65535.0)).collect();
        v.into_boxed_slice().try_into().expect("65536 entries")
    })
}

/// 将线性 scRGB `f32` RGBA 打包为 `RGBA16F`（大图自动 Rayon 多核并行）。
pub fn pack_rgba16f(rgba_f32: &[f32]) -> Vec<u16> {
    let pixel_count = rgba_f32.len() / 4;
    let mut out = vec![0u16; pixel_count * 4];
    let pack = |(dst, chunk): (&mut [u16], &[f32])| write_f16_rgba(dst, [chunk[0], chunk[1], chunk[2]], chunk[3]);
    if pixel_count >= 65_536 {
        out.par_chunks_exact_mut(4).zip(rgba_f32.par_chunks_exact(4)).for_each(pack);
    } else {
        out.chunks_exact_mut(4).zip(rgba_f32.chunks_exact(4)).for_each(pack);
    }
    out
}

pub const LUMA_REC709: [f32; 3] = [0.2126, 0.7152, 0.0722];
pub const LUMA_DISPLAY_P3: [f32; 3] = [0.228_975, 0.691_739, 0.079_287];

/// 按指定色域亮度权重执行软色域压缩。
#[inline]
pub fn soft_gamut_compress_luma(rgb: [f32; 3], luma: [f32; 3]) -> [f32; 3] {
    let min_c = rgb[0].min(rgb[1]).min(rgb[2]);
    if min_c >= 0.0 {
        return rgb;
    }
    let lum = (luma[0] * rgb[0] + luma[1] * rgb[1] + luma[2] * rgb[2]).max(0.0);
    let denom = lum - min_c;
    if denom <= 1e-6 {
        return [rgb[0].max(0.0), rgb[1].max(0.0), rgb[2].max(0.0)];
    }
    let t = (lum / denom).clamp(0.0, 1.0);
    let inv_t = 1.0 - t;
    [
        (lum * inv_t + rgb[0] * t).max(0.0),
        (lum * inv_t + rgb[1] * t).max(0.0),
        (lum * inv_t + rgb[2] * t).max(0.0),
    ]
}

/// 软色域压缩（与 GPU `hdr_image.frag::softGamutCompress` 像素级一致，Rec.709 亮度权重）。
#[inline]
pub fn soft_gamut_compress(rgb: [f32; 3]) -> [f32; 3] {
    soft_gamut_compress_luma(rgb, LUMA_REC709)
}

/// AgX 色调映射（Troy Sobotka inset + 6 阶多项式 + outset，适用场景线性 HDR）。
#[inline]
pub fn tone_map_agx(rgb: [f32; 3]) -> [f32; 3] {
    const AGX_INSET: Mat3 = [
        [0.842_479_05, 0.078_433_6, 0.079_223_75],
        [0.042_328_24, 0.878_468_63, 0.079_166_13],
        [0.042_375_65, 0.078_433_6, 0.879_142_94],
    ];
    const AGX_OUTSET: Mat3 = [
        [1.196_879, -0.098_020_88, -0.099_029_75],
        [-0.052_896_85, 1.151_903_1, -0.098_961_18],
        [-0.052_971_64, -0.098_043_45, 1.151_073_7],
    ];
    const MIN_EV: f32 = -12.473_93;
    const MAX_EV: f32 = 4.026_069;

    let inset = mul_mat3(&AGX_INSET, soft_gamut_compress(rgb));
    let curved = std::array::from_fn(|i| {
        let x = (inset[i].max(1e-10).log2().clamp(MIN_EV, MAX_EV) - MIN_EV) / (MAX_EV - MIN_EV);
        let (x2, x4) = (x * x, x * x * x * x);
        (15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.002_32)
            .clamp(0.0, 1.0)
    });
    let outset = mul_mat3(&AGX_OUTSET, curved);
    [
        outset[0].clamp(0.0, 1.0).powf(2.2),
        outset[1].clamp(0.0, 1.0).powf(2.2),
        outset[2].clamp(0.0, 1.0).powf(2.2),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bt2390Params {
    pub max_lum_pq: f32,
    pub max_lum_norm: f32,
    pub ks: f32,
    pub headroom: f32,
}

impl Bt2390Params {
    #[inline]
    pub fn new(peak_nits: f32, headroom: f32) -> Self {
        let h = if headroom.is_finite() {
            headroom.clamp(1.0, (PQ_MAX_NITS - 1.0) / SDR_REF_WHITE_NITS)
        } else {
            1.0
        };
        let target_nits = (SDR_REF_WHITE_NITS * h).clamp(SDR_REF_WHITE_NITS, PQ_MAX_NITS - 1.0);
        let min_peak = (target_nits + 1.0).min(PQ_MAX_NITS);
        let src_peak = if peak_nits.is_finite() { peak_nits.clamp(min_peak, PQ_MAX_NITS) } else { min_peak };
        let max_lum_pq = nits_to_pq(src_peak).max(1e-5);
        let max_lum_norm = (nits_to_pq(target_nits) / max_lum_pq).clamp(0.0, 1.0);
        let ks = (1.5 * max_lum_norm - 0.5).clamp(0.0, max_lum_norm);
        Self { max_lum_pq, max_lum_norm, ks, headroom: h }
    }
}

/// 按指定色域亮度权重执行 ITU-R BT.2390 EETF 色调映射（支持 Rec.709 / Display P3）。
#[inline]
pub fn tone_map_bt2390_with_luma(rgb: [f32; 3], p: &Bt2390Params, luma: [f32; 3]) -> [f32; 3] {
    let c = soft_gamut_compress_luma(rgb, luma);
    let lum = luma[0] * c[0] + luma[1] * c[1] + luma[2] * c[2];
    if lum <= 1e-6 {
        return [0.0; 3];
    }
    let e1_norm = (nits_to_pq(lum * SDR_REF_WHITE_NITS) / p.max_lum_pq).clamp(0.0, 1.0);
    let e2_norm = if e1_norm <= p.ks {
        e1_norm
    } else if (1.0 - p.ks) > 1e-5 {
        let t = ((e1_norm - p.ks) / (1.0 - p.ks)).clamp(0.0, 1.0);
        let (t2, t3) = (t * t, t * t * t);
        (2.0 * t3 - 3.0 * t2 + 1.0) * p.ks
            + (t3 - 2.0 * t2 + t) * (1.0 - p.ks)
            + (-2.0 * t3 + 3.0 * t2) * p.max_lum_norm
    } else {
        p.max_lum_norm
    };
    let scale = pq_eotf_to_scrgb(e2_norm * p.max_lum_pq) / lum;
    [
        (c[0] * scale).clamp(0.0, p.headroom),
        (c[1] * scale).clamp(0.0, p.headroom),
        (c[2] * scale).clamp(0.0, p.headroom),
    ]
}

/// ITU-R BT.2390 EETF 色调映射（与 GPU `hdr_image.frag::toneMapBt2390` 像素级一致）。
#[inline]
pub fn tone_map_bt2390_with_params(rgb: [f32; 3], p: &Bt2390Params) -> [f32; 3] {
    tone_map_bt2390_with_luma(rgb, p, LUMA_REC709)
}

#[inline]
pub fn tone_map_bt2390(rgb: [f32; 3], max_nits: f32) -> [f32; 3] {
    tone_map_bt2390_with_params(rgb, &Bt2390Params::new(max_nits, 1.0))
}

/// ACES Filmic 色调映射（Narkowicz 拟合）。
#[inline]
pub fn tone_map_aces(rgb: [f32; 3]) -> [f32; 3] {
    let ch = |x: f32| {
        let v = x * 0.6;
        ((v * (2.51 * v + 0.03)) / (v * (2.43 * v + 0.59) + 0.14)).clamp(0.0, 1.0)
    };
    let c = soft_gamut_compress(rgb);
    [ch(c[0]), ch(c[1]), ch(c[2])]
}

/// 性能档快速 Reinhard 色调映射。
#[inline]
pub fn tone_map_reinhard_fast(rgb: [f32; 3]) -> [f32; 3] {
    let ch = |x: f32| {
        let v = x.max(0.0);
        v / (1.0 + v)
    };
    [ch(rgb[0]), ch(rgb[1]), ch(rgb[2])]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_to_srgb_lut_matches_exact_within_1e4_and_exact_8bit_parity() {
        let mut max_err = 0.0f32;
        for i in 0..=100_000 {
            let x = i as f32 / 100_000.0;
            let approx = linear_to_srgb(x);
            let exact = linear_to_srgb_exact(x);
            let err = (approx - exact).abs();
            if err > max_err {
                max_err = err;
            }
        }
        assert!(
            max_err <= 1e-4,
            "4096 项 linear_to_srgb LUT 最大误差超出 1e-4: {max_err}"
        );
        // 边界精确性与全 256 级 sRGB 往返 8-bit 零偏差
        assert_eq!(linear_to_srgb(-0.5), 0.0);
        assert_eq!(linear_to_srgb(0.0), 0.0);
        assert_eq!(linear_to_srgb(1.0), 1.0);
        assert_eq!(linear_to_srgb(2.0), 1.0);
        for u in 0u8..=255 {
            let lin = srgb_to_linear(f32::from(u) / 255.0);
            let got = (linear_to_srgb(lin) * 255.0).round().clamp(0.0, 255.0) as u8;
            assert_eq!(got, u, "sRGB 8-bit 级别 {u} 往返偏差");
        }
    }

    #[test]
    fn chromaticities_to_rec709_rejects_nan_inf_singular_and_accepts_aces_ap0_and_p3() {
        // 畸形输入（NaN / Inf / 共线奇异 / 负锥体白点 / 零 y）必须回退单位阵
        let invalid_cases: &[[f32; 8]] = &[
            [f32::NAN, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290],
            [0.64, f32::INFINITY, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290],
            [0.30, 0.30, 0.40, 0.40, 0.50, 0.50, 0.3127, 0.3290], // 三原色共线
            [0.64, 0.33, 0.30, 0.60, 0.15, 0.06, -0.5, 0.1],      // 负白点致 src_cone <= 0
            [0.64, 0.33, 0.30, 0.60, 0.15, 0.0, 0.3127, 0.3290],  // by == 0
            [0.64, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, -0.33],  // wy <= 0
        ];
        for c in invalid_cases {
            assert_eq!(chromaticities_to_rec709_matrix(*c), MAT3_IDENTITY);
        }

        // 合法 Display P3 必须保留宽色域映射且白点 (1,1,1) 映回 (1,1,1)
        let p3 = chromaticities_to_rec709_matrix([0.68, 0.32, 0.265, 0.69, 0.15, 0.06, 0.3127, 0.3290]);
        assert_ne!(p3, MAT3_IDENTITY);
        let wp3 = mul_mat3(&p3, [1.0, 1.0, 1.0]);
        assert!((wp3[0] - 1.0).abs() < 1e-3 && (wp3[1] - 1.0).abs() < 1e-3 && (wp3[2] - 1.0).abs() < 1e-3);

        // 合法 ACES2065-1 (AP0，含虚蓝原色 by = -0.077) 必须有效且白点映回 (1,1,1)
        let ap0 = chromaticities_to_rec709_matrix([
            0.7347, 0.2653, 0.0000, 1.0000, 0.0001, -0.0770, 0.32168, 0.33767,
        ]);
        assert_ne!(ap0, MAT3_IDENTITY);
        let wap0 = mul_mat3(&ap0, [1.0, 1.0, 1.0]);
        assert!((wap0[0] - 1.0).abs() < 1e-2 && (wap0[1] - 1.0).abs() < 1e-2 && (wap0[2] - 1.0).abs() < 1e-2);
    }
}
