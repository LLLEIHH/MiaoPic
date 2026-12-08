//! HDR 色彩数学与色调映射（三大范式统一归一化至线性 scRGB `RGBA16F`）。
//!
//! 坐标系约定（对齐 Windows scRGB / ITU-R BT.2408）：
//! - 原色：线性 Rec.709 / sRGB 原色，**保留负值**以承载 BT.2020 / Display P3 广色域；
//! - 亮度基准：`1.0` = SDR 漫反射参考白（`203.0` nits），`> 1.0` 表达 HDR 高光；
//! - `NaN` / `±Inf` 在打包 `RGBA16F` 前统一清理，防止 GPU 着色器出现黑块扩散。

use std::sync::OnceLock;

use half::f16;
use rayon::prelude::*;

/// ITU-R BT.2408 SDR 漫反射参考白亮度（nits）。
pub const SDR_REF_WHITE_NITS: f32 = 203.0;
/// SMPTE ST 2084 PQ 峰值绝对亮度（nits）。
pub const PQ_MAX_NITS: f32 = 10_000.0;

/// CICP 色彩原色（ISO/IEC 23091-2 / H.273 Table 2）。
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

/// CICP 传输函数（ISO/IEC 23091-2 / H.273 Table 3）。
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

/// CICP 四元组。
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

/// 3×3 行主序线性色彩矩阵。
pub type Mat3 = [[f32; 3]; 3];

pub const MAT3_IDENTITY: Mat3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// BT.2020 线性 RGB → Rec.709 线性 RGB（D65）。
pub const MAT3_BT2020_TO_REC709: Mat3 = [
    [1.660_491, -0.587_641_1, -0.072_849_86],
    [-0.124_550_48, 1.132_899_9, -0.008_349_42],
    [-0.018_150_76, -0.100_578_9, 1.118_729_7],
];

/// Display P3 线性 RGB → Rec.709 线性 RGB（D65）。
pub const MAT3_P3_TO_REC709: Mat3 = [
    [1.224_940_2, -0.224_940_2, 0.0],
    [-0.042_056_95, 1.042_057, 0.0],
    [-0.019_637_55, -0.078_636_04, 1.098_273_6],
];

/// ACEScg (AP1, D60→D65 Bradford) → Rec.709 线性 RGB。
pub const MAT3_ACESCG_TO_REC709: Mat3 = [
    [1.705_051, -0.621_792_1, -0.083_258_87],
    [-0.130_256_4, 1.140_804_8, -0.010_548_32],
    [-0.024_003_36, -0.128_968_97, 1.152_972_3],
];

/// ACES2065-1 (AP0, D60→D65 Bradford) → Rec.709 线性 RGB。
pub const MAT3_ACES2065_TO_REC709: Mat3 = [
    [2.521_686, -1.134_131, -0.387_555_18],
    [-0.276_479_9, 1.372_719, -0.096_239_17],
    [-0.015_378_06, -0.152_975_34, 1.168_353_4],
];

/// 获取已知原色到 Rec.709 线性的变换矩阵。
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
    let a = m[0][0] as f64;
    let b = m[0][1] as f64;
    let c = m[0][2] as f64;
    let d = m[1][0] as f64;
    let e = m[1][1] as f64;
    let f = m[1][2] as f64;
    let g = m[2][0] as f64;
    let h = m[2][1] as f64;
    let i = m[2][2] as f64;

    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det.abs() < 1e-10 {
        return None;
    }
    let inv = 1.0 / det;
    Some([
        [
            ((e * i - f * h) * inv) as f32,
            ((c * h - b * i) * inv) as f32,
            ((b * f - c * e) * inv) as f32,
        ],
        [
            ((f * g - d * i) * inv) as f32,
            ((a * i - c * g) * inv) as f32,
            ((c * d - a * f) * inv) as f32,
        ],
        [
            ((d * h - e * g) * inv) as f32,
            ((b * g - a * h) * inv) as f32,
            ((a * e - b * d) * inv) as f32,
        ],
    ])
}

