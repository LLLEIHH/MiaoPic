//! 媒体管线（Tier 1 纯 Rust 通道）。
//!
//! ## 模块职责
//!
//! | 模块 | 职责 |
//! |---|---|
//! | [`format`] | 扩展名 + 魔数双重格式识别 |
//! | [`psd_header`] | PSD 文件头解析与 **16-bit / CMYK 拦截**（防 panic 防线） |
//! | [`decode`] | 各格式统一解码为 RGBA8 |
//! | [`resize`] | Lanczos3 缩放 + WebP 编码 |
//! | [`cache`] | 两级哈希分片磁盘缓存 + 原子写入 |
//! | [`router`] | 编排上述步骤，对外提供 `thumb` / `preview` |
//!
//! ## 范围边界（Step 0.3a）
//!
//! 本模块**不包含** ImageMagick Sidecar 与 Tier 2 路由。
//! CMYK / 16-bit PSD、PSB、EXR、相机 RAW 等专业格式返回
//! `ERR_UNSUPPORTED_FORMAT` 并附可操作提示，由未来的 Tier 2 插件接管。
//! 详见 `docs/AGENTS.md` 的 Step 0.3a / 0.3b 拆分与 `docs/imagemagick-tier2-plugin.md`。

pub mod cache;
pub mod convert;
pub mod decode;
pub mod format;
pub mod hdr;
pub mod magick;
pub mod palette;
pub mod preview;
pub mod psd;
pub mod psd_header;
pub mod resize;
pub mod router;
pub mod router_hdr;
pub mod thumb_db;
pub mod thumb_engine;
pub mod thumb_generate;
pub mod thumb_lru;
pub mod thumb_policy;
pub mod thumb_pregen;
pub mod thumb_scheduler;
pub mod thumb_shared;
#[cfg(test)]
pub mod testdata;

pub use cache::{CacheKind, CacheStats, CacheStore};
pub use convert::{
    convert_assets_batch, convert_single_image, ConvertBatchError, ConvertBatchReport,
    ConvertBatchRequest, ConvertSingleParams, ConvertSingleResult,
};
pub use decode::DecodedImage;
pub use format::ImageFormat;
pub use hdr::{HdrKind, HdrLinearImage, HdrMetadata, ToneMapOperator};
pub use magick::{MagickOutput, MagickSidecar, MagickStatus};
pub use palette::{extract, PaletteColor, MAX_PALETTE};
pub use preview::PreviewDirectOutcome;
pub use resize::{DEFAULT_PREVIEW_MAX_EDGE, DEFAULT_THUMB_MAX_EDGE, DEFAULT_WEBP_QUALITY};
pub use router::{Router, ThumbOutcome};
pub use thumb_db::{EvictReport, ThumbCacheIndex, ThumbCacheRecord, ThumbDiskStats};
pub use thumb_engine::{
    ThumbEngine, ThumbEngineConfig, ThumbEngineStats, ThumbRequest, ThumbResolveOutput,
    ThumbUpgradeEvent, DEFAULT_DISK_QUOTA_MB,
};
pub use thumb_lru::{CachedThumbPixels, ThumbMemKey, ThumbMemoryLru, ThumbMemoryStats};
pub use thumb_policy::{
    config_for_tier, init_global_rayon_pool, plan_thumb_geometry, quantize_disk_bucket,
    should_skip_disk_thumb, DisplayTier, SourceCropRect, ThumbGeometryPlan, ThumbTier,
    WebpThumbConfig, STANDARD_BUCKETS,
};
pub use thumb_pregen::BgPregenStats;
pub use thumb_scheduler::{SchedulerStats, ThumbPriority, ThumbScheduler};
pub use thumb_shared::{SharedCacheStats, SHARED_NAS_THUMB_BUCKET};
