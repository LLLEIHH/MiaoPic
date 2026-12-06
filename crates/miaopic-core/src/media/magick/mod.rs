//! Tier 2 ImageMagick 兜底通道与受控 Sidecar 调度器（Step 0.3b）。
//!
//! 职责边界（对齐 `AGENTS.md §五 Step 0.3b`）：
//! - 常规格式与标准 PSD（含 8-bit / 16-bit / CMYK）继续走 Tier 1 纯 Rust 通道；
//! - Tier 2 仅承接 Tier 1 明确无法处理的专业/冷门格式（PSB、Lab、32-bit、EXR、HDR、TGA、DDS、
//!   HEIC、相机 RAW、PDF/AI/EPS）及 Tier 1 异常解码失败后的自动回退。

pub mod discovery;
pub mod hdr_bridge;
pub mod policy;
pub mod sidecar;

use std::path::Path;
use std::sync::{Arc, OnceLock};

use parking_lot::RwLock;

use crate::error::MiaoResult;

pub use discovery::{discover_magick, DiscoverySource, MagickLocation};
pub use policy::{ensure_policy_dir, HARDENED_POLICY_XML, POLICY_FILE_NAME};
pub use sidecar::{
    parse_stdout_meta, MagickOutput, MagickSidecar, DEFAULT_MAX_CONCURRENCY, DEFAULT_TIMEOUT_SECS,
};

/// 当前进程内已注册的 Tier 2 状态摘要（供设置页与诊断面板展示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MagickStatus {
    pub available: bool,
    pub bin_path: Option<String>,
    pub source: Option<String>,
    pub config_dir: Option<String>,
    pub max_concurrency: usize,
}

static GLOBAL_SIDECAR: OnceLock<RwLock<Option<Arc<MagickSidecar>>>> = OnceLock::new();

fn slot() -> &'static RwLock<Option<Arc<MagickSidecar>>> {
    GLOBAL_SIDECAR.get_or_init(|| RwLock::new(None))
}

/// 按优先级（用户指定 → 插件自带 → 系统 PATH）发现并注册全局 Tier 2 Sidecar。
pub fn register_global(
    user_path: Option<&Path>,
    plugin_dir: Option<&Path>,
    max_concurrency: Option<usize>,
) -> MiaoResult<MagickStatus> {
    let concurrency = max_concurrency.unwrap_or(DEFAULT_MAX_CONCURRENCY);
    let sidecar = match discover_magick(user_path, plugin_dir) {
        Some(loc) => Some(Arc::new(MagickSidecar::from_location(loc, concurrency)?)),
        None => None,
    };
    *slot().write() = sidecar;
    Ok(global_status())
}

/// 清空已注册的全局 Sidecar（测试或禁用插件时使用）。
pub fn clear_global() {
    *slot().write() = None;
}

/// 获取当前可用的全局 Sidecar 引用。
pub fn current_sidecar() -> Option<Arc<MagickSidecar>> {
    slot().read().clone()
}

/// 读取当前 Tier 2 状态摘要。
pub fn global_status() -> MagickStatus {
    match slot().read().as_ref() {
        Some(s) => MagickStatus {
            available: true,
            bin_path: Some(s.bin_path().to_string_lossy().into_owned()),
            source: Some(s.source().as_str().to_string()),
            config_dir: Some(s.config_dir().to_string_lossy().into_owned()),
            max_concurrency: s.max_concurrency(),
        },
        None => MagickStatus {
            available: false,
            bin_path: None,
            source: None,
            config_dir: None,
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
        },
    }
}

#[cfg(test)]
#[path = "magick_tests.rs"]
mod tests;
