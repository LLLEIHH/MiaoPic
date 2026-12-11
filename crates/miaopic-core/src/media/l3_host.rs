//! L3 动态编解码插件进程内常驻宿主（基于 `libloading` + 宿主内存托管 C ABI v1）。
//!
//! - **首次加载后进程内常驻**：每个动态库通过 `Box::leak` 永久托管，运行期绝不调用
//!   `FreeLibrary`/`dlclose`，杜绝 `libjxl`/`SVT-AV1` 线程池 TLS 死锁与异步 `QImage` UAF。
//! - **GPL-3.0 运行期门禁**：自动拒绝任何声明 `AGPL`、`GPL-2.0-only` 或专有许可证的插件。

use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use libloading::Library;
use miaopic_codec_abi::{
    caps, is_gpl3_compatible_spdx, MiaoCodecColorSpace, MiaoCodecHdrKind, MiaoCodecPixelFormat,
    MiaoCodecPluginInfo, PluginDecodeIntoFn, PluginEncodeIntoFn, PluginInfoFn, PluginProbeFn,
    PluginTranscodeIntoFn, MIAOPIC_CODEC_ABI_V1, SYM_DECODE_INTO, SYM_ENCODE_INTO, SYM_PLUGIN_INFO,
    SYM_PROBE, SYM_TRANSCODE_INTO,
};
use parking_lot::RwLock;
use serde::Serialize;

use crate::error::{MiaoError, MiaoResult};

pub use super::l3_invoke::L3EncodeRequest;

/// 已加载且通过 GPL-3.0 门禁的 L3 插件只读快照（供 FFI / UI 面板展示）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct L3CodecInfo {
    pub name: String,
    pub version: String,
    pub spdx_license: String,
    pub decode_exts: Vec<String>,
    pub encode_exts: Vec<String>,
    pub capabilities: Vec<String>,
    pub caps_flags: u64,
    pub library_path: String,
    pub resident: bool,
}

/// 加载时被拦截或失败的 L3 插件记录（便于排障与合规审计）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct L3RejectedCodec {
    pub library_path: String,
    pub reason: String,
}

/// 整体 L3 宿主状态快照。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct L3HostStatus {
    pub abi_version: u32,
    pub search_dirs: Vec<String>,
    pub codecs: Vec<L3CodecInfo>,
    pub rejected: Vec<L3RejectedCodec>,
}

/// 宿主分配并由插件填充完成的原始解码输出。
#[derive(Debug, Clone)]
pub struct L3DecodedRaw {
    pub plugin_name: String,
    pub width: u32,
    pub height: u32,
    pub natural_width: u32,
    pub natural_height: u32,
    pub pixel_format: MiaoCodecPixelFormat,
    pub color_space: MiaoCodecColorSpace,
    pub hdr_kind: MiaoCodecHdrKind,
    pub bit_depth: u8,
    pub has_alpha: bool,
    pub max_nits: f32,
    pub pixels: Vec<u8>,
    pub icc: Option<Vec<u8>>,
}

pub struct LoadedL3Codec {
    pub info: L3CodecInfo,
    pub(super) probe_fn: PluginProbeFn,
    pub(super) decode_into_fn: PluginDecodeIntoFn,
    pub(super) encode_into_fn: Option<PluginEncodeIntoFn>,
    pub(super) transcode_into_fn: Option<PluginTranscodeIntoFn>,
    /// 进程内常驻动态库引用（永不 Drop / `FreeLibrary` / `dlclose`）。
    _resident_lib: &'static Library,
}

// SAFETY: `Library` 常驻只读且函数指针指向进程全局代码段；并发调用由插件保证线程安全。
unsafe impl Send for LoadedL3Codec {}
unsafe impl Sync for LoadedL3Codec {}

#[derive(Default)]
struct L3RegistryState {
    default_scanned: bool,
    search_dirs: Vec<PathBuf>,
    loaded_by_path: HashMap<PathBuf, Arc<LoadedL3Codec>>,
    loaded_order: Vec<Arc<LoadedL3Codec>>,
    rejected_by_path: HashMap<PathBuf, L3RejectedCodec>,
}

fn global_registry() -> &'static RwLock<L3RegistryState> {
    static REGISTRY: OnceLock<RwLock<L3RegistryState>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(L3RegistryState::default()))
}

