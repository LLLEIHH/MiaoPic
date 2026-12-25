//! L3 动态编解码插件进程内常驻宿主与安全调用器（基于 `libloading` + 宿主内存托管 C ABI v2）。
//!
//! - **首次加载后进程内常驻**：每个动态库通过 `Box::leak` 永久托管，运行期绝不调用
//!   `FreeLibrary`/`dlclose`，杜绝 `libjxl`/`SVT-AV1` 线程池 TLS 死锁与异步 `QImage` UAF。
//! - **单次流式编码输出（ABI v2）**：编码/转码通过 `MiaoCodecOutputSink` 回调直接写入宿主 `Vec<u8>`，
//!   彻底消除二次重编码与跨 CRT 堆释放风险。
//! - **GPL-3.0 运行期门禁**：自动拒绝任何声明 `AGPL`、`GPL-2.0-only` 或专有许可证的插件。

use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use libloading::Library;
use miaopic_codec_abi::{
    caps, is_gpl3_compatible_spdx, MiaoCodecColorSpace, MiaoCodecEncodeParams, MiaoCodecHdrKind,
    MiaoCodecOutputSink, MiaoCodecPixelFormat, MiaoCodecPluginInfo, MiaoCodecProbeInfo,
    MiaoCodecStatus, PluginDecodeIntoFn, PluginEncodeIntoFn, PluginInfoFn, PluginProbeFn,
    PluginTranscodeIntoFn, MIAOPIC_CODEC_ABI_CURRENT, SYM_DECODE_INTO, SYM_ENCODE_INTO,
    SYM_PLUGIN_INFO, SYM_PROBE, SYM_TRANSCODE_INTO,
};
use parking_lot::{Mutex, RwLock};
use serde::Serialize;

use crate::error::{MiaoError, MiaoResult};

use super::decode::{validate_decode_dims, MAX_DECODE_ALLOC_BYTES};
use super::mem_budget::{active_decode_budget, global_budget, BudgetPool};

const MAX_PLUGIN_ICC_BYTES: usize = 16 * 1024 * 1024;

/// L3 宿主托管编码请求参数（ABI v2）。
#[derive(Debug, Clone, Copy)]
pub struct L3EncodeRequest<'a> {
    pub rgba: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub format_ext: &'a str,
    pub quality: u8,
    pub lossless: bool,
    pub chroma_444: bool,
    pub bg_rgb: Option<[u8; 3]>,
    pub icc: Option<&'a [u8]>,
}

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
    probe_fn: PluginProbeFn,
    decode_into_fn: PluginDecodeIntoFn,
    encode_into_fn: Option<PluginEncodeIntoFn>,
    transcode_into_fn: Option<PluginTranscodeIntoFn>,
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

/// 串行化动态库首次加载锁，消除多线程并发加载同一 DLL 时的 TOCTOU 双重 `Box::leak` 泄漏。
fn load_file_lock() -> &'static Mutex<()> {
    static LOAD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOAD_LOCK.get_or_init(|| Mutex::new(()))
}

/// 串行化首次默认目录发现，防止并发线程在扫描未完成时提前观察到 `default_scanned = true`。
fn default_discover_lock() -> &'static Mutex<()> {
    static DISCOVER_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    DISCOVER_LOCK.get_or_init(|| Mutex::new(()))
}

/// 确保默认目录（`MIAOPIC_L3_PLUGINS_DIR` 与可执行文件同级 `codecs-l3/`）已完成一次扫描。
pub fn ensure_default_discovered() {
    if global_registry().read().default_scanned {
        return;
    }
    let _discover_guard = default_discover_lock().lock();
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
    for d in dirs {
        let _ = register_search_dir(&d);
    }
    global_registry().write().default_scanned = true;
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

    let _load_guard = load_file_lock().lock();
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
        abi_version: MIAOPIC_CODEC_ABI_CURRENT,
        search_dirs: st.search_dirs.iter().map(|p| p.to_string_lossy().into_owned()).collect(),
        codecs: st.loaded_order.iter().map(|c| c.info.clone()).collect(),
        rejected,
    }
}

