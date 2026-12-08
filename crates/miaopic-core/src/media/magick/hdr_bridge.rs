//! Tier 2 ImageMagick Q16-HDRI 浮点 PFM 桥接（供 AVIF / HEIC / JXL / 复杂 EXR / RAW 线性显影使用）。
//!
//! 性能优化：
//! - 动态释放多线程（`min(CPU核数, 8)`）加速 libheif/dav1d、libjxl 与 OpenEXR 解码；
//! - 使用 `-filter Triangle` 替代高开销 Lanczos 32-bit 浮点重采样；
//! - 通过 stdout 管道 `pfm:-` 零磁盘直传浮点像素，省去每张 4K 图 ~90MB 的临时文件写/读/删 I/O。

use std::io::Read;
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use parking_lot::Mutex;

use crate::error::{MiaoError, MiaoResult};
use crate::plugin::job_object::ProcessIsolationGuard;

use super::discovery::{format_long_path, needs_frame_zero};
use super::policy::{POLICY_MAX_MEMORY, POLICY_MAX_THREADS, POLICY_MAX_TIME_SECS};
use super::sidecar::{normalize_magick_color_mode, MagickGate, MagickOutput, MagickSidecar};

/// 自动选择 ImageMagick 解码线程上限：收敛至 `clamp(N_CPU / 2, 2, POLICY_MAX_THREADS)`，与 `policy.xml` 保持一致。
fn optimal_magick_threads() -> usize {
    thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(2, POLICY_MAX_THREADS))
        .unwrap_or(2)
}

impl MagickSidecar {
    /// 构造零磁盘 stdout `pfm:-` 浮点输出参数（保留 HDRI 完整浮点高光，不做 8-bit 截断）。
    pub fn build_pfm_args(
        &self,
        source_path: &Path,
        ext: &str,
        max_edge: u32,
        timeout_secs: u64,
        raw_linear_develop: bool,
    ) -> Vec<String> {
        let formatted_src = format_long_path(source_path);
        let input_arg = if needs_frame_zero(ext) {
            format!("{formatted_src}[0]")
        } else {
            formatted_src
        };

        let effective_timeout = timeout_secs.min(POLICY_MAX_TIME_SECS);
        let mut args = vec![
            "-limit".to_string(),
            "memory".to_string(),
            POLICY_MAX_MEMORY.to_string(),
            "-limit".to_string(),
            "thread".to_string(),
            optimal_magick_threads().to_string(),
            "-limit".to_string(),
            "time".to_string(),
            effective_timeout.to_string(),
        ];

        // 相机 RAW 线性显影：使用相机白平衡、禁止自动亮化拉爆高光，保留传感器线性高动态范围
        if raw_linear_develop {
            args.extend([
                "-define".to_string(),
                "dng:use-camera-wb=true".to_string(),
                "-define".to_string(),
                "dng:no-auto-bright=true".to_string(),
                "-define".to_string(),
                "dng:output-color=1".to_string(),
            ]);
        }

        args.extend([
            input_arg,
            "-auto-orient".to_string(),
            // 在 -resize 之前将修正方向后的真实原图分辨率、色彩空间与位深输出到 stderr，
            // 杜绝把缩略图尺寸误当作原图分辨率，以及将非 HDR 的 SDR 图误标为 HDR 16-bit
            "-format".to_string(),
            "MIAOPIC_DIMS:%w,%h,%[colorspace],%[depth]\\n".to_string(),
            "-write".to_string(),
            "info:stderr".to_string(),
        ]);

        if max_edge > 0 {
            // Triangle 双线性滤波在 4K 32-bit 浮点缩放上比默认 Lanczos 快 2~3 倍且画质锐利无振铃
            args.extend([
                "-filter".to_string(),
                "Triangle".to_string(),
                "-resize".to_string(),
                format!("{max_edge}x{max_edge}>"),
            ]);
        }

        // 直接将 32-bit 浮点二进制 PFM 输出到 stdout 管道（零临时文件磁盘读写）
        args.extend([
            "-depth".to_string(),
            "32".to_string(),
            "-define".to_string(),
            "quantum:format=floating-point".to_string(),
            "pfm:-".to_string(),
        ]);

        args
    }

