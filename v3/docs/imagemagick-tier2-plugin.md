# ImageMagick集成使用方案

在 Rust 核心引擎（`crates/core-engine`）里实现统一的 **Tier 1 / Tier 2 路由与受控 Sidecar 调度器**，而 ImageMagick 便携二进制文件本身以**官方可选插件**的形式按需下载或随完整版安装包分发。

这样无论你最终选 **Tauri v2** 还是 **Electron + NAPI-RS**，主程序安装包都能保持极轻，且彻底避开 `magick_rust` 在 Windows 下静态链接几十个 C/C++ 动态库的噩梦。

## 一、 总体路由架构：Tier 1 极速通道 + Tier 2 兜底通道

在 `crates/core-engine/src/media/` 中抽象出统一的 `DecodeRouter`，按**格式直达 + 失败回退**两级调度：

Plaintext

```
                        导入 / asset-thumb:// / asset-preview://
                                          │
                                          ▼
                            ┌───────────────────────────┐
                            │   Rust DecodeRouter       │
                            └─────────────┬─────────────┘
                  ┌───────────────────────┴───────────────────────┐
                  ▼ (常规 90% 格式)                                ▼ (专业/冷门 10% 格式)
    ┌───────────────────────────┐                   ┌───────────────────────────┐
    │ Tier 1: 纯 Rust 极速通道   │                   │ Tier 2: ImageMagick 插件   │
    │ Rayon 满核并行 (16 线程)   │ ──解码失败回退──▶  │ Semaphore 限流 (2~3 进程)  │
    │ image + fast_image_resize │                   │ 便携版 magick.exe Sidecar  │
    │ + resvg + lcms2/qcms      │                   │ 独立 policy.xml + 超时熔断  │
    └─────────────┬─────────────┘                   └─────────────┬─────────────┘
                  └───────────────────────┬───────────────────────┘
                                          ▼
                   原子重命名写入 SSD 缓存: cache/<h0:2>/<h2:4>/<hash>.webp
```

### 路由判定规则

- **直走 Tier 1（纯 Rust）**：`jpg`、`jpeg`、`png`、`webp`、`gif`、`bmp`、`svg`、以及结构标准的普通 `tiff` / `psd`（L1 复合预览提取）。

- **直走 Tier 2（ImageMagick）**：`psb`（超大 Photoshop 文件）、`exr`、`hdr`、`tga`、`dds`、`heic`、`heif`、`avif`、`cr2`/`nef`/`arw`/`dng`（相机 RAW）、`ico`、`pdf`/`ai`/`eps`（若本机关联了 Ghostscript）。

- **异常自动回退（Fallback）**：当 Tier 1 遇到非标准压缩的 TIFF（如 JPEG-in-TIFF）、特殊通道的 CMYK PSD 或损坏头部时，不直接报错，而是自动降级交给 Tier 2 再尝试一次；若 Tier 2 未安装或也失败，再返回 `ERR_DECODE_FAILED`。

## 二、 便携版打包、裁剪与安全隔离（Windows 避坑重点）

### 1. 二进制选型与目录裁剪

直接基于官方 **Windows Portable Q8 x64** 版本裁剪（不要选 Q16/HDRI，Q8 内存直接减半、缩略图速度更快），放进插件目录：

Plaintext

```
plugins-official/miaopic.format-imagemagick/
├── manifest.json            # 官方格式插件声明
├── bin/
│   ├── win32-x64/
│   │   └── magick.exe       # 静态便携单文件 (约 15~25 MB，无需散落 DLL)
│   └── darwin-arm64/
│       └── magick
├── config/
│   ├── policy.xml           # 强制资源配额与安全策略
│   └── sRGB2014.icc         # 约 3KB 的标准 sRGB 配置文件（供 CMYK 准确转换）
└── README.md
```

### 2. 强制安全与配额策略（`config/policy.xml`）

调用 `magick` 时，通过环境变量 **`MAGICK_CONFIGURE_PATH`** 指向插件自带的 `config/` 目录，**绝不读取用户系统全局配置**。`policy.xml` 必须做两件事：防内存炸弹、禁高危网络/脚本解码器（防止 ImageTragick 类漏洞）：

XML

```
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
```

## 三、 单次解码同时拿“元数据 + 缩略图”的命令设计

很多人在集成 ImageMagick 时会先跑一次 `magick identify` 拿宽高和色彩模式，再跑一次 `magick` 生成缩略图——遇到一个 500MB 的 PSD/PSB 会被解码两次，极度浪费机械硬盘 IO。

利用 ImageMagick 7 的 **`-write info:-`** 管道特性，**一次进程调用即可同时输出原始元数据和 sRGB WebP 缩略图**：

Bash

```
magick \
  -limit memory 512MiB -limit thread 2 -limit time 15 \
  "\\?\D:\Assets\banner.psd[0]" \
  -auto-orient \
  -format "%w,%h,%[colorspace],%[depth]\n" -write info:- \
  -profile "C:\...\config\sRGB2014.icc" \
  -thumbnail "400x400>" \
  -define webp:method=4 -quality 82 \
  "webp:C:\MiaoPicCache\thumbs\a3\f9\a3f9....webp.part"
```

