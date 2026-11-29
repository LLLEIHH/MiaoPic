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
pub mod decode;
pub mod format;
pub mod hdr;
pub mod magick;
pub mod palette;
pub mod psd;
pub mod psd_header;
pub mod resize;
pub mod router;
pub mod router_hdr;
#[cfg(test)]
pub mod testdata;

pub use cache::{CacheKind, CacheStats, CacheStore};
pub use decode::DecodedImage;
pub use format::ImageFormat;
pub use hdr::{HdrKind, HdrLinearImage, HdrMetadata, ToneMapOperator};
pub use magick::{MagickOutput, MagickSidecar, MagickStatus};
pub use palette::{extract, PaletteColor, MAX_PALETTE};
pub use resize::{DEFAULT_PREVIEW_MAX_EDGE, DEFAULT_THUMB_MAX_EDGE, DEFAULT_WEBP_QUALITY};
pub use router::{Router, ThumbOutcome};