/// 快速检查是否存在可解码指定扩展名的已常驻 L3 插件。
pub fn has_decode_codec(ext: &str) -> bool {
    !ext.trim().trim_start_matches('.').is_empty() && !codecs_for_decode(ext, 0).is_empty()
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
    if info_raw.abi_version != MIAOPIC_CODEC_ABI_CURRENT
        || (info_raw.struct_size as usize) < std::mem::size_of::<MiaoCodecPluginInfo>()
    {
        return Err(MiaoError::InvalidArgs(format!(
            "L3 插件 ABI 版本不匹配：期望 v{MIAOPIC_CODEC_ABI_CURRENT}，实际 v{}",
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

    // 永久常驻前先在局部 Library 上校验必需符号，缺失时自动 Drop 卸载避免内存/句柄泄漏
    unsafe {
        let _probe_check: libloading::Symbol<'_, PluginProbeFn> =
            lib.get(SYM_PROBE).map_err(|e| {
                MiaoError::InvalidArgs(format!("L3 插件 {name} 缺少 miaopic_codec_probe：{e}"))
            })?;
        let _decode_check: libloading::Symbol<'_, PluginDecodeIntoFn> =
            lib.get(SYM_DECODE_INTO).map_err(|e| {
                MiaoError::InvalidArgs(format!("L3 插件 {name} 缺少 miaopic_codec_decode_into：{e}"))
            })?;
    }

    // 通过 ABI、许可证与必需符号校验后永久常驻（不调用 FreeLibrary/dlclose）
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

struct HostOutputSinkInner {
    out: Vec<u8>,
    max_bytes: usize,
    overflowed: bool,
}

struct HostOutputSinkState {
    inner: Mutex<HostOutputSinkInner>,
}

impl HostOutputSinkState {
    fn new(max_bytes: usize) -> Self {
        Self { inner: Mutex::new(HostOutputSinkInner { out: Vec::new(), max_bytes, overflowed: false }) }
    }
}

unsafe extern "C" fn host_sink_write(ctx: *mut c_void, data: *const u8, len: usize) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if ctx.is_null() {
            return MiaoCodecStatus::InvalidArg as i32;
        }
        if len == 0 {
            return MiaoCodecStatus::Ok as i32;
        }
        if data.is_null() {
            return MiaoCodecStatus::InvalidArg as i32;
        }
        // 通过共享引用加 Mutex 锁访问，防止多线程插件并发回调时产生 &mut 别名 UB
        let state = &*ctx.cast::<HostOutputSinkState>();
        let mut inner = state.inner.lock();
        let Some(new_len) = inner.out.len().checked_add(len) else {
            inner.overflowed = true;
            return MiaoCodecStatus::BufferTooSmall as i32;
        };
        if new_len > inner.max_bytes || inner.out.try_reserve(len).is_err() {
            inner.overflowed = true;
            return MiaoCodecStatus::BufferTooSmall as i32;
        }
        inner.out.extend_from_slice(std::slice::from_raw_parts(data, len));
        MiaoCodecStatus::Ok as i32
    }))
    .unwrap_or(MiaoCodecStatus::EncodeError as i32)
}

impl LoadedL3Codec {
    /// 两步宿主托管解码：`probe` → 尺寸/字节预算校验 → 宿主分配 → `decode_into`。
    pub fn decode_bytes(&self, bytes: &[u8], ext: &str, max_edge: u32) -> MiaoResult<L3DecodedRaw> {
        self.decode_bytes_cancellable(bytes, ext, max_edge, None)
    }

    /// 可取消版宿主托管解码：优先复用当前线程所在前台预算池（Preview / ThumbFg），绝不因后台转码池饱和而饥饿。
    pub fn decode_bytes_cancellable(
        &self,
        bytes: &[u8],
        ext: &str,
        max_edge: u32,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<L3DecodedRaw> {
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed("L3 解码输入为空".into()));
        }
        let ext_c = CString::new(ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .map_err(|_| MiaoError::InvalidArgs("扩展名包含非法 NUL 字节".into()))?;
        let mut probe = MiaoCodecProbeInfo::default();
        let probe_rc = unsafe {
            (self.probe_fn)(bytes.as_ptr(), bytes.len(), ext_c.as_ptr(), max_edge, &mut probe)
        };
        if MiaoCodecStatus::from_i32(probe_rc) != MiaoCodecStatus::Ok {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} probe 失败 (status={probe_rc})",
                self.info.name
            )));
        }

        let pixels_n = validate_decode_dims(probe.width, probe.height, &self.info.name)?;
        let pixel_fmt = parse_pixel_format(probe.pixel_format)?;
        let min_bytes = pixels_n
            .checked_mul(pixel_fmt.bytes_per_pixel())
            .ok_or_else(|| MiaoError::DecodeFailed("L3 像素缓冲尺寸溢出".into()))?;
        if probe.required_pixel_bytes < min_bytes || probe.required_pixel_bytes > MAX_DECODE_ALLOC_BYTES {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} 声明异常像素缓冲大小：{} bytes（合法区间 {min_bytes}..={MAX_DECODE_ALLOC_BYTES}）",
                self.info.name, probe.required_pixel_bytes
            )));
        }
        if probe.required_icc_bytes > MAX_PLUGIN_ICC_BYTES {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} 声明异常 ICC 大小：{} bytes",
                self.info.name, probe.required_icc_bytes
            )));
        }

        let _budget = active_decode_budget(BudgetPool::Preview).acquire_cancellable(
            probe.required_pixel_bytes,
            cancel,
            "L3 解码任务已取消",
        )?;
        let mut pixel_buf = vec![0u8; probe.required_pixel_bytes];
        let mut icc_buf = vec![0u8; probe.required_icc_bytes];
        let mut written_icc: usize = 0;

        let dec_rc = unsafe {
            (self.decode_into_fn)(
                bytes.as_ptr(),
                bytes.len(),
                ext_c.as_ptr(),
                max_edge,
                pixel_buf.as_mut_ptr(),
                pixel_buf.len(),
                if icc_buf.is_empty() { ptr::null_mut() } else { icc_buf.as_mut_ptr() },
                icc_buf.len(),
                &mut written_icc,
            )
        };
        if MiaoCodecStatus::from_i32(dec_rc) != MiaoCodecStatus::Ok {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} decode_into 失败 (status={dec_rc})",
                self.info.name
            )));
        }
        pixel_buf.truncate(min_bytes);
        let icc = if written_icc > 0 && written_icc <= icc_buf.len() {
            icc_buf.truncate(written_icc);
            Some(icc_buf)
        } else {
            None
        };

        Ok(L3DecodedRaw {
            plugin_name: self.info.name.clone(),
            width: probe.width,
            height: probe.height,
            natural_width: probe.natural_width.max(probe.width),
            natural_height: probe.natural_height.max(probe.height),
            pixel_format: pixel_fmt,
            color_space: parse_color_space(probe.color_space),
            hdr_kind: parse_hdr_kind(probe.hdr_kind),
            bit_depth: probe.bit_depth.max(8),
            has_alpha: probe.has_alpha != 0,
            max_nits: if probe.max_nits.is_finite() && probe.max_nits > 0.0 {
                probe.max_nits
            } else {
                203.0
            },
            pixels: pixel_buf,
            icc,
        })
    }

    /// 单次流式宿主托管编码（ABI v2）：插件仅编码一次并逐块写入宿主 `Vec<u8>`。
    pub fn encode_rgba8(&self, req: &L3EncodeRequest<'_>) -> MiaoResult<Vec<u8>> {
        self.encode_rgba8_cancellable(req, None)
    }

    /// 可取消版流式宿主托管编码（ABI v2，归属 `BgTranscode` 预算池）。
    pub fn encode_rgba8_cancellable(
        &self,
        req: &L3EncodeRequest<'_>,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<Vec<u8>> {
        let Some(encode_fn) = self.encode_into_fn else {
            return Err(MiaoError::UnsupportedFormat(format!(
                "L3 插件 {} 未导出编码接口",
                self.info.name
            )));
        };
        let pixel_count = validate_decode_dims(req.width, req.height, &self.info.name)?;
        let expected_rgba = pixel_count
            .checked_mul(4)
            .ok_or_else(|| MiaoError::InvalidArgs("L3 编码尺寸溢出".into()))?;
        if req.rgba.len() < expected_rgba {
            return Err(MiaoError::InvalidArgs("L3 编码 RGBA 输入缓冲长度不足".into()));
        }
        let fmt_c = CString::new(req.format_ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .map_err(|_| MiaoError::InvalidArgs("目标格式名非法".into()))?;
        let params = MiaoCodecEncodeParams {
            struct_size: std::mem::size_of::<MiaoCodecEncodeParams>() as u32,
            width: req.width,
            height: req.height,
            quality: req.quality,
            lossless: u8::from(req.lossless),
            chroma_444: u8::from(req.chroma_444),
            has_bg_rgb: u8::from(req.bg_rgb.is_some()),
            bg_rgb: req.bg_rgb.unwrap_or([0, 0, 0]),
            _reserved: [0; 5],
            format_ext_utf8: fmt_c.as_ptr(),
            icc_ptr: req.icc.map_or(ptr::null(), |b| b.as_ptr()),
            icc_len: req.icc.map_or(0, |b| b.len()),
        };

        let _budget = global_budget(BudgetPool::BgTranscode).acquire_cancellable(
            expected_rgba.min(MAX_DECODE_ALLOC_BYTES),
            cancel,
            "L3 编码任务已取消",
        )?;
        let sink_state = HostOutputSinkState::new(MAX_DECODE_ALLOC_BYTES);
        let sink = MiaoCodecOutputSink {
            ctx: ptr::from_ref(&sink_state).cast::<c_void>().cast_mut(),
            write_fn: host_sink_write,
        };
        let enc_rc = unsafe { encode_fn(req.rgba.as_ptr(), expected_rgba, &params, &sink) };
        let inner = sink_state.inner.into_inner();
        if MiaoCodecStatus::from_i32(enc_rc) != MiaoCodecStatus::Ok
            || inner.overflowed
            || inner.out.is_empty()
        {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} 编码失败 (status={enc_rc}, written={}, overflowed={})",
                self.info.name,
                inner.out.len(),
                inner.overflowed
            )));
        }
        Ok(inner.out)
    }

    /// 单次流式无损重打包（ABI v2，如 `libjxl` JPEG⇄JXL）。
    pub fn transcode_bytes(&self, src: &[u8], src_ext: &str, dst_ext: &str) -> MiaoResult<Vec<u8>> {
        self.transcode_bytes_cancellable(src, src_ext, dst_ext, None)
    }

    /// 可取消版单次流式无损重打包（ABI v2，归属 `BgTranscode` 预算池）。
    pub fn transcode_bytes_cancellable(
        &self,
        src: &[u8],
        src_ext: &str,
        dst_ext: &str,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<Vec<u8>> {
        let Some(transcode_fn) = self.transcode_into_fn else {
            return Err(MiaoError::UnsupportedFormat(format!(
                "L3 插件 {} 未导出无损重打包接口",
                self.info.name
            )));
        };
        if src.is_empty() {
            return Err(MiaoError::InvalidArgs("L3 无损转码输入为空".into()));
        }
        let src_c = CString::new(src_ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .map_err(|_| MiaoError::InvalidArgs("源格式名非法".into()))?;
        let dst_c = CString::new(dst_ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .map_err(|_| MiaoError::InvalidArgs("目标格式名非法".into()))?;

        let _budget = global_budget(BudgetPool::BgTranscode).acquire_cancellable(
            src.len().min(MAX_DECODE_ALLOC_BYTES),
            cancel,
            "L3 无损转码任务已取消",
        )?;
        let sink_state = HostOutputSinkState::new(MAX_DECODE_ALLOC_BYTES);
        let sink = MiaoCodecOutputSink {
            ctx: ptr::from_ref(&sink_state).cast::<c_void>().cast_mut(),
            write_fn: host_sink_write,
        };
        let rc = unsafe {
            transcode_fn(src.as_ptr(), src.len(), src_c.as_ptr(), dst_c.as_ptr(), &sink)
        };
        let inner = sink_state.inner.into_inner();
        if MiaoCodecStatus::from_i32(rc) != MiaoCodecStatus::Ok
            || inner.overflowed
            || inner.out.is_empty()
        {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} 无损转码失败 (status={rc}, written={}, overflowed={})",
                self.info.name,
                inner.out.len(),
                inner.overflowed
            )));
        }
        Ok(inner.out)
    }
}

fn parse_pixel_format(raw: u32) -> MiaoResult<MiaoCodecPixelFormat> {
    match raw {
        0 => Ok(MiaoCodecPixelFormat::Rgba8),
        1 => Ok(MiaoCodecPixelFormat::Rgba16F),
        2 => Ok(MiaoCodecPixelFormat::Rgba32F),
        other => Err(MiaoError::DecodeFailed(format!("L3 插件返回未知像素格式：{other}"))),
    }
}

fn parse_color_space(raw: u32) -> MiaoCodecColorSpace {
    match raw {
        1 => MiaoCodecColorSpace::LinearScRgb,
        2 => MiaoCodecColorSpace::LinearDisplayP3,
        3 => MiaoCodecColorSpace::Cmyk8,
        _ => MiaoCodecColorSpace::Srgb8,
    }
}

fn parse_hdr_kind(raw: u32) -> MiaoCodecHdrKind {
    match raw {
        1 => MiaoCodecHdrKind::SceneLinear,
        2 => MiaoCodecHdrKind::DisplayPq,
        3 => MiaoCodecHdrKind::DisplayHlg,
        4 => MiaoCodecHdrKind::GainMap,
        _ => MiaoCodecHdrKind::None,
    }
}