/// 由任意 CIE xy 色度坐标 `[rx, ry, gx, gy, bx, by, wx, wy]` 构造到 Rec.709(D65) 线性 RGB 的 3×3 矩阵。
pub fn chromaticities_to_rec709_matrix(c: [f32; 8]) -> Mat3 {
    let [rx, ry, gx, gy, bx, by, wx, wy] = c;
    if ry.abs() < 1e-5 || gy.abs() < 1e-5 || by.abs() < 1e-5 || wy.abs() < 1e-5 {
        return MAT3_IDENTITY;
    }
    // 已非常接近 Rec.709 D65 时直接返回单位阵，避免无谓浮点误差
    if (rx - 0.64).abs() < 0.003
        && (ry - 0.33).abs() < 0.003
        && (gx - 0.30).abs() < 0.003
        && (gy - 0.60).abs() < 0.003
        && (bx - 0.15).abs() < 0.003
        && (by - 0.06).abs() < 0.003
        && (wx - 0.3127).abs() < 0.003
        && (wy - 0.3290).abs() < 0.003
    {
        return MAT3_IDENTITY;
    }

    let xr = rx / ry;
    let zr = (1.0 - rx - ry) / ry;
    let xg = gx / gy;
    let zg = (1.0 - gx - gy) / gy;
    let xb = bx / by;
    let zb = (1.0 - bx - by) / by;

    let prim_mat: Mat3 = [[xr, xg, xb], [1.0, 1.0, 1.0], [zr, zg, zb]];
    let Some(inv_prim) = invert_mat3(&prim_mat) else {
        return MAT3_IDENTITY;
    };

    let src_white = [wx / wy, 1.0, (1.0 - wx - wy) / wy];
    let s = mul_mat3(&inv_prim, src_white);
    let rgb_to_xyz: Mat3 = [
        [xr * s[0], xg * s[1], xb * s[2]],
        [s[0], s[1], s[2]],
        [zr * s[0], zg * s[1], zb * s[2]],
    ];

    // Bradford 色适应（src_white -> D65）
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
    let src_cone = mul_mat3(&BRADFORD, src_white);
    let dst_cone = mul_mat3(&BRADFORD, D65_WHITE);
    let scale_mat: Mat3 = [
        [dst_cone[0] / src_cone[0].max(1e-5), 0.0, 0.0],
        [0.0, dst_cone[1] / src_cone[1].max(1e-5), 0.0],
        [0.0, 0.0, dst_cone[2] / src_cone[2].max(1e-5)],
    ];
    let adapt = mat3_mul_mat3(&BRADFORD_INV, &mat3_mul_mat3(&scale_mat, &BRADFORD));

    // XYZ(D65) -> Rec.709 线性 RGB
    const XYZ_TO_REC709: Mat3 = [
        [3.240_454_2, -1.537_138_5, -0.498_531_4],
        [-0.969_266, 1.876_010_8, 0.041_556],
        [0.055_643_4, -0.204_025_9, 1.057_225_2],
    ];

    mat3_mul_mat3(&XYZ_TO_REC709, &mat3_mul_mat3(&adapt, &rgb_to_xyz))
}

