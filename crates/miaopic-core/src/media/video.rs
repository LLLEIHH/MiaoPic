//! FFmpeg 视频桥接宿主（按需热加载插件或同级目录中的 `miaopic_video.dll`）。
//!
//! 优先从插件商店安装的 `miaopic-video-ffmpeg` 插件目录动态加载 `miaopic_video.dll`（纯 LGPL FFmpeg 8.1），
//! 开发态回退到可执行目录/构建目录；支持运行期热重载与安全卸载（卸载/更新插件时同步释放 DLL 句柄避免 Windows 文件锁）。

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, LazyLock};

use libloading::Library;
use parking_lot::RwLock;

use crate::error::{MiaoError, MiaoResult};

use super::decode::DecodedImage;

pub const VIDEO_ENGINE_PLUGIN_ID: &str = "miaopic-video-ffmpeg";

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
    // 由 CALL_GATE + Arc 联合托管生命周期：卸载时等待全部在途调用结束后同步 FreeLibrary
    _lib: Library,
    probe: ProbeFn,
    extract_frame: ExtractFrameFn,
    free_buffer: FreeBufFn,
}

unsafe impl Send for VideoBridge {}
unsafe impl Sync for VideoBridge {}

#[derive(Default)]
struct VideoBridgeState {
    bridge: Option<Arc<VideoBridge>>,
    loaded_path: Option<PathBuf>,
    configured_dir: Option<PathBuf>,
    disabled: bool,
    attempted_lazy: bool,
}

/// 锁顺序恒定：`CALL_GATE` -> `BRIDGE_STATE`，彻底杜绝死锁与 FreeLibrary UAF。
static CALL_GATE: LazyLock<RwLock<()>> = LazyLock::new(|| RwLock::new(()));
static BRIDGE_STATE: LazyLock<RwLock<VideoBridgeState>> =
    LazyLock::new(|| RwLock::new(VideoBridgeState::default()));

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

fn push_candidate(out: &mut Vec<PathBuf>, p: PathBuf) {
    if !out.iter().any(|existing| existing == &p) {
        out.push(p);
    }
}

fn candidate_library_paths(configured_dir: Option<&Path>) -> Vec<PathBuf> {
    let name = dll_file_name();
    let mut out = Vec::new();

    if let Some(dir) = configured_dir {
        if dir.is_file() {
            push_candidate(&mut out, dir.to_path_buf());
        } else if !dir.as_os_str().is_empty() {
            push_candidate(&mut out, dir.join(name));
        }
    }

    if let Ok(explicit) = std::env::var("MIAOPIC_VIDEO_DLL") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            push_candidate(&mut out, p);
        } else if p.is_dir() {
            push_candidate(&mut out, p.join(name));
        }
    }

    // 独立工具进程（如 miaopic-mcp）未显式注入插件路径时，回退探测用户插件目录下的官方视频引擎插件
    if let Ok(env_plugins) = std::env::var("MIAOPIC_PLUGINS_DIR") {
        let trimmed = env_plugins.trim();
        if !trimmed.is_empty() {
            push_candidate(&mut out, PathBuf::from(trimmed).join(VIDEO_ENGINE_PLUGIN_ID).join(name));
        }
    }
    #[cfg(windows)]
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let trimmed = local_app_data.trim();
        if !trimmed.is_empty() {
            let base = PathBuf::from(trimmed);
            push_candidate(
                &mut out,
                base.join("MiaoPic")
                    .join("MiaoPic")
                    .join("plugins")
                    .join(VIDEO_ENGINE_PLUGIN_ID)
                    .join(name),
            );
            push_candidate(
                &mut out,
                base.join("MiaoPic").join("plugins").join(VIDEO_ENGINE_PLUGIN_ID).join(name),
            );
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            push_candidate(&mut out, dir.join(name));
            if let Some(parent) = dir.parent() {
                push_candidate(&mut out, parent.join(name));
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        push_candidate(&mut out, cwd.join(name));
        push_candidate(&mut out, cwd.join("build/windows-msvc/apps/desktop-qt").join(name));
        push_candidate(&mut out, cwd.join("build/windows-msvc-release/apps/desktop-qt").join(name));
    }

    // Rust workspace 单元测试从 crates/miaopic-core 或 crates/miaopic-ffi 启动时回溯仓库根
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(repo_root) = manifest_dir.parent().and_then(|p| p.parent()) {
        push_candidate(&mut out, repo_root.join("build/windows-msvc/apps/desktop-qt").join(name));
        push_candidate(
            &mut out,
            repo_root.join("build/windows-msvc-release/apps/desktop-qt").join(name),
        );
    }

    push_candidate(&mut out, PathBuf::from(name));
    out
}

unsafe fn open_library_with_sibling_deps(cand: &Path) -> Option<Library> {
    #[cfg(windows)]
    {
        use libloading::os::windows::Library as WinLibrary;
        const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
        const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
        const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;

        if cand.is_absolute() {
            if let Ok(wl) = WinLibrary::load_with_flags(
                cand,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            ) {
                return Some(Library::from(wl));
            }
            if let Ok(wl) = WinLibrary::load_with_flags(cand, LOAD_WITH_ALTERED_SEARCH_PATH) {
                return Some(Library::from(wl));
            }
        }
        Library::new(cand).ok()
    }
    #[cfg(not(windows))]
    {
        Library::new(cand).ok()
    }
}

