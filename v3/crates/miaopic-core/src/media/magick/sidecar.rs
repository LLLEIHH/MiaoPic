//! 受控 ImageMagick Sidecar 调度器（Step 0.3b）。
//!
//! 关键工程防线（对齐 `docs/imagemagick-tier2-plugin.md §三 & §四`）：
//! 1. `tokio::sync::Semaphore` 严格限流（1~4，默认 2），严禁直接丢进 Rayon 满核引发 OOM；
//! 2. `MAGICK_CONFIGURE_PATH` 强制指向受控 `policy.xml` 目录；
//! 3. `-auto-orient` 置于 `-write info:-` 之前，单次进程同时获取修正后元数据与 WebP 缩略图；
//! 4. Windows 下启用 `CREATE_NO_WINDOW`（`0x08000000`）防止 CMD 闪窗；
//! 5. `KillOnDrop` + 超时熔断，确保高速切图取消或畸形文件时立刻强杀并清理 `.part`；
//! 6. 原子 `rename` 落盘，缓存目录永不残留半截损坏 `.webp`。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use parking_lot::Mutex;
use tokio::sync::Semaphore;

use crate::error::{MiaoError, MiaoResult};

use super::discovery::{format_long_path, needs_frame_zero, DiscoverySource, MagickLocation};
use super::policy::ensure_policy_dir;

/// 默认最大并发 Sidecar 数（推荐 2~3，避免与 Tier 1 抢内存）。
pub const DEFAULT_MAX_CONCURRENCY: usize = 2;
/// 默认单文件解码超时时间（秒）。
pub const DEFAULT_TIMEOUT_SECS: u64 = 15;

/// ImageMagick 单次调用产出的原始元信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MagickOutput {
    pub natural_width: u32,
    pub natural_height: u32,
    /// 归一化色彩模式：`'RGB'` | `'CMYK'` | `'GRAYSCALE'` | `'LAB'`
    pub color_mode: String,
    pub bit_depth: u8,
}

/// 受控 ImageMagick Sidecar 实例。
#[derive(Debug)]
pub struct MagickSidecar {
    bin_path: PathBuf,
    source: DiscoverySource,
    config_dir: PathBuf,
    srgb_icc_path: Option<PathBuf>,
    max_concurrency: usize,
    limiter: Arc<Semaphore>,
}

/// RAII 强杀守卫：当 Future 被取消（Lightbox 快速翻图）或超时提前返回时，
/// 立刻终止仍在运行的 `magick` 子进程，防止僵尸进程占满机械硬盘 IO。
pub(crate) struct KillOnDrop {
    child: Arc<Mutex<Option<Child>>>,
}