/// sRGB 非线性信号 `[0, 1]` → 线性光 `[0, 1]`。
#[inline]
pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// 线性光 `[0, 1]` → sRGB 非线性信号 `[0, 1]`。
#[inline]
pub fn linear_to_srgb(v: f32) -> f32 {
    let c = v.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// SMPTE ST 2084 PQ EOTF：归一化信号 `V ∈ [0, 1]` → 线性 scRGB（`1.0` = 203 nits）。
#[inline]
pub fn pq_eotf_to_scrgb(v: f32) -> f32 {
    const M1: f32 = 2610.0 / 16384.0;
    const M2: f32 = (2523.0 / 4096.0) * 128.0;
    const C1: f32 = 3424.0 / 4096.0;
    const C2: f32 = (2413.0 / 4096.0) * 32.0;
    const C3: f32 = (2392.0 / 4096.0) * 32.0;

    let vc = v.clamp(0.0, 1.0);
    let vp = vc.powf(1.0 / M2);
    let num = (vp - C1).max(0.0);
    let den = (C2 - C3 * vp).max(1e-7);
    let nits = (num / den).powf(1.0 / M1) * PQ_MAX_NITS;
    nits / SDR_REF_WHITE_NITS
}

/// SMPTE ST 2084 逆 EOTF（OETF）：绝对亮度（nits）→ PQ 信号 `[0, 1]`。
#[inline]
pub fn nits_to_pq(nits: f32) -> f32 {
    const M1: f32 = 2610.0 / 16384.0;
    const M2: f32 = (2523.0 / 4096.0) * 128.0;
    const C1: f32 = 3424.0 / 4096.0;
    const C2: f32 = (2413.0 / 4096.0) * 32.0;
    const C3: f32 = (2392.0 / 4096.0) * 32.0;

    let y = (nits / PQ_MAX_NITS).clamp(0.0, 1.0);
    let ym = y.powf(M1);
    ((C1 + C2 * ym) / (1.0 + C3 * ym)).powf(M2)
}

/// ARIB STD-B67 HLG 逆 OETF + 系统 OOTF（典型 `γ = 1.2`，峰值 1000 nits → scRGB）。
#[inline]
pub fn hlg_rgb_to_scrgb(rgb: [f32; 3], primaries: ColorPrimaries) -> [f32; 3] {
    fn inv_oetf(e: f32) -> f32 {
        const A: f32 = 0.178_832_77;
        const B: f32 = 1.0 - 4.0 * A;
        const C: f32 = 0.559_910_7;
        let v = e.clamp(0.0, 1.0);
        if v <= 0.5 {
            (v * v) / 3.0
        } else {
            (((v - C) / A).exp() + B) / 12.0
        }
    }

    let r = inv_oetf(rgb[0]);
    let g = inv_oetf(rgb[1]);
    let b = inv_oetf(rgb[2]);

    // 场景亮度系数（BT.2020 vs Rec.709）
    let ys = match primaries {
        ColorPrimaries::Bt2020 => 0.2627 * r + 0.6780 * g + 0.0593 * b,
        _ => 0.2126 * r + 0.7152 * g + 0.0722 * b,
    };
    // 1000 nits 参考显示下的系统 gamma = 1.2，参考白 203 nits（1000/203 ≈ 4.926）
    const HLG_PEAK_SCRGB: f32 = 1000.0 / SDR_REF_WHITE_NITS;
    let ootf_gain = if ys > 1e-6 { ys.powf(0.2) } else { 0.0 } * HLG_PEAK_SCRGB;
    [r * ootf_gain, g * ootf_gain, b * ootf_gain]
}

/// 清理 `NaN` / `±Inf` 并限制到 half 浮点安全范围（保留负值以承载广色域）。
#[inline]
pub fn sanitize_f32_for_f16(v: f32) -> f32 {
    if !v.is_finite() {
        0.0
    } else {
        v.clamp(-65_000.0, 65_000.0)
    }
}

/// 256 项预计算 `u8 sRGB -> linear f32` 查找表（彻底消除逐像素 `powf`）。
pub fn srgb_u8_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0f32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            *slot = srgb_to_linear(i as f32 / 255.0);
        }
        table
    })
}

/// 256 项预计算 `u8 sRGB -> linear f16 bits` 查找表（RAW 机内预览 / SDR→HDR 秒转）。
pub fn srgb_u8_to_f16_bits_lut() -> &'static [u16; 256] {
    static LUT: OnceLock<[u16; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let lin = srgb_u8_to_linear_lut();
        let mut table = [0u16; 256];
        for i in 0..256 {
            table[i] = f16::from_f32(lin[i]).to_bits();
        }
        table
    })
}

/// 256 项预计算 `u8 -> linear alpha f16 bits` 查找表。
pub fn u8_to_f16_bits_lut() -> &'static [u16; 256] {
    static LUT: OnceLock<[u16; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0u16; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            *slot = f16::from_f32(i as f32 / 255.0).to_bits();
        }
        table
    })
}

/// 65536 项精确预计算 `u16 PQ -> scRGB f32` 查找表（仅 256KB，彻底消除 16-bit PNG 3rd PQ 逐像素 `powf`）。
pub fn pq_u16_to_scrgb_lut() -> &'static [f32; 65536] {
    static LUT: OnceLock<Box<[f32; 65536]>> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut v = vec![0.0f32; 65536];
        for (i, slot) in v.iter_mut().enumerate() {
            *slot = pq_eotf_to_scrgb(i as f32 / 65535.0);
        }
        v.into_boxed_slice().try_into().expect("65536 entries")
    })
}

