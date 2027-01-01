//! FFmpeg 视频桥接宿主（按需动态加载随主程序分发的 `miaopic_video.dll`）。
//!
//! 复用主程序同级 `miaopic_video.dll`（动态链接纯 LGPL FFmpeg 8.1），
//! 为 Rust 核心提供零整文件读入的视频元信息探针与代表帧抽取（供导入、缩略图、主色调、pHash、视觉向量与预览复用）。

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::OnceLock;

use libloading::Library;

use crate::error::{MiaoError, MiaoResult};

use super::decode::DecodedImage;

#[repr(C)]
#[derive(Clone, Copy)]
struct RawVideoProbeInfo {
    width: u32,
    height: u32,
    rotation_deg: i32,
    duration_ms: i64,
    fps_num: i32,
    fps_den: i32,
    frame_count: i64,
    bitrate_bps: i64,
    audio_channels: i32,
    audio_sample_rate: i32,
    has_audio: u8,
    has_alpha: u8,
    color_full_range: u8,
    color_matrix: u8,
    video_codec: [i8; 32],
    audio_codec: [i8; 32],
    pix_fmt: [i8; 32],
    color_primaries: [i8; 32],
    color_trc: [i8; 32],
}

impl Default for RawVideoProbeInfo {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            rotation_deg: 0,
            duration_ms: 0,
            fps_num: 30,
            fps_den: 1,
            frame_count: 0,
            bitrate_bps: 0,
            audio_channels: 0,
            audio_sample_rate: 0,
            has_audio: 0,
            has_alpha: 0,
            color_full_range: 0,
            color_matrix: 0,
            video_codec: [0; 32],
            audio_codec: [0; 32],
            pix_fmt: [0; 32],
            color_primaries: [0; 32],
            color_trc: [0; 32],
        }
    }
}

type AbiVersionFn = unsafe extern "C" fn() -> u32;
type ProbeFn = unsafe extern "C" fn(*const std::ffi::c_char, *mut RawVideoProbeInfo) -> i32;
type ExtractFrameFn = unsafe extern "C" fn(
    *const std::ffi::c_char,
    i64,
    u32,
    *mut RawVideoProbeInfo,
    *mut *mut u8,
    *mut u32,
    *mut u32,
    *mut usize,
) -> i32;
type FreeBufFn = unsafe extern "C" fn(*mut u8);

struct VideoBridge {
    // 进程常驻不卸载（避免 FFmpeg 内部线程池 TLS 卸载竞态）
    _lib: &'static Library,
    probe: ProbeFn,
    extract_frame: ExtractFrameFn,
    free_buffer: FreeBufFn,
}

unsafe impl Send for VideoBridge {}
unsafe impl Sync for VideoBridge {}

/// 探测到的视频流元信息（宽高已应用容器 Display Matrix 旋转校正）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoProbeInfo {
    pub width: u32,
    pub height: u32,
    pub rotation_deg: i32,
    pub duration_ms: i64,
    pub fps_num: i32,
    pub fps_den: i32,
    pub frame_count: i64,
    pub bitrate_bps: i64,
    pub audio_channels: i32,
    pub audio_sample_rate: i32,
    pub has_audio: bool,
    pub has_alpha: bool,
    pub video_codec: String,
    pub audio_codec: String,
    pub pix_fmt: String,
    pub color_primaries: String,
    pub color_trc: String,
}

fn cbuf_to_string(buf: &[i8; 32]) -> String {
    let bytes: Vec<u8> = buf.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

impl From<RawVideoProbeInfo> for VideoProbeInfo {
    fn from(raw: RawVideoProbeInfo) -> Self {
        Self {
            width: raw.width,
            height: raw.height,
            rotation_deg: raw.rotation_deg,
            duration_ms: raw.duration_ms.max(0),
            fps_num: if raw.fps_num > 0 { raw.fps_num } else { 30 },
            fps_den: if raw.fps_den > 0 { raw.fps_den } else { 1 },
            frame_count: raw.frame_count.max(0),
            bitrate_bps: raw.bitrate_bps.max(0),
            audio_channels: raw.audio_channels.max(0),
            audio_sample_rate: raw.audio_sample_rate.max(0),
            has_audio: raw.has_audio != 0,
            has_alpha: raw.has_alpha != 0,
            video_codec: cbuf_to_string(&raw.video_codec),
            audio_codec: cbuf_to_string(&raw.audio_codec),
            pix_fmt: cbuf_to_string(&raw.pix_fmt),
            color_primaries: cbuf_to_string(&raw.color_primaries),
            color_trc: cbuf_to_string(&raw.color_trc),
        }
    }
}

fn dll_file_name() -> &'static str {
    #[cfg(windows)]
    {
        "miaopic_video.dll"
    }
    #[cfg(target_os = "macos")]
    {
        "libmiaopic_video.dylib"
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        "libmiaopic_video.so"
    }
}

fn candidate_library_paths() -> Vec<PathBuf> {
    let name = dll_file_name();
    let mut out = Vec::new();

    if let Ok(explicit) = std::env::var("MIAOPIC_VIDEO_DLL") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            out.push(p);
        } else if p.is_dir() {
            out.push(p.join(name));
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join(name));
            if let Some(parent) = dir.parent() {
                out.push(parent.join(name));
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        out.push(cwd.join(name));
        out.push(cwd.join("build/windows-msvc/apps/desktop-qt").join(name));
        out.push(cwd.join("build/windows-msvc-release/apps/desktop-qt").join(name));
    }

    // Rust workspace 单元测试从 crates/miaopic-core 或 crates/miaopic-ffi 启动时回溯仓库根
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(repo_root) = manifest_dir.parent().and_then(|p| p.parent()) {
        out.push(repo_root.join("build/windows-msvc/apps/desktop-qt").join(name));
        out.push(repo_root.join("build/windows-msvc-release/apps/desktop-qt").join(name));
    }

    out.push(PathBuf::from(name));
    out
}

