//! 缩略图分级策略：显示器离散像素桶、性能档/质量档参数、直通跳过规则、超长/宽图防糊裁切与内存预算。
//!
//! 严格对齐 `docs/qt_6_quick_rust-缩略图方案.md` §2 与 §3：
//! - 4 档显示器离散映射（S / M / L / XL），避免多屏拖动触发缓存雪崩；
//! - 4 个标准磁盘像素桶（384 / 512 / 768 / 1024）；
//! - 基础位图小文件直通跳过、专业格式强制生成 WebP；
//! - 极端长图/宽全景图按短边 0.75× 缩放并施加硬上限 + 顶部/居中裁切防糊。

use super::format::ImageFormat;

/// 标准磁盘缩略图像素桶集合（升序）。
pub const STANDARD_BUCKETS: [u32; 4] = [384, 512, 768, 1024];

/// 基础位图直通跳过的最大文件体积上限（512 KB）。
pub const PASSTHROUGH_MAX_FILE_BYTES: u64 = 512 * 1024;

/// 性能档极端长宽比长边硬上限（px）。
pub const SPEED_EXTREME_MAX_LONG_EDGE: u32 = 1600;

/// 质量档极端长宽比长边硬上限（px）。
pub const QUALITY_EXTREME_MAX_LONG_EDGE: u32 = 3072;

/// 缩略图渲染档位：性能档（Speed）与质量档（Quality）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum ThumbTier {
    /// 性能档：极速编码、sRGB 直算缩放、严格锁定缩略图、保守内存上限
    Speed = 0,
    /// 质量档：高保真 WebP (SharpYUV)、线性光 Lanczos3、完整 ICC/HDR、静止高清 LOD、宽松内存上限
    #[default]
    Quality = 1,
}

impl ThumbTier {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(v: u8) -> Self {
        if v == 0 {
            Self::Speed
        } else {
            Self::Quality
        }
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

    /// 极端长图/宽全景图的长边像素硬封顶。
    pub fn extreme_long_edge_cap(self) -> u32 {
        match self {
            Self::Speed => SPEED_EXTREME_MAX_LONG_EDGE,
            Self::Quality => QUALITY_EXTREME_MAX_LONG_EDGE,
        }
    }

    /// 获取该档位对应的 WebP 编码参数。
    pub fn webp_config(self) -> WebpThumbConfig {
        config_for_tier(self.is_quality())
    }

    /// 根据系统总物理内存动态计算 Rust 侧内存 LRU 字节上限（对标 Eagle 内存克制策略，SSD WebP 解码仅 ~1~2ms）。
    ///
    /// - 性能档：64 MB ~ 96 MB；
    /// - 质量档：128 MB ~ 160 MB（配合闲置主动收缩，大幅降低进程常驻物理内存）。
    pub fn memory_budget_bytes(self, total_system_ram_bytes: u64) -> usize {
        const MIB: u64 = 1024 * 1024;
        let bytes = match self {
            Self::Speed => (total_system_ram_bytes / 128).clamp(64 * MIB, 96 * MIB),
            Self::Quality => (total_system_ram_bytes / 64).clamp(128 * MIB, 160 * MIB),
        };
        bytes as usize
    }
}

/// Rust WebP 缩略图编码参数（对齐方案 §5.2）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WebpThumbConfig {
    pub quality: f32,
    pub method: i32,
    pub use_sharp_yuv: bool,
    pub alpha_quality: i32,
}

/// 按档位生成 WebP 编码配置。
pub fn config_for_tier(is_quality: bool) -> WebpThumbConfig {
    if is_quality {
        WebpThumbConfig {
            quality: 85.0,
            method: 2,
            use_sharp_yuv: true,
            alpha_quality: 90,
        }
    } else {
        WebpThumbConfig {
            quality: 75.0,
            method: 1,
            use_sharp_yuv: false,
            alpha_quality: 80,
        }
    }
}