    /// 异步调用 ImageMagick 经 stdout 管道输出 32-bit 浮点 PFM 字节与尺寸元数据。
    pub async fn decode_pfm(
        &self,
        source_path: &Path,
        ext: &str,
        max_edge: u32,
        timeout_secs: u64,
        raw_linear_develop: bool,
    ) -> MiaoResult<(Vec<u8>, MagickOutput)> {
        let bin_path = self.bin_path().to_path_buf();
        let config_dir = self.config_dir().to_path_buf();
        let gate = Arc::clone(self.gate());
        let args = self.build_pfm_args(source_path, ext, max_edge, timeout_secs, raw_linear_develop);
        let src_display = source_path.display().to_string();

        tokio::task::spawn_blocking(move || {
            run_decode_pfm_sync(
                &bin_path,
                &config_dir,
                &gate,
                &args,
                &src_display,
                timeout_secs,
                None,
            )
        })
        .await
        .map_err(|join_err| {
            MiaoError::Unknown(format!("ImageMagick HDR 等待任务异常终止: {join_err}"))
        })?
    }

    /// 纯同步入口，供 `Router`（运行在阻塞线程池）直接调用，零 Tokio 运行时开销。
    pub fn decode_pfm_blocking(
        &self,
        source_path: &Path,
        ext: &str,
        max_edge: u32,
        timeout_secs: u64,
        raw_linear_develop: bool,
    ) -> MiaoResult<(Vec<u8>, MagickOutput)> {
        self.decode_pfm_blocking_cancellable(
            source_path,
            ext,
            max_edge,
            timeout_secs,
            raw_linear_develop,
            None,
        )
    }

