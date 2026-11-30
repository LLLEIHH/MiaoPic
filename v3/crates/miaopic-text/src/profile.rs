//! 自动 DPI 渲染档位、双 VF 混排校准与字重光学补偿策略。

/// 字体角色（区分英文/数字等宽 VF 与中文无衬线 VF）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FontRole {
    LatinMono = 0,
    CjkSans = 1,
}

/// Hinting 策略（无 LCD 彩边，仅支持 Unhinted 与轻度 Y 轴 Hinting）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HintingMode {
    None = 0,
    Slight = 1,
}

/// 用户渲染预设（自动 / 清晰锐利 / 平滑柔和）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum UserRenderPreset {
    Auto = 0,
    Crisp = 1,
    Smooth = 2,
}

impl UserRenderPreset {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Crisp,
            2 => Self::Smooth,
            _ => Self::Auto,
        }
    }
}

/// 双可变字体混排视觉校准参数。
#[derive(Clone, Copy, Debug)]
pub struct FontPairingConfig {
    /// 抑制 JetBrains Mono 偏大的 x-height，使中英视觉高度一致（默认 0.94）。
    pub latin_optical_scale: f32,
    /// 拉丁/数字相对字号的基线微调（em，正值向下，负值向上）。
    pub latin_baseline_shift_em: f32,
    /// 汉字相对字号的基线微调（em）。
    pub cjk_baseline_shift_em: f32,
    /// JetBrains Mono 基础字重偏置。
    pub latin_wght_offset: i16,
    /// MiSans VF 基础字重偏置（对齐中英视觉灰度）。
    pub cjk_wght_offset: i16,
    /// 盘古之白自动间距（em，CJK <-> Latin/Digit 边界自动插入，不修改源文本）。
    pub cjk_latin_gap_em: f32,
}

impl Default for FontPairingConfig {
    fn default() -> Self {
        // 全局统一原生 MiSans VF，不附加任何基线偏移、字重偏置或盘古之白干预
        Self {
            latin_optical_scale: 1.0,
            latin_baseline_shift_em: 0.0,
            cjk_baseline_shift_em: 0.0,
            latin_wght_offset: 0,
            cjk_wght_offset: 0,
            cjk_latin_gap_em: 0.0,
        }
    }
}

/// 根据 DPR 解析出的干净渲染配置（不再施加额外 Hinting、亚像素分桶、Gamma 或字重补偿干预）。
#[derive(Clone, Copy, Debug)]
pub struct RenderProfile {
    pub dpr: f32,
    pub hinting: HintingMode,
    /// 水平亚像素分桶数（固定 1，不做额外亚像素扰动）。
    pub latin_subpixel_bins: u8,
    /// 字重补偿值（固定 0，完全按调用方指定的 MiSans VF `wght` 原样渲染）。
    pub wght_delta: i16,
    /// 片段着色器 Gamma 系数（固定 1.0，不做额外覆盖率畸变）。
    pub gamma_scale: f32,
    /// 推荐初始图集尺寸（1024 / 2048）。
    pub initial_atlas_size: u32,
}

impl RenderProfile {
    /// 返回干净无干预的 MiSans VF 渲染配置（完全尊重传入的 `wght` 轴值）。
    pub fn resolve(
        dpr: f32,
        _physical_size_px: f32,
        _is_dark_theme: bool,
        _preset: UserRenderPreset,
    ) -> Self {
        let safe_dpr = if dpr.is_finite() && dpr > 0.25 { dpr } else { 1.0 };
        let initial_atlas_size = if safe_dpr <= 1.05 { 1024 } else { 2048 };
        Self {
            dpr: safe_dpr,
            hinting: HintingMode::None,
            latin_subpixel_bins: 1,
            wght_delta: 0,
            gamma_scale: 1.0,
            initial_atlas_size,
        }
    }

    /// 计算量化后的 VF `wght` 轴值（按步长 5 量化，限制在 `[100, 900]`，精确保留 360/380/470/580 等无级字重）。
    pub fn resolve_wght(
        &self,
        base_weight: u16,
        role: FontRole,
        pairing: &FontPairingConfig,
    ) -> u16 {
        let role_offset = match role {
            FontRole::LatinMono => pairing.latin_wght_offset,
            FontRole::CjkSans => pairing.cjk_wght_offset,
        };
        let raw = (i32::from(base_weight) + i32::from(role_offset) + i32::from(self.wght_delta))
            .clamp(100, 900);
        (((raw + 2) / 5) * 5) as u16
    }
}
