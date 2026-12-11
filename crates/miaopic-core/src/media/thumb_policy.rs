//! 缩略图分级策略：显示器离散像素桶、性能档/质量档参数、直通跳过规则、极端长宽比防糊裁切与内存预算。

use std::sync::OnceLock;

use super::format::ImageFormat;
use super::resize::fit_dimensions;

pub const STANDARD_BUCKETS: [u32; 4] = [384, 512, 768, 1024];
pub const PASSTHROUGH_MAX_FILE_BYTES: u64 = 512 * 1024;
pub const SPEED_EXTREME_MAX_LONG_EDGE: u32 = 1600;
pub const QUALITY_EXTREME_MAX_LONG_EDGE: u32 = 3072;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum ThumbTier {
    Speed = 0,
    #[default]
    Quality = 1,
}

impl ThumbTier {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(v: u8) -> Self {
        if v == 0 { Self::Speed } else { Self::Quality }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "speed" | "fast" | "performance" | "0" => Self::Speed,
            _ => Self::Quality,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Speed => "speed",
            Self::Quality => "quality",
        }
    }

    pub fn is_quality(self) -> bool {
        matches!(self, Self::Quality)
    }

    pub fn extreme_long_edge_cap(self) -> u32 {
        match self {
            Self::Speed => SPEED_EXTREME_MAX_LONG_EDGE,
            Self::Quality => QUALITY_EXTREME_MAX_LONG_EDGE,
        }
    }

    pub fn webp_config(self) -> WebpThumbConfig {
        config_for_tier(self.is_quality())
    }

    pub fn memory_budget_bytes(self, total_system_ram_bytes: u64) -> usize {
        const MIB: u64 = 1024 * 1024;
        match self {
            Self::Speed => (total_system_ram_bytes / 128).clamp(64 * MIB, 96 * MIB) as usize,
            Self::Quality => (total_system_ram_bytes / 64).clamp(128 * MIB, 160 * MIB) as usize,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WebpThumbConfig {
    pub quality: f32,
    pub method: i32,
    pub use_sharp_yuv: bool,
    pub alpha_quality: i32,
}

pub fn config_for_tier(is_quality: bool) -> WebpThumbConfig {
    if is_quality {
        WebpThumbConfig { quality: 85.0, method: 2, use_sharp_yuv: true, alpha_quality: 90 }
    } else {
        WebpThumbConfig { quality: 75.0, method: 1, use_sharp_yuv: false, alpha_quality: 80 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum DisplayTier {
    S = 0,
    M = 1,
    #[default]
    L = 2,
    XL = 3,
}

impl DisplayTier {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::S,
            1 => Self::M,
            2 => Self::L,
            _ => Self::XL,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::S => "S",
            Self::M => "M",
            Self::L => "L",
            Self::XL => "XL",
        }
    }

    pub fn from_max_physical_width(max_phys_width: u32) -> Self {
        match max_phys_width {
            0..=2399 => Self::S,
            2400..=3399 => Self::M,
            3400..=4799 => Self::L,
            _ => Self::XL,
        }
    }

    pub fn base_bucket(self, tier: ThumbTier, max_dpr: f32) -> u32 {
        match (self, tier) {
            (Self::S, ThumbTier::Speed) => 384,
            (Self::S, ThumbTier::Quality) | (Self::M | Self::L, ThumbTier::Speed) => 512,
            (Self::M, ThumbTier::Quality) | (Self::XL, ThumbTier::Speed) => 768,
            (Self::L, ThumbTier::Quality) => if max_dpr >= 1.75 { 1024 } else { 768 },
            (Self::XL, ThumbTier::Quality) => 1024,
        }
    }

    pub fn skip_threshold(self) -> u32 {
        match self {
            Self::S => 512,
            Self::M => 768,
            Self::L => 1024,
            Self::XL => 1280,
        }
    }
}

pub fn quantize_disk_bucket(px: u32) -> u32 {
    STANDARD_BUCKETS.iter().copied().find(|&b| px <= b).unwrap_or(1024)
}

pub fn is_basic_raster(fmt: ImageFormat) -> bool {
    matches!(fmt, ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP | ImageFormat::Bmp)
}

pub fn should_skip_disk_thumb(
    fmt: ImageFormat,
    natural_w: u32,
    natural_h: u32,
    file_size_bytes: u64,
    is_hdr: bool,
    display_tier: DisplayTier,
) -> bool {
    is_basic_raster(fmt)
        && !is_hdr
        && natural_w > 0
        && natural_h > 0
        && natural_w.max(natural_h) <= display_tier.skip_threshold()
        && file_size_bytes < PASSTHROUGH_MAX_FILE_BYTES
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceCropRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbGeometryPlan {
    pub target_w: u32,
    pub target_h: u32,
    pub crop_src: Option<SourceCropRect>,
    pub is_cropped: bool,
}

/// 按宽高比计算常规等比缩放或极端长/宽图防糊裁切方案。
pub fn plan_thumb_geometry(src_w: u32, src_h: u32, bucket: u32, tier: ThumbTier) -> ThumbGeometryPlan {
    if src_w == 0 || src_h == 0 {
        return ThumbGeometryPlan { target_w: 1, target_h: 1, crop_src: None, is_cropped: false };
    }
    let safe_bucket = quantize_disk_bucket(bucket);
    let ratio = f64::from(src_w) / f64::from(src_h);
    if (0.4..=2.5).contains(&ratio) {
        let (target_w, target_h) = fit_dimensions(src_w, src_h, safe_bucket);
        return ThumbGeometryPlan { target_w, target_h, crop_src: None, is_cropped: false };
    }

    let (short_edge, long_edge) = (src_w.min(src_h), src_w.max(src_h));
    let target_short = short_edge.min(((f64::from(safe_bucket) * 0.75).round() as u32).max(1)).max(1);
    let scale = f64::from(target_short) / f64::from(short_edge);
    let scaled_long = (f64::from(long_edge) * scale).round().max(1.0) as u32;
    let hard_cap = tier.extreme_long_edge_cap();

    if scaled_long <= hard_cap {
        let (target_w, target_h) = if src_h >= src_w { (target_short, scaled_long) } else { (scaled_long, target_short) };
        return ThumbGeometryPlan { target_w, target_h, crop_src: None, is_cropped: false };
    }

    let crop_long = ((f64::from(hard_cap) / scale).round() as u32).clamp(1, long_edge);
    if src_h >= src_w {
        ThumbGeometryPlan {
            target_w: target_short,
            target_h: hard_cap,
            crop_src: Some(SourceCropRect { x: 0, y: 0, w: src_w, h: crop_long }),
            is_cropped: true,
        }
    } else {
        ThumbGeometryPlan {
            target_w: hard_cap,
            target_h: target_short,
            crop_src: Some(SourceCropRect { x: src_w.saturating_sub(crop_long) / 2, y: 0, w: crop_long, h: src_h }),
            is_cropped: true,
        }
    }
}

/// 前台交互解码并发上限：`min(物理核数估算, 4)`，防前台看图与渲染抢占 UI/GPU 线程。
pub fn recommended_worker_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .div_ceil(2)
        .clamp(2, 4)
}

pub fn init_global_rayon_pool() -> usize {
    static RAYON_THREADS: OnceLock<usize> = OnceLock::new();
    *RAYON_THREADS.get_or_init(|| {
        let threads = (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) / 2).clamp(2, 6);
        let _ = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("miaopic-rayon-{i}"))
            .build_global();
        rayon::current_num_threads()
    })
}

pub fn detect_system_memory_bytes() -> u64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct MemoryStatusEx {
            dw_length: u32,
            dw_memory_load: u32,
            ull_total_phys: u64,
            ull_avail_phys: u64,
            ull_total_page_file: u64,
            ull_avail_page_file: u64,
            ull_total_virtual: u64,
            ull_avail_virtual: u64,
            ull_avail_extended_virtual: u64,
        }
        extern "system" {
            fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
        }
        let mut st: MemoryStatusEx = unsafe { std::mem::zeroed() };
        st.dw_length = std::mem::size_of::<MemoryStatusEx>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut st) } != 0 && st.ull_total_phys > 0 {
            return st.ull_total_phys;
        }
    }
    16 * 1024 * 1024 * 1024
}

#[cfg(test)]
#[path = "thumb_policy_tests.rs"]
mod tests;