/// 将线性 scRGB `f32` RGBA 打包为 `RGBA16F`（`u16` 位表示；大图自动启用 Rayon 多核并行）。
pub fn pack_rgba16f(rgba_f32: &[f32]) -> Vec<u16> {
    let pixel_count = rgba_f32.len() / 4;
    let mut out = vec![0u16; pixel_count * 4];
    if pixel_count >= 65_536 {
        out.par_chunks_exact_mut(4)
            .zip(rgba_f32.par_chunks_exact(4))
            .for_each(|(dst, chunk)| {
                dst[0] = f16::from_f32(sanitize_f32_for_f16(chunk[0])).to_bits();
                dst[1] = f16::from_f32(sanitize_f32_for_f16(chunk[1])).to_bits();
                dst[2] = f16::from_f32(sanitize_f32_for_f16(chunk[2])).to_bits();
                dst[3] = f16::from_f32(chunk[3].clamp(0.0, 1.0)).to_bits();
            });
    } else {
        for (dst, chunk) in out.chunks_exact_mut(4).zip(rgba_f32.chunks_exact(4)) {
            dst[0] = f16::from_f32(sanitize_f32_for_f16(chunk[0])).to_bits();
            dst[1] = f16::from_f32(sanitize_f32_for_f16(chunk[1])).to_bits();
            dst[2] = f16::from_f32(sanitize_f32_for_f16(chunk[2])).to_bits();
            dst[3] = f16::from_f32(chunk[3].clamp(0.0, 1.0)).to_bits();
        }
    }
    out
}

/// 软色域压缩：将 BT.2020 / Display P3 转到 Rec.709 产生的负值分量沿亮度平滑拉回 sRGB 色域，
/// 与 GPU `hdr_image.frag::softGamutCompress` 保持逐像素一致，避免高饱和红/绿断层。
#[inline]
pub fn soft_gamut_compress(rgb: [f32; 3]) -> [f32; 3] {
    let min_c = rgb[0].min(rgb[1]).min(rgb[2]);
    if min_c >= 0.0 {
        return rgb;
    }
    let lum = (0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]).max(0.0);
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

/// AgX 色调映射（适用场景线性 HDR：OpenEXR / Radiance HDR / Float TIFF / Linear RAW）。
///
/// 采用 Troy Sobotka 的 AgX inset 矩阵 + 6 阶多项式默认对比度曲线 + outset 矩阵，
/// 高光自然去饱和，避免传统 Reinhard/Clamp 的荧光偏色与死白截断。
#[inline]
pub fn tone_map_agx(rgb: [f32; 3]) -> [f32; 3] {
    const AGX_INSET: Mat3 = [
        [0.842_479_05, 0.078_433_6, 0.079_223_75],
        [0.042_328_24, 0.878_468_63, 0.079_166_13],
        [0.042_375_65, 0.078_433_6, 0.879_142_94],
    ];
    const AGX_OUTSET: Mat3 = [
        [1.196_879, -0.052_896_85, -0.052_971_64],
        [-0.098_020_88, 1.151_903_1, -0.098_043_45],
        [-0.099_029_75, -0.098_961_18, 1.151_073_7],
    ];
    const MIN_EV: f32 = -12.473_93;
    const MAX_EV: f32 = 4.026_069;

    let c = soft_gamut_compress(rgb);
    let inset = mul_mat3(&AGX_INSET, c);

    let mut curved = [0.0f32; 3];
    for i in 0..3 {
        let log2_v = inset[i].max(1e-10).log2().clamp(MIN_EV, MAX_EV);
        let x = (log2_v - MIN_EV) / (MAX_EV - MIN_EV);
        let x2 = x * x;
        let x4 = x2 * x2;
        let y = 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2
            + 0.1191 * x
            - 0.002_32;
        curved[i] = y.clamp(0.0, 1.0);
    }

    let outset = mul_mat3(&AGX_OUTSET, curved);
    // AgX 输出在近似 sRGB 编码空间，先转回线性再由统一 OETF 输出保持一致
    [
        outset[0].clamp(0.0, 1.0).powf(2.2),
        outset[1].clamp(0.0, 1.0).powf(2.2),
        outset[2].clamp(0.0, 1.0).powf(2.2),
    ]
}