fn load_video_bridge() -> Option<&'static VideoBridge> {
    static BRIDGE: OnceLock<Option<VideoBridge>> = OnceLock::new();
    BRIDGE
        .get_or_init(|| {
            for cand in candidate_library_paths() {
                if !cand.is_file() && cand.components().count() > 1 {
                    continue;
                }
                let lib_res = unsafe { Library::new(&cand) };
                let Ok(lib) = lib_res else { continue };
                let leaked: &'static Library = Box::leak(Box::new(lib));
                unsafe {
                    let Ok(abi_fn) = leaked.get::<AbiVersionFn>(b"miaopic_video_abi_version\0") else {
                        continue;
                    };
                    if abi_fn() != 1 {
                        continue;
                    }
                    let Ok(probe) = leaked.get::<ProbeFn>(b"miaopic_video_probe\0") else {
                        continue;
                    };
                    let Ok(extract_frame) =
                        leaked.get::<ExtractFrameFn>(b"miaopic_video_extract_frame_rgba\0")
                    else {
                        continue;
                    };
                    let Ok(free_buffer) =
                        leaked.get::<FreeBufFn>(b"miaopic_video_free_buffer\0")
                    else {
                        continue;
                    };
                    return Some(VideoBridge {
                        _lib: leaked,
                        probe: *probe,
                        extract_frame: *extract_frame,
                        free_buffer: *free_buffer,
                    });
                }
            }
            None
        })
        .as_ref()
}

/// 检查当前运行环境是否成功加载 `miaopic_video` FFmpeg 桥接库。
pub fn is_video_bridge_available() -> bool {
    load_video_bridge().is_some()
}

fn path_to_utf8_cstring(path: &Path) -> MiaoResult<CString> {
    let s = path
        .to_str()
        .ok_or_else(|| MiaoError::InvalidArgs("视频路径包含非法 UTF-8 字符".into()))?;
    CString::new(s).map_err(|_| MiaoError::InvalidArgs("视频路径包含 NUL 字节".into()))
}

/// 探测视频容器与流元信息（零像素解码）。
pub fn probe_video(path: &Path) -> MiaoResult<VideoProbeInfo> {
    let bridge = load_video_bridge().ok_or_else(|| {
        MiaoError::DecodeFailed("未找到视频解码组件 miaopic_video.dll（请检查 FFmpeg 运行时）".into())
    })?;
    let c_path = path_to_utf8_cstring(path)?;
    let mut raw = RawVideoProbeInfo::default();
    let rc = unsafe { (bridge.probe)(c_path.as_ptr(), &mut raw) };
    if rc != 0 {
        return Err(MiaoError::DecodeFailed(format!(
            "探测视频元信息失败（错误码 {rc}）：{}",
            path.display()
        )));
    }
    Ok(VideoProbeInfo::from(raw))
}

/// 抽取指定时间点的代表帧（非预乘 RGBA8，已按容器旋转角旋正）。
///
/// `target_ms < 0` 时自动定位至 `min(10% 时长, 2000ms)` 避开片头黑屏，失败回退第 0 帧。
pub fn extract_video_frame_rgba(
    path: &Path,
    target_ms: i64,
    max_edge: u32,
) -> MiaoResult<(DecodedImage, VideoProbeInfo)> {
    let bridge = load_video_bridge().ok_or_else(|| {
        MiaoError::DecodeFailed("未找到视频解码组件 miaopic_video.dll（请检查 FFmpeg 运行时）".into())
    })?;
    let c_path = path_to_utf8_cstring(path)?;
    let mut raw = RawVideoProbeInfo::default();
    let mut rgba_ptr: *mut u8 = ptr::null_mut();
    let mut out_w: u32 = 0;
    let mut out_h: u32 = 0;
    let mut out_len: usize = 0;

    let rc = unsafe {
        (bridge.extract_frame)(
            c_path.as_ptr(),
            target_ms,
            max_edge,
            &mut raw,
            &mut rgba_ptr,
            &mut out_w,
            &mut out_h,
            &mut out_len,
        )
    };
    if rc != 0 || rgba_ptr.is_null() || out_w == 0 || out_h == 0 || out_len == 0 {
        if !rgba_ptr.is_null() {
            unsafe { (bridge.free_buffer)(rgba_ptr) };
        }
        return Err(MiaoError::DecodeFailed(format!(
            "抽取视频代表帧失败（错误码 {rc}）：{}",
            path.display()
        )));
    }

    let expected = (out_w as usize).saturating_mul(out_h as usize).saturating_mul(4);
    if out_len < expected {
        unsafe { (bridge.free_buffer)(rgba_ptr) };
        return Err(MiaoError::DecodeFailed("视频帧像素缓冲区长度异常".into()));
    }
    let rgba = unsafe { std::slice::from_raw_parts(rgba_ptr, expected) }.to_vec();
    unsafe { (bridge.free_buffer)(rgba_ptr) };

    let probe = VideoProbeInfo::from(raw);
    let has_alpha = probe.has_alpha;
    Ok((
        DecodedImage { width: out_w, height: out_h, rgba, has_alpha },
        probe,
    ))
}