### 6 个关键参数避坑说明

1. **`[0]` 帧后缀（核心防卡死）**：对 `psd`、`psb`、`tif`、`tiff`、`pdf`、`gif`、`ico` 必须强制拼接 `[0]`，只读顶层合成帧或首页，严禁展开上百个图层。

2. **`-auto-orient` 放在 `-write info:-` 之前**：保证写入 SQLite 的 `natural_width` / `natural_height` 已经是修正过 EXIF 旋转方向的真实展示宽高，避免瀑布流横竖颠倒。

3. **用 `-profile sRGB2014.icc` 替代 `-colorspace sRGB`**：直接 `-colorspace sRGB` 转换 CMYK PSD 会出现荧光偏色；通过内置的 ICC Profile 走 LCMS2 色彩管理才能准确还原电商设计稿颜色。

4. **`400x400>` 的 `>` 号**：表示“仅当原图大于 400px 时才缩小”，小图标不会被打码放大。

5. **Windows 超长路径**：路径前缀统一补 `\\?\` 兼容超过 260 字符的嵌套目录。

6. **先写 `.part` 再原子 `rename`**：防止进程超时被强杀时在 SSD 缓存目录留下半截损坏的 `.webp` 文件。

## 四、 Rust 核心调度实现骨架（防 OOM + 防弹窗 + 秒级取消）

Tier 2 绝对不能直接丢进 Rayon 满核跑（16 个 `magick.exe` 同时开能瞬间吃干 16GB 内存）。必须使用独立的 **`tokio::sync::Semaphore`** 限流（推荐并发上限 `2 ~ 3`），并在 Windows 下隐藏黑框、开启 `kill_on_drop(true)` 以便用户在 Lightbox 高速连翻切图时瞬间强杀过期的预览任务：

Rust

```
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::Semaphore;

pub struct MagickSidecar {
    bin_path: PathBuf,
    config_dir: PathBuf,
    srgb_icc_path: PathBuf,
    /// 严格限制 ImageMagick 并发进程数，避免与 Tier 1 抢内存导致 OOM
    limiter: Arc<Semaphore>,
}

pub struct MagickOutput {
    pub natural_width: u32,
    pub natural_height: u32,
    pub color_mode: String, // 'RGB' | 'CMYK' | 'GRAYSCALE'
    pub bit_depth: u8,
}

impl MagickSidecar {
    pub fn new(plugin_dir: &Path, max_concurrency: usize) -> Self {
        let bin_name = if cfg!(windows) { "bin/win32-x64/magick.exe" } else { "bin/darwin-arm64/magick" };
        let config_dir = plugin_dir.join("config");
        Self {
            bin_path: plugin_dir.join(bin_name),
            srgb_icc_path: config_dir.join("sRGB2014.icc"),
            config_dir,
            limiter: Arc::new(Semaphore::new(max_concurrency.clamp(1, 4))),
        }
    }

    pub async fn generate_webp(
        &self,
        source_path: &Path,
        ext: &str,
        target_webp: &Path,
        max_edge: u32,
        timeout_secs: u64,
    ) -> Result<MagickOutput, String> {
        let _permit = self.limiter.acquire().await.map_err(|_| "Semaphore closed")?;

        // 多图层/多页格式强制只取第 0 帧
        let needs_frame0 = matches!(ext, "psd" | "psb" | "tif" | "tiff" | "pdf" | "gif" | "ico");
        let input_arg = if needs_frame0 {
            format!("{}[0]", source_path.display())
        } else {
            source_path.display().to_string()
        };

        let temp_part = target_webp.with_extension("webp.part");
        let output_arg = format!("webp:{}", temp_part.display());

        let mut cmd = Command::new(&self.bin_path);
        cmd.env("MAGICK_CONFIGURE_PATH", &self.config_dir)
            .args([
                "-limit", "memory", "512MiB",
                "-limit", "thread", "2",
                "-limit", "time", &timeout_secs.to_string(),
                &input_arg,
                "-auto-orient",
                "-format", "%w,%h,%[colorspace],%[depth]\n",
                "-write", "info:-",
                "-profile", &self.srgb_icc_path.to_string_lossy(),
                "-thumbnail", &format!("{0}x{0}>", max_edge),
                "-define", "webp:method=4",
                "-quality", "82",
                &output_arg,
            ])
            // 关键：当用户快速翻图取消 Future 时，立刻强杀 magick 子进程，不占机械硬盘 IO
            .kill_on_drop(true);

        // 关键：Windows 下禁止弹出 CMD 黑色闪窗 (CREATE_NO_WINDOW)
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);

        let output = tokio::time::timeout(Duration::from_secs(timeout_secs + 2), cmd.output())
            .await
            .map_err(|_| "ERR_DECODE_TIMEOUT")?
            .map_err(|e| format!("ERR_SPAWN_MAGICK: {e}"))?;