/// 确保默认目录（`MIAOPIC_L3_PLUGINS_DIR` 与可执行文件同级 `codecs-l3/`）已完成一次扫描。
pub fn ensure_default_discovered() {
    if global_registry().read().default_scanned {
        return;
    }
    let mut dirs = Vec::new();
    if let Ok(env_dirs) = std::env::var("MIAOPIC_L3_PLUGINS_DIR") {
        for part in std::env::split_paths(&env_dirs) {
            if !part.as_os_str().is_empty() {
                dirs.push(part);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let bundled = parent.join("codecs-l3");
            if bundled.is_dir() {
                dirs.push(bundled);
            }
        }
    }
    {
        let mut st = global_registry().write();
        if st.default_scanned {
            return;
        }
        st.default_scanned = true;
    }
    for d in dirs {
        let _ = register_search_dir(&d);
    }
}

/// 注册并扫描一个 L3 插件目录（仅加载符合 `miaopic_codec_*.dll/.so/.dylib` 命名的库）。
pub fn register_search_dir(dir: &Path) -> usize {
    let norm = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    {
        let mut st = global_registry().write();
        if !st.search_dirs.contains(&norm) {
            st.search_dirs.push(norm.clone());
        }
    }
    let Ok(entries) = std::fs::read_dir(&norm) else {
        return 0;
    };
    let mut loaded_count = 0usize;
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    files.sort();
    for path in files {
        if path.is_file() && is_l3_codec_library_file(&path) && load_plugin_file(&path).is_ok() {
            loaded_count += 1;
        }
    }
    loaded_count
}

/// 显式加载单个 L3 插件动态库并常驻于进程内存（重复调用同一路径幂等复用已有句柄）。
pub fn load_plugin_file(path: &Path) -> MiaoResult<Arc<LoadedL3Codec>> {
    if !path.is_file() {
        return Err(MiaoError::InvalidArgs(format!("L3 插件文件不存在：{}", path.display())));
    }
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(existing) = global_registry().read().loaded_by_path.get(&canonical) {
        return Ok(Arc::clone(existing));
    }

    match load_library_resident(&canonical) {
        Ok(codec) => {
            let mut st = global_registry().write();
            if let Some(existing) = st.loaded_by_path.get(&canonical) {
                return Ok(Arc::clone(existing));
            }
            st.rejected_by_path.remove(&canonical);
            st.loaded_by_path.insert(canonical, Arc::clone(&codec));
            st.loaded_order.push(Arc::clone(&codec));
            Ok(codec)
        }
        Err(err) => {
            global_registry().write().rejected_by_path.insert(
                canonical.clone(),
                L3RejectedCodec {
                    library_path: canonical.to_string_lossy().into_owned(),
                    reason: err.to_string(),
                },
            );
            Err(err)
        }
    }
}

/// 查询当前已加载的 L3 常驻插件与被拦截清单。
pub fn host_status() -> L3HostStatus {
    ensure_default_discovered();
    let st = global_registry().read();
    let mut rejected: Vec<L3RejectedCodec> = st.rejected_by_path.values().cloned().collect();
    rejected.sort_by(|a, b| a.library_path.cmp(&b.library_path));
    L3HostStatus {
        abi_version: MIAOPIC_CODEC_ABI_V1,
        search_dirs: st.search_dirs.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
        codecs: st.loaded_order.iter().map(|c| c.info.clone()).collect(),
        rejected,
    }
}

/// 筛选支持指定解码扩展名（与可选能力位）的已常驻 L3 插件列表。
pub fn codecs_for_decode(ext: &str, required_caps: u64) -> Vec<Arc<LoadedL3Codec>> {
    ensure_default_discovered();
    let ext_low = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let is_raw = super::format::is_camera_raw_ext(&ext_low);
    let is_heif_alias = matches!(ext_low.as_str(), "heic" | "heif" | "hif");
    let st = global_registry().read();
    st.loaded_order
        .iter()
        .filter(|c| {
            if (c.info.caps_flags & required_caps) != required_caps {
                return false;
            }
            if c.info.decode_exts.iter().any(|e| e == &ext_low) {
                return true;
            }
            if is_raw && (c.info.caps_flags & caps::RAW_LINEAR_16BIT) != 0 {
                return true;
            }
            is_heif_alias
                && ((c.info.caps_flags & caps::HEIF_DECODE) != 0
                    || c.info.decode_exts.iter().any(|e| matches!(e.as_str(), "heic" | "heif")))
        })
        .cloned()
        .collect()
}

/// 筛选支持指定编码扩展名（与可选能力位）的已常驻 L3 插件列表。
pub fn codecs_for_encode(ext: &str, required_caps: u64) -> Vec<Arc<LoadedL3Codec>> {
    ensure_default_discovered();
    let ext_low = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let st = global_registry().read();
    st.loaded_order
        .iter()
        .filter(|c| {
            c.encode_into_fn.is_some()
                && (c.info.caps_flags & required_caps) == required_caps
                && c.info.encode_exts.iter().any(|e| e == &ext_low)
        })
        .cloned()
        .collect()
}

/// 筛选具备无损重打包能力的 L3 插件（例如 `libjxl` 的 JPEG⇄JXL）。
pub fn codecs_for_transcode(required_caps: u64) -> Vec<Arc<LoadedL3Codec>> {
    ensure_default_discovered();
    let st = global_registry().read();
    st.loaded_order
        .iter()
        .filter(|c| {
            c.transcode_into_fn.is_some() && (c.info.caps_flags & required_caps) == required_caps
        })
        .cloned()
        .collect()
}

fn load_library_resident(canonical_path: &Path) -> MiaoResult<Arc<LoadedL3Codec>> {
    let lib = unsafe { Library::new(canonical_path) }.map_err(|e| {
        MiaoError::DecodeFailed(format!("无法加载 L3 动态库 {}：{e}", canonical_path.display()))
    })?;

    let info_raw = unsafe {
        let info_sym: libloading::Symbol<'_, PluginInfoFn> =
            lib.get(SYM_PLUGIN_INFO).map_err(|e| {
                MiaoError::InvalidArgs(format!("L3 动态库缺少 miaopic_codec_plugin_info：{e}"))
            })?;
        info_sym()
    };
    if info_raw.abi_version != MIAOPIC_CODEC_ABI_V1
        || (info_raw.struct_size as usize) < std::mem::size_of::<MiaoCodecPluginInfo>()
    {
        return Err(MiaoError::InvalidArgs(format!(
            "L3 插件 ABI 版本不匹配：期望 v{MIAOPIC_CODEC_ABI_V1}，实际 v{}",
            info_raw.abi_version
        )));
    }

    let name = read_cstr(info_raw.name, "unknown-l3-codec");
    let version = read_cstr(info_raw.version, "0.0.0");
    let spdx_license = read_cstr(info_raw.spdx_license, "");
    if !is_gpl3_compatible_spdx(&spdx_license) {
        return Err(MiaoError::InvalidArgs(format!(
            "GPL-3.0 门禁已拒绝 L3 插件 {name}：不兼容许可证 '{spdx_license}'"
        )));
    }

    // 通过 ABI 与许可证校验后永久常驻（不调用 FreeLibrary/dlclose）
    let resident_lib: &'static Library = Box::leak(Box::new(lib));
    let probe_fn = unsafe {
        *resident_lib.get::<PluginProbeFn>(SYM_PROBE).map_err(|e| {
            MiaoError::InvalidArgs(format!("L3 插件 {name} 缺少 miaopic_codec_probe：{e}"))
        })?
    };
    let decode_into_fn = unsafe {
        *resident_lib.get::<PluginDecodeIntoFn>(SYM_DECODE_INTO).map_err(|e| {
            MiaoError::InvalidArgs(format!("L3 插件 {name} 缺少 miaopic_codec_decode_into：{e}"))
        })?
    };
    let encode_into_fn = unsafe { resident_lib.get::<PluginEncodeIntoFn>(SYM_ENCODE_INTO).ok().map(|s| *s) };
    let transcode_into_fn =
        unsafe { resident_lib.get::<PluginTranscodeIntoFn>(SYM_TRANSCODE_INTO).ok().map(|s| *s) };

    let info = L3CodecInfo {
        name,
        version,
        spdx_license,
        decode_exts: split_csv_exts(read_cstr(info_raw.decode_exts_csv, "")),
        encode_exts: split_csv_exts(read_cstr(info_raw.encode_exts_csv, "")),
        capabilities: describe_caps(info_raw.caps_flags),
        caps_flags: info_raw.caps_flags,
        library_path: canonical_path.to_string_lossy().into_owned(),
        resident: true,
    };

    Ok(Arc::new(LoadedL3Codec {
        info,
        probe_fn,
        decode_into_fn,
        encode_into_fn,
        transcode_into_fn,
        _resident_lib: resident_lib,
    }))
}

fn read_cstr(ptr: *const std::ffi::c_char, fallback: &str) -> String {
    if ptr.is_null() {
        return fallback.to_string();
    }
    unsafe { CStr::from_ptr(ptr) }.to_string_lossy().trim().to_string()
}

fn split_csv_exts(csv: String) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in csv.split(',') {
        let ext = raw.trim().trim_start_matches('.').to_ascii_lowercase();
        if !ext.is_empty() && seen.insert(ext.clone()) {
            out.push(ext);
        }
    }
    out
}