impl KillOnDrop {
    pub(crate) fn new(child: Arc<Mutex<Option<Child>>>) -> Self {
        Self { child }
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.lock().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl MagickSidecar {
    /// 从已发现的 [`MagickLocation`] 构造受控调度器，并确保 `policy.xml` 就绪。
    pub fn from_location(loc: MagickLocation, max_concurrency: usize) -> MiaoResult<Self> {
        let clamped = max_concurrency.clamp(1, 4);
        let config_dir = ensure_policy_dir(loc.config_dir.as_deref())?;
        Ok(Self {
            bin_path: loc.bin_path,
            source: loc.source,
            config_dir,
            srgb_icc_path: loc.srgb_icc_path.filter(|p| p.is_file()),
            max_concurrency: clamped,
            limiter: Arc::new(Semaphore::new(clamped)),
        })
    }

    pub fn bin_path(&self) -> &Path {
        &self.bin_path
    }

    pub fn source(&self) -> DiscoverySource {
        self.source
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn max_concurrency(&self) -> usize {
        self.max_concurrency
    }

    pub(crate) fn limiter(&self) -> &Arc<Semaphore> {
        &self.limiter
    }

    /// 构造单次 `magick` 调用的参数列表（纯函数，便于单测直接校验 6 个避坑点）。
    pub fn build_args(
        &self,
        source_path: &Path,
        ext: &str,
        temp_part: &Path,
        max_edge: u32,
        timeout_secs: u64,
    ) -> Vec<String> {
        let formatted_src = format_long_path(source_path);
        let input_arg = if needs_frame_zero(ext) {
            format!("{formatted_src}[0]")
        } else {
            formatted_src
        };

        let mut args = vec![
            "-limit".to_string(),
            "memory".to_string(),
            "512MiB".to_string(),
            "-limit".to_string(),
            "thread".to_string(),
            "2".to_string(),
            "-limit".to_string(),
            "time".to_string(),
            timeout_secs.to_string(),
            input_arg,
            "-auto-orient".to_string(),
            "-format".to_string(),
            "%w,%h,%[colorspace],%[depth]\\n".to_string(),
            "-write".to_string(),
            "info:-".to_string(),
        ];

        // 优先用标准 sRGB ICC profile 走 LCMS2 色彩管理；缺失时回落 -colorspace sRGB
        if let Some(icc) = &self.srgb_icc_path {
            args.push("-profile".to_string());
            args.push(icc.to_string_lossy().into_owned());
        } else {
            args.push("-colorspace".to_string());
            args.push("sRGB".to_string());
        }

        args.extend([
            "-thumbnail".to_string(),
            format!("{max_edge}x{max_edge}>"),
            "-define".to_string(),
            "webp:method=4".to_string(),
            "-quality".to_string(),
            "82".to_string(),
            format!("webp:{}", temp_part.display()),
        ]);

        args
    }

    /// 异步执行一次受控 ImageMagick 缩略图/预览图生成，同时返回原始元数据。
    pub async fn generate_webp(
        &self,
        source_path: &Path,
        ext: &str,
        target_webp: &Path,
        max_edge: u32,
        timeout_secs: u64,
    ) -> MiaoResult<MagickOutput> {
        let _permit = self
            .limiter
            .acquire()
            .await
            .map_err(|_| MiaoError::Unknown("ImageMagick 并发限流器已关闭".into()))?;

        if let Some(parent) = target_webp.parent() {
            fs::create_dir_all(parent)?;
        }

        let temp_part = unique_part_path(target_webp);
        let args = self.build_args(source_path, ext, &temp_part, max_edge, timeout_secs);

        let mut cmd = Command::new(&self.bin_path);
        cmd.env("MAGICK_CONFIGURE_PATH", &self.config_dir)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW：禁止弹出 CMD 闪窗

        let mut child = cmd.spawn().map_err(|e| {
            let _ = fs::remove_file(&temp_part);
            MiaoError::DecodeFailed(format!("启动 ImageMagick Sidecar 失败: {e}"))
        })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let shared_child = Arc::new(Mutex::new(Some(child)));
        let _kill_guard = KillOnDrop {
            child: Arc::clone(&shared_child),
        };

        let wait_limit = Duration::from_secs(timeout_secs.saturating_add(2).max(1));
        let waiter_child = Arc::clone(&shared_child);
        let src_display = source_path.display().to_string();

        let wait_task = tokio::task::spawn_blocking(move || {
            wait_with_deadline(waiter_child, stdout_pipe, stderr_pipe, wait_limit, timeout_secs, &src_display)
        });

        let (status, stdout_str, stderr_str) = match wait_task.await {
            Ok(Ok(res)) => res,
            Ok(Err(e)) => {
                let _ = fs::remove_file(&temp_part);
                return Err(e);
            }
            Err(join_err) => {
                let _ = fs::remove_file(&temp_part);
                return Err(MiaoError::Unknown(format!(
                    "ImageMagick 等待任务异常终止: {join_err}"
                )));
            }
        };

        if !status.success() {
            let _ = fs::remove_file(&temp_part);
            return Err(MiaoError::DecodeFailed(format!(
                "ImageMagick 解码失败（exit={status}）：{}",
                stderr_str.trim()
            )));
        }

        let meta = parse_stdout_meta(&stdout_str)?;

        if target_webp.exists() {
            let _ = fs::remove_file(target_webp);
        }
        if let Err(e) = fs::rename(&temp_part, target_webp) {
            let _ = fs::remove_file(&temp_part);
            return Err(MiaoError::from(e));
        }

        Ok(meta)
    }

    /// 同步桥接入口：供 `Router::thumb` / `Router::preview`（运行在 `spawn_blocking` 中）调用。
    pub fn generate_webp_blocking(
        &self,
        source_path: &Path,
        ext: &str,
        target_webp: &Path,
        max_edge: u32,
        timeout_secs: u64,
    ) -> MiaoResult<MagickOutput> {
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => handle.block_on(self.generate_webp(
                source_path,
                ext,
                target_webp,
                max_edge,
                timeout_secs,
            )),
            Err(_) => {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| MiaoError::Unknown(format!("创建临时 tokio 运行时失败: {e}")))?;
                rt.block_on(self.generate_webp(
                    source_path,
                    ext,
                    target_webp,
                    max_edge,
                    timeout_secs,
                ))
            }
        }
    }
}

pub(crate) fn wait_with_deadline(
    shared_child: Arc<Mutex<Option<Child>>>,
    stdout_pipe: Option<std::process::ChildStdout>,
    stderr_pipe: Option<std::process::ChildStderr>,
    deadline: Duration,
    timeout_secs: u64,
    src_display: &str,
) -> MiaoResult<(std::process::ExitStatus, String, String)> {
    // 后台线程并发排空 stdout/stderr，避免子进程写满管道缓冲造成死锁
    let out_handle = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut p) = stdout_pipe {
            let _ = p.read_to_string(&mut s);
        }
        s
    });
    let err_handle = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut p) = stderr_pipe {
            let _ = p.read_to_string(&mut s);
        }
        s
    });

    let started = Instant::now();
    loop {
        let maybe_status = {
            let mut guard = shared_child.lock();
            match guard.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(st)) => {
                        let _ = guard.take();
                        Some(Ok(st))
                    }
                    Ok(None) => None,
                    Err(e) => {
                        let _ = guard.take();
                        Some(Err(MiaoError::from(e)))
                    }
                },
                None => {
                    return Err(MiaoError::Cancelled("ImageMagick 解码任务已取消".into()));
                }
            }
        };

        if let Some(res) = maybe_status {
            let status = res?;
            let stdout_str = out_handle.join().unwrap_or_default();
            let stderr_str = err_handle.join().unwrap_or_default();
            return Ok((status, stdout_str, stderr_str));
        }

        if started.elapsed() >= deadline {
            if let Some(mut child) = shared_child.lock().take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            return Err(MiaoError::DecodeFailed(format!(
                "ImageMagick 解码超时熔断（>{timeout_secs}s）：{src_display}"
            )));
        }

        std::thread::sleep(Duration::from_millis(25));
    }
}