        if !output.status.success() {
            let _ = tokio::fs::remove_file(&temp_part).await;
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("ERR_DECODE_FAILED: {stderr}"));
        }

        // 原子重命名，确保缓存目录永不出现半截损坏文件
        tokio::fs::rename(&temp_part, target_webp)
            .await
            .map_err(|e| format!("ERR_IO_RENAME: {e}"))?;

        parse_stdout_meta(&String::from_utf8_lossy(&output.stdout))
    }
}

fn parse_stdout_meta(stdout: &str) -> Result<MagickOutput, String> {
    let line = stdout.lines().next().ok_or("Empty metadata from magick")?;
    let parts: Vec<&str> = line.trim().split(',').collect();
    if parts.len() < 4 {
        return Err(format!("Unexpected magick meta: {line}"));
    }
    let color_mode = match parts[2].to_uppercase().as_str() {
        "CMYK" => "CMYK",
        "GRAY" | "GRAYSCALE" => "GRAYSCALE",
        "CIELAB" | "LAB" => "LAB",
        _ => "RGB",
    };
    Ok(MagickOutput {
        natural_width: parts[0].parse().unwrap_or(0),
        natural_height: parts[1].parse().unwrap_or(0),
        color_mode: color_mode.to_string(),
        bit_depth: parts[3].parse().unwrap_or(8),
    })
}
```

### 大图预览（`asset-preview://`）复用说明

在 Lightbox 查看 PSB / EXR / 相机 RAW 时，直接复用同一个 `generate_webp` 方法，把 `max_edge` 设为屏幕长边（如 `2560`）输出到 SSD 临时 LRU 缓存目录 `previewCacheDir`；如果用户连续按 `→` 切图，前一个 HTTP 协议请求中止会直接 Drop 该 Future，`kill_on_drop(true)` 会在毫秒内终止上一张大图的解码进程。

## 五、 以“官方格式扩展插件”形态接入插件系统

将 ImageMagick 封装为官方插件后，既可以作为独立扩展包按需下载，也能复用你定好的 `manifest.json` 契约：

JSON

```
{
  "id": "miaopic.format-imagemagick",
  "name": "全格式增强引擎 (ImageMagick)",
  "version": "1.0.0",
  "description": "提供 PSB、EXR、HDR、TGA、DDS、HEIC、相机 RAW 等专业格式缩略图、高清预览及批量转换能力",
  "license": "GPL-3.0",
  "apiVersion": "1.0",
  "minAppVersion": ">=0.1.0",
  "main": "dist/index.js",
  "permissions": ["library:read", "media:process", "fs:write"],
  "activationEvents": [
    "onFormat:psb",
    "onFormat:exr",
    "onFormat:hdr",
    "onFormat:tga",
    "onFormat:dds",
    "onFormat:heic",
    "onFormat:cr2",
    "onFormat:nef",
    "onFormat:arw",
    "onFormat:dng",
    "onAction:im-batch-convert"
  ],
  "contributes": {
    "formats": [
      {
        "extensions": ["psb", "exr", "hdr", "tga", "dds", "heic", "heif", "cr2", "nef", "arw", "dng"],
        "displayName": "专业设计 / 3D / RAW 图像",
        "supportsThumbnail": true,
        "supportsPreviewer": true
      }
    ],
    "actions": [
      {
        "id": "im-batch-convert",
        "title": "高级批量格式转换 / 尺寸压制",
        "icon": "wand-2",
        "placements": ["contextMenu", "multiSelectBar", "commandPalette"],
        "selection": "any"
      }
    ]
  }
}
```

### 二进制路径发现优先级（兼顾零配置与高阶用户）

Rust 侧启动或激活该插件时，按以下顺序定位 `magick` 可执行文件：

1. **用户在设置页手动指定的路径**（方便有 AI/EPS/PDF 需求或需要 Q16/HDRI 精度的专业用户自行关联本机安装的 ImageMagick + Ghostscript）；

2. **官方插件目录自带的便携版**（`plugins/miaopic.format-imagemagick/bin/...`）；

3. **系统环境变量 `PATH` 中的 `magick`**。

若三者均未找到，则主程序依然完整可用（Tier 1 正常支撑日常 90% 的图库操作），仅在用户导入冷门格式时在底部弹出一条轻量提示：“检测到 EXR/RAW 文件，点击一键安装「全格式增强插件」即可开启预览”。

## 六、 针对 Tauri v2 vs Electron 的微小差异

这套 Rust 侧实现在 **Tauri v2** 和 **Electron (NAPI-RS)** 下有 **95% 的代码完全一致**，仅有两个接入点不同：

- **Electron (NAPI-RS)**：在 `crates/core-engine` 中通过 `#[napi]` 暴露 `register_magick_path(path)`，由 Electron 主进程在扫描完插件清单后把插件路径注入 Rust 引擎。

- **Tauri v2**：Tauri 原生自带 `tauri-plugin-shell` 的 `sidecar` 打包规范（按 target triple 命名，如 `magick-x86_64-pc-windows-msvc.exe`），但做成**可动态下载的外部插件**时，直接沿用上面标准 `tokio::process::Command` 指向插件目录反而比写死在 Tauri `externalBin` 里更灵活。
