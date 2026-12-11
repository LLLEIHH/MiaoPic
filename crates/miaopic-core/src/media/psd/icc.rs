//! CMYK ICC Profile 发现与校验（优先 PSD 内嵌 → `ColorCore` 3 层兜底：用户导入 → 系统只读发现 → 内置 CC0-1.0）。

use std::borrow::Cow;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use crate::color_core::{self, ColorCore};

/// 内置默认自由 CMYK ICC Profile（`CGATS001Compat-v2-micro.icc`，8.3 KB，CC0-1.0，严格符合 GPL-3.0）。
pub const BUILTIN_CMYK_ICC: &[u8] = color_core::BUILTIN_FREE_CMYK_ICC;

pub const LIGHTWEIGHT_ICC_NAME: &str = "CGATS001Compat-v2-micro.icc";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IccError {
    Missing(String),
    Invalid(String),
}

impl std::fmt::Display for IccError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(m) => write!(f, "缺少 CMYK ICC profile: {m}"),
            Self::Invalid(m) => write!(f, "CMYK ICC profile 无效: {m}"),
        }
    }
}

static RESOLVED_ICC: OnceLock<Cow<'static, [u8]>> = OnceLock::new();

/// 获取默认 CMYK Profile 静态字节切片（用于旧测试与只读引用，永不为空）。
/// 运行时热切换后的当前生效 CMYK Profile 请使用 [`active_cmyk_icc`]。
pub fn default_cmyk_icc() -> &'static [u8] {
    RESOLVED_ICC
        .get_or_init(|| {
            if let Ok(p) = std::env::var("MIAOPIC_CMYK_ICC") {
                if let Ok(data) = std::fs::read(Path::new(&p)) {
                    if !data.is_empty() && validate_cmyk_profile(&data).is_ok() {
                        return Cow::Owned(data);
                    }
                }
            }
            Cow::Borrowed(BUILTIN_CMYK_ICC)
        })
        .as_ref()
}

/// 获取 `ColorCore` 当前激活的默认 CMYK Profile（支持系统只读发现与用户偏好热切换）。
pub fn active_cmyk_icc() -> Arc<[u8]> {
    ColorCore::global().active_cmyk_bytes()
}

/// 优先 PSD 有效内嵌 ICC，否则回退 [`default_cmyk_icc`]。
pub fn pick_cmyk_icc(embedded: Option<&[u8]>) -> &[u8] {
    match embedded.filter(|icc| !icc.is_empty() && validate_cmyk_profile(icc).is_ok()) {
        Some(icc) => icc,
        None => default_cmyk_icc(),
    }
}

/// 使用纯 Rust `moxcms` 线程安全校验 ICC 是否为有效 CMYK Profile。
pub fn validate_cmyk_profile(bytes: &[u8]) -> Result<(), IccError> {
    color_core::icc_store::validate_cmyk_profile(bytes)
        .map(|_| ())
        .map_err(IccError::Invalid)
}

#[cfg(test)]
#[path = "icc_tests.rs"]
mod tests;