/// 解析 `-format "%w,%h,%[colorspace],%[depth]\n" -write info:-` 的首行输出。
pub fn parse_stdout_meta(stdout: &str) -> MiaoResult<MagickOutput> {
    let line = stdout
        .lines()
        .find(|l| !l.trim().is_empty())
        .ok_or_else(|| MiaoError::DecodeFailed("ImageMagick 未输出任何元数据".into()))?;
    let parts: Vec<&str> = line.trim().split(',').collect();
    if parts.len() < 4 {
        return Err(MiaoError::DecodeFailed(format!(
            "ImageMagick 元数据格式异常: {line:?}"
        )));
    }

    let natural_width: u32 = parts[0].trim().parse().map_err(|_| {
        MiaoError::DecodeFailed(format!("ImageMagick 宽度解析失败: {:?}", parts[0]))
    })?;
    let natural_height: u32 = parts[1].trim().parse().map_err(|_| {
        MiaoError::DecodeFailed(format!("ImageMagick 高度解析失败: {:?}", parts[1]))
    })?;
    if natural_width == 0 || natural_height == 0 {
        return Err(MiaoError::DecodeFailed(format!(
            "ImageMagick 返回非法尺寸: {natural_width}×{natural_height}"
        )));
    }

    let color_mode = match parts[2].trim().to_ascii_uppercase().as_str() {
        "CMYK" => "CMYK",
        "GRAY" | "GRAYSCALE" => "GRAYSCALE",
        "CIELAB" | "LAB" => "LAB",
        _ => "RGB",
    };
    let bit_depth: u8 = parts[3].trim().parse().unwrap_or(8);

    Ok(MagickOutput {
        natural_width,
        natural_height,
        color_mode: color_mode.to_string(),
        bit_depth,
    })
}

pub(crate) fn unique_part_path(target_webp: &Path) -> PathBuf {
    let mut os = target_webp.as_os_str().to_os_string();
    let nonce = crate::db::ids::new_id();
    os.push(format!(".{nonce}.part"));
    PathBuf::from(os)
}
