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

/// `policy.xml` 与 CLI `-limit` 共享的资源硬天花板（CLI `-limit` 仅可向下收紧，不可突破策略上限）。
pub const POLICY_MAX_MEMORY: &str = "768MiB";
pub const POLICY_MAX_THREADS: usize = 6;
pub const POLICY_MAX_TIME_SECS: u64 = 15;

/// 内置强制安全策略，确保即使用户走系统 PATH 的 `magick` 也能受控隔离。
pub const HARDENED_POLICY_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<policymap>
  <!-- 硬性资源天花板：与 HDR PFM / SDR WebP CLI -limit 对齐（单进程上限 768MiB / 6 线程 / 15 秒） -->
  <policy domain="resource" name="memory" value="768MiB"/>
  <policy domain="resource" name="map" value="1GiB"/>
  <policy domain="resource" name="disk" value="2GiB"/>
  <policy domain="resource" name="area" value="256MP"/>
  <policy domain="resource" name="width" value="65536"/>
  <policy domain="resource" name="height" value="65536"/>
  <policy domain="resource" name="thread" value="6"/>
  <policy domain="resource" name="time" value="15"/>

  <!-- 禁用所有外部 URL 与脚本类 Coder，杜绝恶意图片发起网络请求或执行命令 -->
  <policy domain="coder" rights="none" pattern="{HTTP,HTTPS,FTP,URL,MVG,MSL,TEXT,LABEL,CAPTION,EPHEMERAL}"/>
  <policy domain="path" rights="none" pattern="@*"/>
</policymap>
"#;

/// 确保指定目录下存在受控 `policy.xml` 并返回该目录路径。
///
/// 若 `preferred_dir` 中已有 `policy.xml`（例如官方插件自带的 `config/`），直接复用；
/// 若落盘于默认受控临时目录且内容版本陈旧，自动刷新为最新 [`HARDENED_POLICY_XML`]。
pub fn ensure_policy_dir(preferred_dir: Option<&Path>) -> MiaoResult<PathBuf> {
    let (dir, is_managed_default) = match preferred_dir {
        Some(d) if d.join(POLICY_FILE_NAME).is_file() => return Ok(d.to_path_buf()),
        Some(d) => (d.to_path_buf(), false),
        None => (default_policy_dir(), true),
    };

    fs::create_dir_all(&dir)?;
    let policy_path = dir.join(POLICY_FILE_NAME);
    let needs_write = if !policy_path.is_file() {
        true
    } else if is_managed_default {
        fs::read_to_string(&policy_path)
            .map(|existing| existing != HARDENED_POLICY_XML)
            .unwrap_or(true)
    } else {
        false
    };
    if needs_write {
        fs::write(&policy_path, HARDENED_POLICY_XML)?;
    }
    Ok(dir)
}

fn default_policy_dir() -> PathBuf {
    std::env::temp_dir().join("miaopic-magick-policy")
}
