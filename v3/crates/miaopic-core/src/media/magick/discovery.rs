//! ImageMagick 二进制路径发现优先级与 Windows 路径规范化（Step 0.3b）。
//!
//! 发现优先级（对齐 `docs/imagemagick-tier2-plugin.md §五`）：
//! 1. 用户在设置页手动指定的路径 (`user_path`)
//! 2. 官方插件目录自带的便携版 (`<plugin_dir>/bin/<platform>/magick[.exe]`)
//! 3. 系统环境变量 `PATH` 中的 `magick`

use std::path::{Path, PathBuf};

/// 二进制来源，用于设置页诊断展示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoverySource {
    UserConfigured,
    PluginBundled,
    SystemPath,
}

impl DiscoverySource {
    pub fn as_str(self) -> &'static str {
        match self {
            DiscoverySource::UserConfigured => "user_configured",
            DiscoverySource::PluginBundled => "plugin_bundled",
            DiscoverySource::SystemPath => "system_path",
        }
    }
}

/// 发现到的 ImageMagick 完整运行位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MagickLocation {
    pub bin_path: PathBuf,
    pub source: DiscoverySource,
    /// 插件 `config/` 目录（可选；若无则由 `policy::ensure_policy_dir` 落到受控临时目录）
    pub config_dir: Option<PathBuf>,
    /// 标准 sRGB ICC 配置文件路径（可选；存在时优先用 `-profile` 替代 `-colorspace sRGB`）
    pub srgb_icc_path: Option<PathBuf>,
}

/// 按「用户指定 → 插件自带 → 系统 PATH」优先级定位 `magick`。
pub fn discover_magick(
    user_path: Option<&Path>,
    plugin_dir: Option<&Path>,
) -> Option<MagickLocation> {
    let plugin_config = plugin_dir.map(|d| d.join("config"));
    let plugin_icc = plugin_config
        .as_ref()
        .map(|c| c.join("sRGB2014.icc"))
        .filter(|p| p.is_file());

    // 1. 用户手动指定路径
    if let Some(up) = user_path {
        if up.is_file() {
            return Some(MagickLocation {
                bin_path: up.to_path_buf(),
                source: DiscoverySource::UserConfigured,
                config_dir: plugin_config.filter(|d| d.is_dir()),
                srgb_icc_path: plugin_icc,
            });
        }
    }

    // 2. 官方插件目录自带便携版
    if let Some(pdir) = plugin_dir {
        let candidate = pdir.join(bundled_relative_bin());
        if candidate.is_file() {
            return Some(MagickLocation {
                bin_path: candidate,
                source: DiscoverySource::PluginBundled,
                config_dir: plugin_config.filter(|d| d.is_dir()),
                srgb_icc_path: plugin_icc,
            });
        }
    }

    // 3. 系统 PATH
    if let Some(sys_bin) = find_in_path(magick_exe_name()) {
        return Some(MagickLocation {
            bin_path: sys_bin,
            source: DiscoverySource::SystemPath,
            config_dir: plugin_config.filter(|d| d.is_dir()),
            srgb_icc_path: plugin_icc,
        });
    }

    None
}

/// 各平台插件内便携版相对路径。
pub fn bundled_relative_bin() -> &'static str {
    if cfg!(target_os = "windows") {
        "bin/win32-x64/magick.exe"
    } else if cfg!(target_os = "macos") {
        "bin/darwin-arm64/magick"
    } else {
        "bin/linux-x64/magick"
    }
}

fn magick_exe_name() -> &'static str {
    if cfg!(windows) {
        "magick.exe"
    } else {
        "magick"
    }
}

/// 在系统 `PATH` 环境变量中查找可执行文件。
pub fn find_in_path(exe_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let full = dir.join(exe_name);
        if full.is_file() {
            return Some(full);
        }
    }
    None
}

/// 多图层 / 多页格式必须强制追加 `[0]` 帧后缀，防止展开上百个图层导致卡死或 OOM。
pub fn needs_frame_zero(ext: &str) -> bool {
    let e = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    matches!(e.as_str(), "psd" | "psb" | "tif" | "tiff" | "pdf" | "gif" | "ico")
}

/// 将 Windows 绝对路径规范化为 `\\?\` 超长路径格式，避免超过 260 字符时 ImageMagick 打开失败。
///
/// - 已有 `\\?\` 前缀：原样返回
/// - UNC 路径 `\\server\share\...`：转换为 `\\?\UNC\server\share\...`
/// - 盘符路径 `C:\...` 或 `C:/...`：转换为 `\\?\C:\...`
/// - 相对路径或非 Windows：原样返回
pub fn format_long_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        format_windows_extended_path(&raw)
    }
    #[cfg(not(windows))]
    {
        raw.into_owned()
    }
}

/// 跨平台可测的 Windows 超长路径格式化纯函数。
pub fn format_windows_extended_path(raw: &str) -> String {
    if raw.starts_with(r"\\?\") {
        return raw.to_string();
    }
    if let Some(unc) = raw.strip_prefix(r"\\") {
        return format!(r"\\?\UNC\{}", unc.replace('/', r"\"));
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return format!(r"\\?\{}", raw.replace('/', r"\"));
    }
    raw.to_string()
}