/// 预计算的 ITU-R BT.2390 EETF 循环不变量，避免在逐像素循环中重复计算 `nits_to_pq(src_peak)` 与 `nits_to_pq(target_nits)`。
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
        let h = headroom.max(1.0);
        let target_nits = (SDR_REF_WHITE_NITS * h).clamp(SDR_REF_WHITE_NITS, PQ_MAX_NITS);
        let src_peak = peak_nits.clamp(target_nits + 1.0, PQ_MAX_NITS);
        let max_lum_pq = nits_to_pq(src_peak).max(1e-5);
        let target_pq = nits_to_pq(target_nits);
        // ITU-R BT.2390 EETF：以源峰值 max_lum_pq 归一化至 [0, 1] 后再计算膝点与 Hermite 样条
        let max_lum_norm = (target_pq / max_lum_pq).clamp(0.0, 1.0);
        let ks = (1.5 * max_lum_norm - 0.5).clamp(0.0, max_lum_norm);
        Self {
            max_lum_pq,
            max_lum_norm,
            ks,
            headroom: h,
        }
    }
}

/// 使用预计算参数的 ITU-R BT.2390 EETF 色调映射（与 GPU `hdr_image.frag::toneMapBt2390` 像素级一致）。
#[inline]
pub fn tone_map_bt2390_with_params(rgb: [f32; 3], p: &Bt2390Params) -> [f32; 3] {
    let c = soft_gamut_compress(rgb);
    let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    if lum <= 1e-6 {
        return [0.0, 0.0, 0.0];
    }

    let e1_norm = (nits_to_pq(lum * SDR_REF_WHITE_NITS) / p.max_lum_pq).clamp(0.0, 1.0);
    let e2_norm = if e1_norm <= p.ks {
        e1_norm
    } else if (1.0 - p.ks) > 1e-5 {
        let t = ((e1_norm - p.ks) / (1.0 - p.ks)).clamp(0.0, 1.0);
        let t2 = t * t;
        let t3 = t2 * t;
        (2.0 * t3 - 3.0 * t2 + 1.0) * p.ks
            + (t3 - 2.0 * t2 + t) * (1.0 - p.ks)
            + (-2.0 * t3 + 3.0 * t2) * p.max_lum_norm
    } else {
        p.max_lum_norm
    };

    let mapped_lum = pq_eotf_to_scrgb(e2_norm * p.max_lum_pq);
    let scale = mapped_lum / lum;
    [
        (c[0] * scale).clamp(0.0, p.headroom),
        (c[1] * scale).clamp(0.0, p.headroom),
        (c[2] * scale).clamp(0.0, p.headroom),
    ]
}

/// ITU-R BT.2390 EETF 色调映射（适用显示参考 HDR：PQ / HLG 的 PNG 3rd / AVIF / JXL / HEIC）。
#[inline]
pub fn tone_map_bt2390(rgb: [f32; 3], max_nits: f32) -> [f32; 3] {
    let params = Bt2390Params::new(max_nits, 1.0);
    tone_map_bt2390_with_params(rgb, &params)
}

/// ACES Filmic 色调映射（Narkowicz 拟合）。
#[inline]
pub fn tone_map_aces(rgb: [f32; 3]) -> [f32; 3] {
    #[inline]
    fn ch(x: f32) -> f32 {
        let v = x * 0.6;
        ((v * (2.51 * v + 0.03)) / (v * (2.43 * v + 0.59) + 0.14)).clamp(0.0, 1.0)
    }
    let c = soft_gamut_compress(rgb);
    [ch(c[0]), ch(c[1]), ch(c[2])]
}

/// 性能档快速 Reinhard 色调映射（§3.1 / §5.2：单次除法近似映射，极低 CPU 开销）。
#[inline]
pub fn tone_map_reinhard_fast(rgb: [f32; 3]) -> [f32; 3] {
    #[inline]
    fn ch(x: f32) -> f32 {
        let v = x.max(0.0);
        v / (1.0 + v)
    }
    [ch(rgb[0]), ch(rgb[1]), ch(rgb[2])]
}
