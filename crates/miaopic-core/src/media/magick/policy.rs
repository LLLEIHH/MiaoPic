//! ImageMagick `policy.xml` 安全沙箱与资源配额（Step 0.3b）。
//!
//! 对齐 `docs/imagemagick-tier2-plugin.md §二.2`：
//! - 限制单进程内存 512MiB、磁盘 2GiB、像素面积 256MP、线程 2、超时 15s（防内存炸弹）
//! - 禁用 `HTTP/HTTPS/FTP/URL/MVG/MSL/TEXT/LABEL/CAPTION/EPHEMERAL` 与 `@*`（防 ImageTragick）
//! - 调用 `magick` 时通过 `MAGICK_CONFIGURE_PATH` 强制指向本策略目录，绝不读取系统全局配置

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::MiaoResult;

pub const POLICY_FILE_NAME: &str = "policy.xml";

/// 内置强制安全策略，确保即使用户走系统 PATH 的 `magick` 也能受控隔离。
pub const HARDENED_POLICY_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<policymap>
  <!-- 硬性资源天花板：单张畸形图最多占 512MB 内存，15 秒强杀 -->
  <policy domain="resource" name="memory" value="512MiB"/>
  <policy domain="resource" name="map" value="1GiB"/>
  <policy domain="resource" name="disk" value="2GiB"/>
  <policy domain="resource" name="area" value="256MP"/>
  <policy domain="resource" name="width" value="65536"/>
  <policy domain="resource" name="height" value="65536"/>
  <policy domain="resource" name="thread" value="2"/>
  <policy domain="resource" name="time" value="15"/>

  <!-- 禁用所有外部 URL 与脚本类 Coder，杜绝恶意图片发起网络请求或执行命令 -->
  <policy domain="coder" rights="none" pattern="{HTTP,HTTPS,FTP,URL,MVG,MSL,TEXT,LABEL,CAPTION,EPHEMERAL}"/>
  <policy domain="path" rights="none" pattern="@*"/>
</policymap>
"#;

/// 确保指定目录下存在受控 `policy.xml` 并返回该目录路径。
///
/// 若 `preferred_dir` 中已有 `policy.xml`（例如官方插件自带的 `config/`），直接复用；
/// 否则写入内置的 [`HARDENED_POLICY_XML`]。
pub fn ensure_policy_dir(preferred_dir: Option<&Path>) -> MiaoResult<PathBuf> {
    let dir = match preferred_dir {
        Some(d) if d.join(POLICY_FILE_NAME).is_file() => return Ok(d.to_path_buf()),
        Some(d) => d.to_path_buf(),
        None => default_policy_dir(),
    };

    fs::create_dir_all(&dir)?;
    let policy_path = dir.join(POLICY_FILE_NAME);
    if !policy_path.is_file() {
        fs::write(&policy_path, HARDENED_POLICY_XML)?;
    }
    Ok(dir)
}

fn default_policy_dir() -> PathBuf {
    std::env::temp_dir().join("miaopic-magick-policy")
}
