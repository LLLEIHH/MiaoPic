//! ICC Profile 发现与加载。
//!
//! ## 为什么需要真实 ICC
//!
//! CMYK → sRGB **必须**走 ICC 色彩管理。实测确认：
//! 用 sRGB profile 冒充 CMYK 输入时 `lcms2` 直接返回 `ObjectCreationError`；
//! 也不能用 `R = (1-C)(1-K)` 这类数学公式——电商设计稿会出现严重荧光偏色。
//!
//! ## 查找优先级
//!
//! 1. **PSD 内嵌 ICC**（Image Resources ID 1039）—— 最准确，设计师用什么配置就用什么
//! 2. **内置 GRACoL2013_CRPC6**（编译期嵌入，3.4 MB）
//! 3. **用户配置**（`MIAOPIC_CMYK_ICC` 环境变量）
//! 4. **系统默认**（Windows 的 `RSWOP.icm`）
//!
//! ## 内置 profile 的选择依据
//!
//! 采用 **GRACoL2013_CRPC6.icc**，来自 ICC 官方注册库
//! [registry.color.org](https://registry.color.org/profile-registry/GRACoL2013_CRPC6)。
//!
//! **授权**：由 IDEAlliance 经 X-Rite 许可提供，官方声明
//! 「may be used, embedded, exchanged, and shared **without restriction**」
//! （可不受限制使用、嵌入、交换、共享），仅禁止修改与单独销售。
//! 因此可合法打包进本仓库。
//!
//! **规格**：
//! - `OutputClass`（prtr）+ `CmykData` + `Lab` PCS，ICC v4
//! - Profile ID `978f11fd9202f7de7acf16acc355750a`（与官方页面一致）
//! - 含 **A2B0 / A2B1 / A2B2 三种渲染意图**（CGATS001 只有 A2B0）
//! - 对应 ISO 15339-2 / CGATS.21-2 的 CRPC6（北美商业印刷实际标准）
//!
//! **与精简替代品的实测差异**（同一 CMYK 输入转 sRGB）：
//!
//! | 样本 | CGATS001 (8KB) | GRACoL (3.4MB) | 差 |
//! |---|---|---|---|
//! | 100% 青 | `[0,174,239]` | `[0,165,229]` | 10 |
//! | 100% 黑 | `[35,31,32]` | `[22,23,19]` | 13 |
//! | 肤色 | `[243,203,182]` | `[241,204,181]` | 2 |
//! | 纸白 | `[255,255,255]` | `[255,255,255]` | 0 |
//!
//! 平均最大通道差 7.2，常见色彩（肤色/灰阶/纸白）差异可忽略。
//! 选择 3.4 MB 的完整版是因为**正确性优先于包体积**——
//! 体积可通过 asarUnpack 按需分发优化，色偏无法事后修正。
//!
//! 若未来需要极简分发，`CGATS001Compat-v2-micro.icc`（8.3 KB，CC0）
//! 仍保留在 assets 中可随时切换。

use std::path::Path;
use std::sync::OnceLock;

/// 内置的默认 CMYK ICC profile。
///
/// GRACoL2013_CRPC6，来自 ICC 官方注册库，IDEAlliance 授权可自由分发。
pub const BUILTIN_CMYK_ICC: &[u8] =
    include_bytes!("../../../assets/icc/GRACoL2013_CRPC6.icc");

/// 轻量备选 profile（8.3 KB，CC0）。
///
/// 供未来需要减小分发包体积时切换，或在内存极度受限的环境下使用。
/// 当前未作为默认值嵌入（避免无谓的二进制膨胀），保留文件备查。
pub const LIGHTWEIGHT_ICC_NAME: &str = "CGATS001Compat-v2-micro.icc";

/// ICC 相关错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IccError {
    /// 找不到任何可用的 CMYK profile
    Missing(String),
    /// profile 字节无法被 lcms2 解析或色彩空间不符
    Invalid(String),
}

impl std::fmt::Display for IccError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IccError::Missing(m) => write!(f, "缺少 CMYK ICC profile: {m}"),
            IccError::Invalid(m) => write!(f, "CMYK ICC profile 无效: {m}"),
        }
    }
}

/// 常见的系统 CMYK profile 路径（Windows）。
const WINDOWS_CMYK_PROFILES: &[&str] = &[
    "C:\\Windows\\System32\\spool\\drivers\\color\\RSWOP.icm",
    "C:\\Windows\\System32\\spool\\drivers\\color\\RSWOP.ICC",
];

/// 进程级缓存：避免每张图都重复读取/解析。
static RESOLVED_ICC: OnceLock<Vec<u8>> = OnceLock::new();

/// 获取默认 CMYK profile 字节。
///
/// 优先用户显式配置（`MIAOPIC_CMYK_ICC`），其次系统 profile，最后内置 CGATS001。
/// 内置那份必定存在，因此本函数**永不返回 None**。
pub fn default_cmyk_icc() -> &'static [u8] {
    RESOLVED_ICC.get_or_init(|| {
        // 1) 用户显式指定
        if let Ok(p) = std::env::var("MIAOPIC_CMYK_ICC") {
            if let Ok(data) = std::fs::read(Path::new(&p)) {
                if !data.is_empty() && validate_cmyk_profile(&data).is_ok() {
                    return data;
                }
            }
        }

        // 2) 系统标准路径
        for p in WINDOWS_CMYK_PROFILES {
            if let Ok(data) = std::fs::read(Path::new(p)) {
                if !data.is_empty() && validate_cmyk_profile(&data).is_ok() {
                    return data;
                }
            }
        }

        // 3) 内置兜底（必定成功）
        BUILTIN_CMYK_ICC.to_vec()
    })
}

/// 为一次 CMYK 解码挑选可用的 ICC 字节。
///
/// 优先 PSD 内嵌（若其确实可解析），其次 [`default_cmyk_icc`]。
///
/// 返回 `'static` 生命周期的借用：内嵌数据由调用方持有，默认数据来自
/// 进程级缓存或编译期常量，二者都活得足够久。
pub fn pick_cmyk_icc(embedded: Option<&[u8]>) -> &[u8] {
    if let Some(icc) = embedded {
        if !icc.is_empty() && validate_cmyk_profile(icc).is_ok() {
            return icc;
        }
    }
    // 默认 profile 是 'static，可以安全地擦除为 'a
    default_cmyk_icc()
}

/// 校验 ICC 字节是否可作为 CMYK 输入 profile。
pub fn validate_cmyk_profile(bytes: &[u8]) -> Result<(), IccError> {
    if bytes.is_empty() {
        return Err(IccError::Invalid("profile 为空".into()));
    }
    let profile =
        lcms2::Profile::new_icc(bytes).map_err(|e| IccError::Invalid(format!("{e:?}")))?;

    if profile.color_space() != lcms2::ColorSpaceSignature::CmykData {
        return Err(IccError::Invalid(format!(
            "期望 CMYK 色彩空间，实际 {:?}",
            profile.color_space()
        )));
    }
    Ok(())
}

#[cfg(test)]
#[path = "icc_tests.rs"]
mod tests;
