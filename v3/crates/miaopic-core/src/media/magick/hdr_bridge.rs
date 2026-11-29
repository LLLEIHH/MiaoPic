//! Tier 2 ImageMagick Q16-HDRI 浮点 PFM 桥接（供 AVIF / HEIC / JXL / 复杂 EXR / RAW 线性显影使用）。
//!
//! 性能优化：
//! - 动态释放多线程（`min(CPU核数, 8)`）加速 libheif/dav1d、libjxl 与 OpenEXR 解码；
//! - 使用 `-filter Triangle` 替代高开销 Lanczos 32-bit 浮点重采样；
//! - 通过 stdout 管道 `pfm:-` 零磁盘直传浮点像素，省去每张 4K 图 ~90MB 的临时文件写/读/删 I/O。

use std::io::Read;
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use parking_lot::Mutex;

use crate::error::{MiaoError, MiaoResult};

use super::discovery::{format_long_path, needs_frame_zero};
use super::sidecar::{KillOnDrop, MagickOutput, MagickSidecar};

/// 自动选择 ImageMagick 解码线程上限（避免单核/双核瓶颈，同时防止多任务并发时过度争抢）。
fn optimal_magick_threads() -> usize {
    thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4)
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

        let mut args = vec![
            "-limit".to_string(),
            "memory".to_string(),
            "768MiB".to_string(),
            "-limit".to_string(),
            "thread".to_string(),
            optimal_magick_threads().to_string(),
            "-limit".to_string(),
            "time".to_string(),
            timeout_secs.to_string(),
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
            // 在 -resize 之前将修正方向后的真实原图分辨率输出到 stderr，杜绝把缩略图尺寸误当作原图分辨率
            "-format".to_string(),
            "MIAOPIC_DIMS:%w,%h\\n".to_string(),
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
        let _permit = self
            .limiter()
            .acquire()
            .await
            .map_err(|_| MiaoError::Unknown("ImageMagick 并发限流器已关闭".into()))?;

        let args = self.build_pfm_args(source_path, ext, max_edge, timeout_secs, raw_linear_develop);

        let mut cmd = Command::new(self.bin_path());
        cmd.env("MAGICK_CONFIGURE_PATH", self.config_dir())
            .args(&args)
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
        let shared_child = Arc::new(Mutex::new(Some(child)));
        let _kill_guard = KillOnDrop::new(Arc::clone(&shared_child));

        let wait_limit = Duration::from_secs(timeout_secs.saturating_add(2).max(1));
        let waiter_child = Arc::clone(&shared_child);
        let src_display = source_path.display().to_string();

        let wait_task = tokio::task::spawn_blocking(move || {
            wait_binary_stdout_with_deadline(
                waiter_child,
                stdout_pipe,
                stderr_pipe,
                wait_limit,
                timeout_secs,
                &src_display,
            )
        });

        let (status, pfm_bytes, stderr_str) = match wait_task.await {
            Ok(Ok(res)) => res,
            Ok(Err(e)) => return Err(e),
            Err(join_err) => {
                return Err(MiaoError::Unknown(format!(
                    "ImageMagick HDR 等待任务异常终止: {join_err}"
                )));
            }
        };

        if !status.success() {
            return Err(MiaoError::DecodeFailed(format!(
                "ImageMagick HDR 解码失败（exit={status}）：{}",
                stderr_str.trim()
            )));
        }

        let (pfm_w, pfm_h) = parse_pfm_dims(&pfm_bytes)?;
        let (nat_w, nat_h) = parse_stderr_natural_dims(&stderr_str).unwrap_or((pfm_w, pfm_h));
        let meta = MagickOutput {
            natural_width: nat_w,
            natural_height: nat_h,
            color_mode: "HDR".to_string(),
            bit_depth: 16,
        };

        Ok((pfm_bytes, meta))
    }

    /// 同步桥接入口，供 `Router`（运行在阻塞线程池）调用。
    pub fn decode_pfm_blocking(
        &self,
        source_path: &Path,
        ext: &str,
        max_edge: u32,
        timeout_secs: u64,
        raw_linear_develop: bool,
    ) -> MiaoResult<(Vec<u8>, MagickOutput)> {
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => handle.block_on(self.decode_pfm(
                source_path,
                ext,
                max_edge,
                timeout_secs,
                raw_linear_develop,
            )),
            Err(_) => {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| MiaoError::Unknown(format!("创建临时 tokio 运行时失败: {e}")))?;
                rt.block_on(self.decode_pfm(
                    source_path,
                    ext,
                    max_edge,
                    timeout_secs,
                    raw_linear_develop,
                ))
            }
        }
    }
}

fn wait_binary_stdout_with_deadline(
    shared_child: Arc<Mutex<Option<Child>>>,
    stdout_pipe: Option<ChildStdout>,
    stderr_pipe: Option<ChildStderr>,
    deadline_dur: Duration,
    timeout_secs: u64,
    src_display: &str,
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
        {
            let mut guard = shared_child.lock();
            let Some(child) = guard.as_mut() else {
                return Err(MiaoError::DecodeFailed(format!(
                    "ImageMagick 子进程已提前中止：{src_display}"
                )));
            };
            match child.try_wait() {
                Ok(Some(status)) => {
                    *guard = None;
                    drop(guard);
                    let out = stdout_thread.join().unwrap_or_default();
                    let err = stderr_thread.join().unwrap_or_default();
                    return Ok((status, out, err));
                }
                Ok(None) => {}
                Err(e) => {
                    return Err(MiaoError::DecodeFailed(format!(
                        "轮询 ImageMagick 进程状态失败: {e}"
                    )));
                }
            }
        }

        if start.elapsed() >= deadline_dur {
            let mut guard = shared_child.lock();
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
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

/// 从 ImageMagick stderr 中提取 `-resize` 之前打印的 `MIAOPIC_DIMS:W,H` 原图真实分辨率。
pub(super) fn parse_stderr_natural_dims(stderr: &str) -> Option<(u32, u32)> {
    for line in stderr.lines() {
        if let Some(rest) = line.trim().strip_prefix("MIAOPIC_DIMS:") {
            let mut parts = rest.trim().split(',');
            let w: u32 = parts.next()?.trim().parse().ok()?;
            let h: u32 = parts.next()?.trim().parse().ok()?;
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
    }
    None
}
