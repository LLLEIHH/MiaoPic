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
        // 全局统一采用 MiSans VF（中英/数字原生等高对齐，+0.05em 基线光学居中确保与 24×24 图标严格水平中线对齐）
        Self {
            latin_optical_scale: 1.0,
            latin_baseline_shift_em: 0.05,
            cjk_baseline_shift_em: 0.05,
            latin_wght_offset: 0,
            cjk_wght_offset: 0,
            cjk_latin_gap_em: 0.08,
        }
    }
}

/// 根据 DPR、物理字号、主题明暗与用户预设解析出的渲染档位。
#[derive(Clone, Copy, Debug)]
pub struct RenderProfile {
    pub dpr: f32,
    pub hinting: HintingMode,
    /// 拉丁水平亚像素分桶数（1 或 2；汉字固定为 1）。
    pub latin_subpixel_bins: u8,
    /// 根据 DPR 与暗/浅主题自动叠加到 VF `wght` 轴的光学补偿值。
    pub wght_delta: i16,
    /// 传给片段着色器的轻度 Gamma 系数。
    pub gamma_scale: f32,
    /// 推荐初始图集尺寸（1024 / 2048）。
    pub initial_atlas_size: u32,
}

impl RenderProfile {
    /// 自动推导 3 档渲染策略（LowDpi / Fractional / HiDpi）。
    pub fn resolve(
        dpr: f32,
        physical_size_px: f32,
        is_dark_theme: bool,
        preset: UserRenderPreset,
    ) -> Self {
        let safe_dpr = if dpr.is_finite() && dpr > 0.25 { dpr } else { 1.0 };

        let mut profile = if safe_dpr <= 1.05 {
            // 1. 低分屏档 (1080P/2K 100%)
            Self {
                dpr: safe_dpr,
                hinting: HintingMode::Slight,
                latin_subpixel_bins: 1,
                wght_delta: if is_dark_theme { 15 } else { 30 },
                gamma_scale: 1.0,
                initial_atlas_size: 1024,
            }
        } else if safe_dpr < 1.95 {
            // 2. 分数缩放档 (125% / 150% 4K / 175%)：26px 物理字号以下启用轻度 Y 轴 Hinting，横划贴齐像素行且保持饱满字重
            let hinting = if physical_size_px < 26.0 {
                HintingMode::Slight
            } else {
                HintingMode::None
            };
            Self {
                dpr: safe_dpr,
                hinting,
                latin_subpixel_bins: 2,
                wght_delta: if is_dark_theme { 10 } else { 25 },
                gamma_scale: 1.0,
                initial_atlas_size: 2048,
            }
        } else {
            // 3. 高分视网膜档 (200%+)
            Self {
                dpr: safe_dpr,
                hinting: HintingMode::None,
                latin_subpixel_bins: 1,
                wght_delta: if is_dark_theme { 0 } else { 15 },
                gamma_scale: 0.98,
                initial_atlas_size: 2048,
            }
        };

        match preset {
            UserRenderPreset::Auto => {}
            UserRenderPreset::Crisp => {
                profile.hinting = HintingMode::Slight;
                profile.wght_delta += 20;
            }
            UserRenderPreset::Smooth => {
                profile.hinting = HintingMode::None;
                profile.wght_delta -= 10;
            }
        }
        profile
    }

    /// 计算量化后的 VF `wght` 轴值（按步长 10 量化，限制在 `[100, 900]` 防图集爆炸）。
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
        (((raw + 5) / 10) * 10) as u16
    }
}