fn try_load_bridge_from(configured_dir: Option<&Path>) -> Option<(Arc<VideoBridge>, PathBuf)> {
    for cand in candidate_library_paths(configured_dir) {
        if !cand.is_file() && cand.components().count() > 1 {
            continue;
        }
        let Some(lib) = (unsafe { open_library_with_sibling_deps(&cand) }) else {
            continue;
        };
        let resolved = unsafe {
            let Ok(abi_fn) = lib.get::<AbiVersionFn>(b"miaopic_video_abi_version\0") else {
                continue;
            };
            let abi = abi_fn();
            if abi != 1 && abi != 2 {
                continue;
            }
            let Ok(probe) = lib.get::<ProbeFn>(b"miaopic_video_probe\0") else {
                continue;
            };
            let Ok(extract_frame) =
                lib.get::<ExtractFrameFn>(b"miaopic_video_extract_frame_rgba\0")
            else {
                continue;
            };
            let Ok(free_buffer) = lib.get::<FreeBufFn>(b"miaopic_video_free_buffer\0") else {
                continue;
            };
            (*probe, *extract_frame, *free_buffer)
        };
        return Some((
            Arc::new(VideoBridge {
                _lib: lib,
                probe: resolved.0,
                extract_frame: resolved.1,
                free_buffer: resolved.2,
            }),
            cand,
        ));
    }
    None
}

fn acquire_video_bridge_locked() -> Option<Arc<VideoBridge>> {
    {
        let st = BRIDGE_STATE.read();
        if st.disabled {
            return None;
        }
        if let Some(b) = &st.bridge {
            return Some(Arc::clone(b));
        }
        if st.attempted_lazy {
            return None;
        }
    }

    let mut st = BRIDGE_STATE.write();
    if st.disabled {
        return None;
    }
    if let Some(b) = &st.bridge {
        return Some(Arc::clone(b));
    }
    if st.attempted_lazy {
        return None;
    }
    st.attempted_lazy = true;
    let cfg_dir = st.configured_dir.clone();
    if let Some((bridge, path)) = try_load_bridge_from(cfg_dir.as_deref()) {
        st.loaded_path = Some(path);
        st.bridge = Some(Arc::clone(&bridge));
        return Some(bridge);
    }
    None
}

/// 同步配置并热重载 Rust 视频桥接运行时（供插件安装/启用/停用/卸载时联动调用）。
pub fn configure_video_runtime(plugin_dir: Option<&Path>, enabled: bool) -> (bool, Option<PathBuf>) {
    let _drain = CALL_GATE.write();
    let mut st = BRIDGE_STATE.write();
    let next_dir = plugin_dir
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf);

    if !enabled {
        st.disabled = true;
        st.configured_dir = next_dir;
        st.bridge = None;
        st.loaded_path = None;
        st.attempted_lazy = false;
        return (false, None);
    }

    st.disabled = false;
    let dir_changed = st.configured_dir != next_dir;
    st.configured_dir = next_dir;

    if !dir_changed && st.bridge.is_some() {
        return (true, st.loaded_path.clone());
    }

    // 路径变更或尚未加载时先彻底释放旧句柄再加载新目录，防止新旧版本 DLL 混用
    st.bridge = None;
    st.loaded_path = None;
    st.attempted_lazy = true;
    let cfg_dir = st.configured_dir.clone();
    if let Some((bridge, path)) = try_load_bridge_from(cfg_dir.as_deref()) {
        st.loaded_path = Some(path.clone());
        st.bridge = Some(bridge);
        return (true, Some(path));
    }
    (false, None)
}

/// 立即等待全部在途视频探测/抽帧调用结束并卸载 `miaopic_video.dll`（卸载/更新插件前调用以释放 Windows 文件锁）。
pub fn unload_video_bridge() {
    let _drain = CALL_GATE.write();
    let mut st = BRIDGE_STATE.write();
    st.bridge = None;
    st.loaded_path = None;
    st.attempted_lazy = false;
}

/// 查询当前 Rust 视频桥接是否可用及实际加载的动态库路径。
pub fn video_bridge_status() -> (bool, Option<PathBuf>) {
    let _call = CALL_GATE.read();
    let avail = acquire_video_bridge_locked().is_some();
    let st = BRIDGE_STATE.read();
    (avail, st.loaded_path.clone())
}

/// 检查当前运行环境是否成功加载 `miaopic_video` FFmpeg 桥接库。
pub fn is_video_bridge_available() -> bool {
    let _call = CALL_GATE.read();
    acquire_video_bridge_locked().is_some()
}

fn path_to_utf8_cstring(path: &Path) -> MiaoResult<CString> {
    let s = path
        .to_str()
        .ok_or_else(|| MiaoError::InvalidArgs("视频路径包含非法 UTF-8 字符".into()))?;
    CString::new(s).map_err(|_| MiaoError::InvalidArgs("视频路径包含 NUL 字节".into()))
}

/// 探测视频容器与流元信息（零像素解码）。
pub fn probe_video(path: &Path) -> MiaoResult<VideoProbeInfo> {
    let _call = CALL_GATE.read();
    let bridge = acquire_video_bridge_locked().ok_or_else(|| {
        MiaoError::DecodeFailed(
            "未安装或未启用视频播放引擎插件（miaopic-video-ffmpeg），请在插件商店中安装".into(),
        )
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
    let _call = CALL_GATE.read();
    let bridge = acquire_video_bridge_locked().ok_or_else(|| {
        MiaoError::DecodeFailed(
            "未安装或未启用视频播放引擎插件（miaopic-video-ffmpeg），请在插件商店中安装".into(),
        )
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
