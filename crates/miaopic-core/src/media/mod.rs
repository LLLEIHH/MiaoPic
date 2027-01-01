//! 媒体管线（L1/L2 原生纯 Rust 通道 + L3 动态编解码插件扩展）。
//!
//! ## 模块职责
//!
//! | 模块 | 职责 |
//! |---|---|
//! | [`format`] | 扩展名 + 魔数双重格式识别 |
//! | [`psd`] | PSD/PSB 文件头解析、流式平面解码与色彩转换 |
//! | [`decode`] | 各格式统一解码为 RGBA8 |
//! | [`l3_host`] / [`l3_dispatch`] | L3 常驻动态编解码插件宿主与调度（C ABI v2） |
//! | [`resize`] | Lanczos3 缩放 + WebP 编码 |
//! | [`cache`] | 两级哈希分片磁盘缓存 + 原子写入 |
//! | [`router`] / [`router_hdr`] | 导入分析、直出预览与线性 HDR/广色域解码 |

pub mod anim;
mod anim_backends;
pub mod asset_enrich;
pub mod cache;
pub mod container;
pub mod convert;
mod convert_encode;
pub mod crop;
pub mod decode;
mod decode_color;
pub mod eps;
pub mod format;
pub mod gs_pipe;
pub mod hdr;
pub mod hdr_export;
pub mod l3_dispatch;
pub mod l3_host;
pub mod lossless_ops;
mod lossless_rotate;
pub mod mem_budget;
pub mod palette;
pub mod pdf_ai;
pub mod preview;
pub mod psd;
pub mod qoi;
pub mod resize;
pub mod router;
pub mod router_hdr;
pub mod sample_pixel;
pub mod thumb_db;
pub mod thumb_engine;
pub mod thumb_generate;
pub mod thumb_lru;
pub mod thumb_policy;
pub mod thumb_pregen;
pub mod thumb_scheduler;
pub mod thumb_shared;
mod tile_codecs;
pub mod tile_engine;
pub mod track_b;
mod track_b_raster;
pub mod video;
#[cfg(test)]
mod phase2_tests;
#[cfg(test)]
mod phase3_tests;
#[cfg(test)]
mod phase4_tests;
#[cfg(test)]
mod phase5_tests;
#[cfg(test)]
pub mod testdata;

pub use cache::{CacheKind, CacheStats, CacheStore};
pub use convert::{
    convert_assets_batch, convert_single_image, ConvertBatchError, ConvertBatchReport,
    ConvertBatchRequest, ConvertSingleParams, ConvertSingleResult,
};
pub use crop::{crop_rgba8, render_bytes_region_png, render_file_region_png, NormalizedCropRect};
pub use decode::DecodedImage;
pub use format::ImageFormat;
pub use hdr::{HdrKind, HdrLinearImage, HdrMetadata, LinearColorSpace, ToneMapOperator};
pub use hdr_export::ExportColorSpace;
pub use l3_dispatch::classify_ui_graphics_chroma_444;
pub use l3_host::{L3CodecInfo, L3HostStatus, L3RejectedCodec};
pub use lossless_ops::ScrubOptions;
pub use mem_budget::{
    global_budget, global_preview_budget, global_thumb_fg_budget, global_transcode_budget,
    precheck_image_header_64k, BudgetPool, HeaderPrecheck, PixelByteBudget,
};
pub use palette::{extract, PaletteColor, MAX_PALETTE};
pub use preview::PreviewDirectOutcome;
pub use resize::{DEFAULT_PREVIEW_MAX_EDGE, DEFAULT_THUMB_MAX_EDGE, DEFAULT_WEBP_QUALITY};
pub use router::Router;
pub use router_hdr::{
    decode_hdr_preview, decode_hdr_preview_cancellable, decode_hdr_preview_frame_cancellable,
    HdrPreviewFrame,
};
pub use thumb_db::{EvictReport, ThumbCacheIndex, ThumbCacheRecord, ThumbDiskStats};
pub use thumb_engine::{
    ThumbEngine, ThumbEngineConfig, ThumbEngineStats, ThumbRequest, ThumbResolveOutput,
    ThumbUpgradeEvent, DEFAULT_DISK_QUOTA_MB,
};
pub use thumb_lru::{CachedThumbPixels, ThumbMemKey, ThumbMemoryLru, ThumbMemoryStats, ThumbWebpLru};
pub use thumb_policy::{
    config_for_tier, init_global_rayon_pool, normalize_storage_bucket, plan_thumb_geometry,
    quantize_disk_bucket, should_skip_disk_thumb, DisplayTier, SourceCropRect, ThumbGeometryPlan,
    ThumbTier, WebpThumbConfig, LEGACY_DISK_BUCKET_1024, STANDARD_BUCKETS,
};
pub use thumb_pregen::BgPregenStats;
pub use thumb_scheduler::{SchedulerStats, ThumbPriority, ThumbScheduler};
pub use thumb_shared::{SharedCacheStats, SHARED_NAS_THUMB_BUCKET};