/// 显示器物理分辨率档位（向上吸附，杜绝多屏拖动引起缓存雪崩）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum DisplayTier {
    /// S 档 (FHD): 1920×1080 @ 100%~125%
    S = 0,
    /// M 档 (2K / QHD): 2560×1440 @ 100%~125%
    M = 1,
    /// L 档 (4K HiDPI): 3840×2160 @ 150%~200%
    #[default]
    L = 2,
    /// XL 档 (5K / 6K): >= 5120×2880 @ 200%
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

    /// 根据所有屏幕的最大物理像素宽度 `W_phys = W_logical * DPR` 推导显示档位。
    pub fn from_max_physical_width(max_phys_width: u32) -> Self {
        if max_phys_width < 2400 {
            Self::S
        } else if max_phys_width < 3400 {
            Self::M
        } else if max_phys_width < 4800 {
            Self::L
        } else {
            Self::XL
        }
    }

    /// 当前显示档位在指定渲染档位下的推荐基准像素桶。
    ///
    /// L 档（4K HiDPI）质量档在 `dpr >= 1.75`（如 200%）时取 1024px，否则取 768px。
    pub fn base_bucket(self, tier: ThumbTier, max_dpr: f32) -> u32 {
        match (self, tier) {
            (Self::S, ThumbTier::Speed) => 384,
            (Self::S, ThumbTier::Quality) => 512,
            (Self::M, ThumbTier::Speed) => 512,
            (Self::M, ThumbTier::Quality) => 768,
            (Self::L, ThumbTier::Speed) => 512,
            (Self::L, ThumbTier::Quality) => {
                if max_dpr >= 1.75 {
                    1024
                } else {
                    768
                }
            }
            (Self::XL, ThumbTier::Speed) => 768,
            (Self::XL, ThumbTier::Quality) => 1024,
        }
    }

    /// 常规位图跳过磁盘缩略图生成的长边阈值（px）。
    pub fn skip_threshold(self) -> u32 {
        match self {
            Self::S => 512,
            Self::M => 768,
            Self::L => 1024,
            Self::XL => 1280,
        }
    }
}

/// 将任意请求尺寸向上吸附至 4 个标准磁盘像素桶 `{384, 512, 768, 1024}`。
pub fn quantize_disk_bucket(px: u32) -> u32 {
    if px <= 384 {
        384
    } else if px <= 512 {
        512
    } else if px <= 768 {
        768
    } else {
        1024
    }
}

/// 是否属于基础位图格式（仅这 4 类允许直通跳过磁盘缩略图）。
pub fn is_basic_raster(fmt: ImageFormat) -> bool {
    matches!(
        fmt,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP | ImageFormat::Bmp
    )
}

/// 判断是否应跳过磁盘缩略图生成、直接读取原图（§2.1 直通跳过规则）。
///
/// 规则：
/// - 仅基础位图（JPG / PNG / WebP / BMP）且非 HDR 才允许跳过；
/// - 原图长边 `<= display_tier.skip_threshold()` 且文件体积 `< 512 KB`；
/// - PSD / AI / PDF / HEIC / AVIF / JXL / OpenEXR / RAW / SVG / TIFF / GIF / JXR 强制生成 WebP。
pub fn should_skip_disk_thumb(
    fmt: ImageFormat,
    natural_w: u32,
    natural_h: u32,
    file_size_bytes: u64,
    is_hdr: bool,
    display_tier: DisplayTier,
) -> bool {
    if !is_basic_raster(fmt) || is_hdr || natural_w == 0 || natural_h == 0 {
        return false;
    }
    let long_edge = natural_w.max(natural_h);
    long_edge <= display_tier.skip_threshold() && file_size_bytes < PASSTHROUGH_MAX_FILE_BYTES
}

/// 源图裁切矩形（像素坐标系）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceCropRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// 缩略图几何缩放与防糊裁切方案（§2.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbGeometryPlan {
    pub target_w: u32,
    pub target_h: u32,
    pub crop_src: Option<SourceCropRect>,
    pub is_cropped: bool,
}