    /// 支持原子取消令牌的同步 HDR PFM 解码入口：取消时立即终止子进程树并回收输出线程。
    pub fn decode_pfm_blocking_cancellable(
        &self,
        source_path: &Path,
        ext: &str,
        max_edge: u32,
        timeout_secs: u64,
        raw_linear_develop: bool,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<(Vec<u8>, MagickOutput)> {
        let args = self.build_pfm_args(source_path, ext, max_edge, timeout_secs, raw_linear_develop);
        let src_display = source_path.display().to_string();
        run_decode_pfm_sync(
            self.bin_path(),
            self.config_dir(),
            self.gate(),
            &args,
            &src_display,
            timeout_secs,
            cancel,
        )
    }
}

fn run_decode_pfm_sync(
    bin_path: &Path,
    config_dir: &Path,
    gate: &Arc<MagickGate>,
    args: &[String],
    src_display: &str,
    timeout_secs: u64,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<(Vec<u8>, MagickOutput)> {
    let _permit = gate.acquire_cancellable(cancel)?;
    if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return Err(MiaoError::Cancelled("ImageMagick HDR 解码任务已取消".into()));
    }

    let mut cmd = Command::new(bin_path);
    cmd.env("MAGICK_CONFIGURE_PATH", config_dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let mut child = cmd
        .spawn()
        .map_err(|e| MiaoError::DecodeFailed(format!("启动 ImageMagick HDR 解码失败: {e}")))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let (iso_guard, shared_child) = ProcessIsolationGuard::new(child);

    let wait_limit = Duration::from_secs(timeout_secs.saturating_add(2).max(1));
    let (status, pfm_bytes, stderr_str) = wait_binary_stdout_with_deadline(
        iso_guard,
        shared_child,
        stdout_pipe,
        stderr_pipe,
        wait_limit,
        timeout_secs,
        src_display,
        cancel,
    )?;

    if !status.success() {
        return Err(MiaoError::DecodeFailed(format!(
            "ImageMagick HDR 解码失败（exit={status}）：{}",
            stderr_str.trim()
        )));
    }

    let (pfm_w, pfm_h) = parse_pfm_dims(&pfm_bytes)?;
    let meta = parse_stderr_pfm_meta(&stderr_str).unwrap_or_else(|| MagickOutput {
        natural_width: pfm_w,
        natural_height: pfm_h,
        color_mode: "RGB".to_string(),
        bit_depth: 8,
    });

    Ok((pfm_bytes, meta))
}

#[allow(clippy::too_many_arguments)]
fn wait_binary_stdout_with_deadline(
    iso_guard: ProcessIsolationGuard,
    shared_child: Arc<Mutex<Option<Child>>>,
    stdout_pipe: Option<ChildStdout>,
    stderr_pipe: Option<ChildStderr>,
    deadline_dur: Duration,
    timeout_secs: u64,
    src_display: &str,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<(ExitStatus, Vec<u8>, String)> {
    let stdout_thread = thread::spawn(move || {
        let mut buf = Vec::with_capacity(4 * 1024 * 1024);
        if let Some(mut out) = stdout_pipe {
            let _ = out.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_thread = thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut err) = stderr_pipe {
            let _ = err.read_to_string(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            if let Some(mut child) = shared_child.lock().take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            drop(iso_guard);
            let _ = stdout_thread.join();
            let _ = stderr_thread.join();
            return Err(MiaoError::Cancelled("ImageMagick HDR 解码任务已取消".into()));
        }

        let maybe_status = {
            let mut guard = shared_child.lock();
            match guard.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(status)) => {
                        *guard = None;
                        Some(Ok(status))
                    }
                    Ok(None) => None,
                    Err(e) => {
                        *guard = None;
                        Some(Err(MiaoError::DecodeFailed(format!(
                            "轮询 ImageMagick 进程状态失败: {e}"
                        ))))
                    }
                },
                None => {
                    drop(guard);
                    drop(iso_guard);
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    return Err(MiaoError::DecodeFailed(format!(
                        "ImageMagick 子进程已提前中止：{src_display}"
                    )));
                }
            }
        };

        if let Some(res) = maybe_status {
            drop(iso_guard);
            let status = res?;
            let out = stdout_thread.join().unwrap_or_default();
            let err = stderr_thread.join().unwrap_or_default();
            return Ok((status, out, err));
        }

        if start.elapsed() >= deadline_dur {
            if let Some(mut child) = shared_child.lock().take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            drop(iso_guard);
            let _ = stdout_thread.join();
            let _ = stderr_thread.join();
            return Err(MiaoError::DecodeFailed(format!(
                "ImageMagick HDR 解码超时（>{timeout_secs}s）已强杀：{src_display}"
            )));
        }

        thread::sleep(Duration::from_millis(8));
    }
}

fn parse_pfm_dims(pfm: &[u8]) -> MiaoResult<(u32, u32)> {
    let first_nl = pfm
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| MiaoError::DecodeFailed("PFM 管道输出为空或头部截断".into()))?;
    let rest = &pfm[first_nl + 1..];
    let second_nl = rest
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| MiaoError::DecodeFailed("PFM 尺寸行缺失".into()))?;
    let dims = std::str::from_utf8(&rest[..second_nl])
        .map_err(|_| MiaoError::DecodeFailed("PFM 尺寸行非 UTF-8".into()))?;
    let mut parts = dims.split_whitespace();
    let w: u32 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| MiaoError::DecodeFailed("PFM 宽度无效".into()))?;
    let h: u32 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| MiaoError::DecodeFailed("PFM 高度无效".into()))?;
    Ok((w, h))
}

/// 从 ImageMagick stderr 中提取 `-resize` 之前打印的 `MIAOPIC_DIMS:W,H[,Colorspace,Depth]`。
pub(super) fn parse_stderr_pfm_meta(stderr: &str) -> Option<MagickOutput> {
    for line in stderr.lines() {
        if let Some(rest) = line.trim().strip_prefix("MIAOPIC_DIMS:") {
            let mut parts = rest.trim().split(',');
            let w: u32 = parts.next()?.trim().parse().ok()?;
            let h: u32 = parts.next()?.trim().parse().ok()?;
            if w > 0 && h > 0 {
                let color_mode = parts
                    .next()
                    .map(normalize_magick_color_mode)
                    .unwrap_or("RGB")
                    .to_string();
                let bit_depth = parts
                    .next()
                    .and_then(|s| s.trim().parse::<u8>().ok())
                    .filter(|&d| d > 0)
                    .unwrap_or(8);
                return Some(MagickOutput {
                    natural_width: w,
                    natural_height: h,
                    color_mode,
                    bit_depth,
                });
            }
        }
    }
    None
}

/// 从 ImageMagick stderr 中提取 `-resize` 之前打印的 `MIAOPIC_DIMS:W,H` 原图真实分辨率。
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn parse_stderr_natural_dims(stderr: &str) -> Option<(u32, u32)> {
    parse_stderr_pfm_meta(stderr).map(|m| (m.natural_width, m.natural_height))
}