fn describe_caps(flags: u64) -> Vec<String> {
    const TABLE: &[(u64, &str)] = &[
        (caps::DECODE_RGBA8, "decode_rgba8"),
        (caps::DECODE_HDR_LINEAR, "decode_hdr_linear"),
        (caps::ENCODE_RGBA8, "encode_rgba8"),
        (caps::ENCODE_AVIF_420, "avif_420"),
        (caps::ENCODE_AVIF_444, "avif_444"),
        (caps::TRANSCODE_JPEG_JXL, "jpeg_jxl_lossless"),
        (caps::PDF_HIGH_PRECISION, "pdf_high_precision"),
        (caps::RAW_LINEAR_16BIT, "raw_linear_16bit"),
        (caps::HEIF_DECODE, "heif_decode"),
    ];
    TABLE.iter().filter(|(bit, _)| (flags & bit) != 0).map(|(_, label)| (*label).to_string()).collect()
}

fn is_l3_codec_library_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let low = name.to_ascii_lowercase();
    #[cfg(target_os = "windows")]
    {
        low.starts_with("miaopic_codec_") && low.ends_with(".dll")
    }
    #[cfg(target_os = "macos")]
    {
        (low.starts_with("libmiaopic_codec_") || low.starts_with("miaopic_codec_"))
            && low.ends_with(".dylib")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        (low.starts_with("libmiaopic_codec_") || low.starts_with("miaopic_codec_"))
            && low.ends_with(".so")
    }
}