/// 按宽高比计算常规等比缩放或极端长/宽图防糊裁切方案（§2.2）。
///
/// - 常规比例（`0.4 <= W/H <= 2.5`）：按长边 = `min(long_edge, bucket)` 等比缩放（不放大）；
/// - 极端长图（`R < 0.4`）或宽全景图（`R > 2.5`）：
///   - 改按短边 = `min(short_edge, round(bucket * 0.75))` 等比缩放；
///   - 若缩放后长边超过硬上限（性能档 1600px / 质量档 3072px），对源图执行顶部裁切（长图）或居中裁切（宽图），
///     并标记 `is_cropped = true`。
pub fn plan_thumb_geometry(
    src_w: u32,
    src_h: u32,
    bucket: u32,
    tier: ThumbTier,
) -> ThumbGeometryPlan {
    if src_w == 0 || src_h == 0 {
        return ThumbGeometryPlan {
            target_w: 1,
            target_h: 1,
            crop_src: None,
            is_cropped: false,
        };
    }

    let safe_bucket = quantize_disk_bucket(bucket);
    let ratio = f64::from(src_w) / f64::from(src_h);

    // 1. 常规比例图：0.4 <= R <= 2.5
    if (0.4..=2.5).contains(&ratio) {
        let long_edge = src_w.max(src_h);
        if long_edge <= safe_bucket {
            return ThumbGeometryPlan {
                target_w: src_w,
                target_h: src_h,
                crop_src: None,
                is_cropped: false,
            };
        }
        let scale = f64::from(safe_bucket) / f64::from(long_edge);
        let tw = (f64::from(src_w) * scale).round().max(1.0) as u32;
        let th = (f64::from(src_h) * scale).round().max(1.0) as u32;
        return ThumbGeometryPlan {
            target_w: tw.min(safe_bucket),
            target_h: th.min(safe_bucket),
            crop_src: None,
            is_cropped: false,
        };
    }

    // 2. 极端长图（R < 0.4）或极端宽全景图（R > 2.5）
    let short_edge = src_w.min(src_h);
    let long_edge = src_w.max(src_h);
    let desired_short = ((f64::from(safe_bucket) * 0.75).round() as u32).max(1);
    let target_short = short_edge.min(desired_short);
    let scale = f64::from(target_short) / f64::from(short_edge);
    let scaled_long = (f64::from(long_edge) * scale).round().max(1.0) as u32;
    let hard_cap = tier.extreme_long_edge_cap();

    if scaled_long <= hard_cap {
        let (tw, th) = if src_h >= src_w {
            (target_short, scaled_long)
        } else {
            (scaled_long, target_short)
        };
        return ThumbGeometryPlan {
            target_w: tw.max(1),
            target_h: th.max(1),
            crop_src: None,
            is_cropped: false,
        };
    }

    // 超出硬上限：先在源图坐标系裁剪，再缩放到 (target_short, hard_cap) 或 (hard_cap, target_short)
    let crop_long = ((f64::from(hard_cap) / scale).round() as u32).clamp(1, long_edge);
    if src_h >= src_w {
        // 极端长图：顶部裁切
        ThumbGeometryPlan {
            target_w: target_short.max(1),
            target_h: hard_cap,
            crop_src: Some(SourceCropRect {
                x: 0,
                y: 0,
                w: src_w,
                h: crop_long,
            }),
            is_cropped: true,
        }
    } else {
        // 极端宽全景图：居中裁切
        let crop_x = (src_w.saturating_sub(crop_long)) / 2;
        ThumbGeometryPlan {
            target_w: hard_cap,
            target_h: target_short.max(1),
            crop_src: Some(SourceCropRect {
                x: crop_x,
                y: 0,
                w: crop_long,
                h: src_h,
            }),
            is_cropped: true,
        }
    }
}

/// 计算 Rust 缩略图工作线程池的推荐并发数：收敛至 `clamp(ceil(N_CPU / 2), 2, 6)`，
/// 既保证磁盘 WebP 命中高吞吐（数千张/秒），又杜绝高速滚动时把 16~24 核打满到 80%+ 且撑爆瞬时内存。
pub fn recommended_worker_threads() -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    cpus.div_ceil(2).clamp(2, 6)
}

/// 进程级一次性初始化全局 Rayon 线程池，将其收敛至 `clamp(N_CPU / 2, 2, 6)`，
/// 避免默认按全逻辑核数（16~32 线程）衍生与 Qt RHI / ThumbScheduler / Tokio 争抢 CPU 与峰值内存。
pub fn init_global_rayon_pool() -> usize {
    use std::sync::OnceLock;
    static RAYON_THREADS: OnceLock<usize> = OnceLock::new();
    *RAYON_THREADS.get_or_init(|| {
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let threads = (cpus / 2).clamp(2, 6);
        let _ = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("miaopic-rayon-{i}"))
            .build_global();
        rayon::current_num_threads()
    })
}

/// 查询当前系统总物理内存（字节）。失败时安全回落 16 GiB。
pub fn detect_system_memory_bytes() -> u64 {
    const FALLBACK_16G: u64 = 16 * 1024 * 1024 * 1024;
    #[cfg(windows)]
    {
        // MEMORYSTATUSEX 仅依赖 kernel32!GlobalMemoryStatusEx，免增 windows-sys 特性依赖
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
        let mut st = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        let ok = unsafe { GlobalMemoryStatusEx(&mut st) };
        if ok != 0 && st.ull_total_phys > 0 {
            return st.ull_total_phys;
        }
    }
    FALLBACK_16G
}

#[cfg(test)]
#[path = "thumb_policy_tests.rs"]
mod tests;
