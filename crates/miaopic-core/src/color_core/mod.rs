//! 统一色彩管理引擎（基于纯 Rust `moxcms`，严格遵循 GPL-3.0 自由 ICC + 系统/用户本地发现边界）。

pub mod icc_store;
pub mod lut3d;
pub mod probe;
pub mod transform;

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use moxcms::{
    ColorProfile, DataColorSpace, Layout, ToneReprCurve, Transform16BitExecutor,
    Transform8BitExecutor, TransformExecutor,
};
use parking_lot::{Mutex, RwLock};

use crate::media::hdr;

pub use icc_store::{
    icc_bytes_support_soft_proof, probe_display_icc_file, CmykProfileEntry, DiscoveredIcc,
    DisplayIccInfo, BUILTIN_CMYK_ID, BUILTIN_CMYK_NAME, BUILTIN_FREE_CMYK_ICC,
};
pub use lut3d::{
    build_3d_lut_33_f32, build_canvas_3d_lut_33_rgba16f, build_srgb_to_screen_strip_rgba8,
    identity_3d_lut_rgba16f_arc, identity_strip_rgba8, identity_strip_rgba8_arc, LUT_3D_F16_LEN,
    LUT_GRID_SIZE, LUT_STRIP_HEIGHT, LUT_STRIP_WIDTH,
};
pub use probe::{
    extract_jpeg_icc_and_exif_adobe_rgb, extract_tiff_color_info, extract_webp_icc,
    probe_source_color_meta,
};
pub use transform::{
    convert_cmyk16_to_srgb8, convert_cmyk8_to_srgb8, convert_rgb16_to_srgb8,
    convert_rgba8_icc_to_srgb8_inplace, oklch_soft_gamut_compress_srgb, tpdf_dither_u8,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkingSpace {
    /// 轨 A：列表缩略图缓存 & 通用 SDR 导出
    Srgb8,
    /// 轨 B：精看视口 / 自由画板 / 软打样统一线性中间态
    LinearDisplayP3Fp16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorModel {
    Rgb,
    Cmyk,
    Gray,
    Lab,
}

impl ColorModel {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Rgb => "RGB",
            Self::Cmyk => "CMYK",
            Self::Gray => "GRAYSCALE",
            Self::Lab => "LAB",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceColorMeta {
    pub model: ColorModel,
    pub profile_name: String,
    pub bit_depth: u8,
    pub is_hdr: bool,
    pub has_gain_map: bool,
    pub needs_wide_pipeline: bool,
}

impl SourceColorMeta {
    pub fn srgb8() -> Self {
        Self {
            model: ColorModel::Rgb,
            profile_name: "sRGB".into(),
            bit_depth: 8,
            is_hdr: false,
            has_gain_map: false,
            needs_wide_pipeline: false,
        }
    }

    pub fn db_icc_label(&self) -> Option<String> {
        let p = &self.profile_name;
        if p.is_empty() || p.eq_ignore_ascii_case("srgb") || p.eq_ignore_ascii_case("grayscale") {
            None
        } else {
            Some(p.clone())
        }
    }
}

struct ActiveCmykState {
    id: String,
    name: String,
    source: String, // "builtin" | "system" | "user"
    path: Option<PathBuf>,
    bytes: Arc<[u8]>,
    profile: ColorProfile,
    t8_srgb: Arc<Transform8BitExecutor>,
    t16_srgb: Arc<Transform16BitExecutor>,
    discovered_system: Vec<DiscoveredIcc>,
    discovered_user: Vec<DiscoveredIcc>,
}

pub struct ColorCore {
    srgb_profile: ColorProfile,
    linear_srgb_profile: ColorProfile,
    display_p3_profile: ColorProfile,
    linear_p3_profile: ColorProfile,
    adobe_rgb_profile: ColorProfile,
    adobe_rgb_icc_bytes: Vec<u8>,
    cmyk: RwLock<ActiveCmykState>,
}

type DynF32Transform = Arc<dyn TransformExecutor<f32> + Send + Sync>;

struct SmallLru<V> {
    cap: usize,
    entries: Mutex<VecDeque<([u8; 32], V)>>,
}

impl<V: Clone> SmallLru<V> {
    fn new(cap: usize) -> Self {
        Self { cap, entries: Mutex::new(VecDeque::with_capacity(cap)) }
    }

    fn get_or_insert_with(&self, key: [u8; 32], build: impl FnOnce() -> V) -> V {
        {
            let mut guard = self.entries.lock();
            if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
                let entry = guard.remove(pos).unwrap();
                let val = entry.1.clone();
                guard.push_back(entry);
                return val;
            }
        }
        let val = build();
        let mut guard = self.entries.lock();
        if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
            let entry = guard.remove(pos).unwrap();
            let existing = entry.1.clone();
            guard.push_back(entry);
            return existing;
        }
        if guard.len() >= self.cap {
            guard.pop_front();
        }
        guard.push_back((key, val.clone()));
        val
    }
}

impl ColorCore {
    pub fn global() -> &'static Self {
        static CORE: OnceLock<ColorCore> = OnceLock::new();
        CORE.get_or_init(Self::new)
    }

    fn new() -> Self {
        let srgb_profile = ColorProfile::new_srgb();
        let mut linear_srgb_profile = ColorProfile::new_srgb();
        // ICC 标准空 LUT 恒等线性曲线（moxcms 走零 powf 的 ToneCurveEvaluatorLinear，正负扩展域均无损直通）
        let linear_trc = ToneReprCurve::Lut(vec![]);
        linear_srgb_profile.red_trc = Some(linear_trc.clone());
        linear_srgb_profile.green_trc = Some(linear_trc.clone());
        linear_srgb_profile.blue_trc = Some(linear_trc.clone());
        linear_srgb_profile.cicp = None;

        let display_p3_profile = ColorProfile::new_display_p3();
        let mut linear_p3_profile = ColorProfile::new_display_p3();
        linear_p3_profile.red_trc = Some(linear_trc.clone());
        linear_p3_profile.green_trc = Some(linear_trc.clone());
        linear_p3_profile.blue_trc = Some(linear_trc);
        linear_p3_profile.cicp = None;

        let adobe_rgb_profile = ColorProfile::new_adobe_rgb();
        let adobe_rgb_icc_bytes = adobe_rgb_profile.encode().unwrap_or_default();

        let discovered_system = icc_store::scan_os_cmyk_directories();
        let state = Self::init_cmyk_state(&srgb_profile, discovered_system);

        Self {
            srgb_profile,
            linear_srgb_profile,
            display_p3_profile,
            linear_p3_profile,
            adobe_rgb_profile,
            adobe_rgb_icc_bytes,
            cmyk: RwLock::new(state),
        }
    }

    fn init_cmyk_state(
        srgb: &ColorProfile,
        discovered_system: Vec<DiscoveredIcc>,
    ) -> ActiveCmykState {
        // 1. 显式环境变量优先（用于测试与高级用户覆盖）
        if let Ok(env_path) = std::env::var("MIAOPIC_CMYK_ICC") {
            let pb = PathBuf::from(&env_path);
            if let Ok(bytes) = fs::read(&pb) {
                if let Ok(st) = Self::build_cmyk_state(
                    srgb,
                    format!("user:{}", pb.to_string_lossy()),
                    "user",
                    Some(pb),
                    Arc::from(bytes.into_boxed_slice()),
                    discovered_system.clone(),
                    Vec::new(),
                ) {
                    return st;
                }
            }
        }
        // 2. 自动发现本机操作系统已安装的印刷 CMYK ICC（只读加载，不随包分发）
        if let Some(sys) = icc_store::pick_preferred_system_cmyk(&discovered_system) {
            if let Ok(bytes) = fs::read(&sys.path) {
                if let Ok(st) = Self::build_cmyk_state(
                    srgb,
                    format!("system:{}", sys.path.to_string_lossy()),
                    "system",
                    Some(sys.path.clone()),
                    Arc::from(bytes.into_boxed_slice()),
                    discovered_system.clone(),
                    Vec::new(),
                ) {
                    return st;
                }
            }
        }
        // 3. 兜底内置 CC0-1.0 自由 CMYK ICC（永不失败）
        Self::build_cmyk_state(
            srgb,
            BUILTIN_CMYK_ID.to_string(),
            "builtin",
            None,
            Arc::from(BUILTIN_FREE_CMYK_ICC),
            discovered_system,
            Vec::new(),
        )
        .expect("内置 CC0-1.0 CGATS001Compat-v2-micro.icc 必须有效")
    }

    fn build_cmyk_state(
        srgb: &ColorProfile,
        id: String,
        source: &str,
        path: Option<PathBuf>,
        bytes: Arc<[u8]>,
        discovered_system: Vec<DiscoveredIcc>,
        discovered_user: Vec<DiscoveredIcc>,
    ) -> Result<ActiveCmykState, String> {
        let prof = ColorProfile::new_from_slice(&bytes)
            .map_err(|e| format!("解析 CMYK ICC 失败: {e:?}"))?;
        if prof.color_space != DataColorSpace::Cmyk {
            return Err(format!("期望 CMYK Profile，实际为 {:?}", prof.color_space));
        }
        let opts = transform::cmyk_transform_options();
        let t8_srgb = prof
            .create_transform_8bit(Layout::Rgba, srgb, Layout::Rgb, opts)
            .map_err(|e| format!("创建 CMYK8→sRGB 变换失败: {e:?}"))?;
        let t16_srgb = prof
            .create_transform_16bit(Layout::Rgba, srgb, Layout::Rgb, opts)
            .map_err(|e| format!("创建 CMYK16→sRGB 变换失败: {e:?}"))?;
        let name = if source == "builtin" {
            BUILTIN_CMYK_NAME.to_string()
        } else {
            let fallback = path
                .as_deref()
                .and_then(|p| p.file_stem())
                .and_then(|s| s.to_str())
                .unwrap_or("CMYK ICC");
            icc_store::profile_display_name(&prof, fallback)
        };
        Ok(ActiveCmykState {
            id,
            name,
            source: source.to_string(),
            path,
            bytes,
            profile: prof,
            t8_srgb,
            t16_srgb,
            discovered_system,
            discovered_user,
        })
    }

    pub fn srgb_profile(&self) -> &ColorProfile { &self.srgb_profile }
    pub fn linear_srgb_profile(&self) -> &ColorProfile { &self.linear_srgb_profile }
    pub fn display_p3_profile(&self) -> &ColorProfile { &self.display_p3_profile }
    pub fn linear_display_p3_profile(&self) -> &ColorProfile { &self.linear_p3_profile }
    pub fn adobe_rgb_profile(&self) -> &ColorProfile { &self.adobe_rgb_profile }
    pub fn adobe_rgb_icc_bytes(&self) -> &[u8] { &self.adobe_rgb_icc_bytes }

    /// 刷新用户本地 ICC 目录（启动或导入新配置后调用）。
    pub fn refresh_user_icc_dir(&self, user_icc_dir: &Path) {
        self.cmyk.write().discovered_user = icc_store::scan_user_cmyk_directory(user_icc_dir);
    }

    /// 列出全部可用 CMYK 兜底配置（内置 CC0 + 系统只读发现 + 用户个人导入）。
    pub fn list_cmyk_profiles(&self) -> Vec<CmykProfileEntry> {
        let st = self.cmyk.read();
        let mut out = vec![CmykProfileEntry {
            id: BUILTIN_CMYK_ID.to_string(),
            name: BUILTIN_CMYK_NAME.to_string(),
            source: "builtin".to_string(),
            path: None,
            active: st.id == BUILTIN_CMYK_ID,
            can_soft_proof: icc_bytes_support_soft_proof(BUILTIN_FREE_CMYK_ICC),
        }];
        for d in &st.discovered_user {
            let p_str = d.path.to_string_lossy().into_owned();
            let id = format!("user:{p_str}");
            out.push(CmykProfileEntry {
                active: st.id == id || st.path.as_deref() == Some(d.path.as_path()),
                id,
                name: d.name.clone(),
                source: "user".to_string(),
                path: Some(p_str),
                can_soft_proof: d.can_soft_proof,
            });
        }
        for d in &st.discovered_system {
            let p_str = d.path.to_string_lossy().into_owned();
            let id = format!("system:{p_str}");
            out.push(CmykProfileEntry {
                active: st.id == id || st.path.as_deref() == Some(d.path.as_path()),
                id,
                name: d.name.clone(),
                source: "system".to_string(),
                path: Some(p_str),
                can_soft_proof: d.can_soft_proof,
            });
        }
        out
    }

    /// 切换默认 CMYK 兜底回内置 CC0-1.0 微型配置。
    pub fn set_cmyk_fallback_builtin(&self) -> Result<(), String> {
        let mut guard = self.cmyk.write();
        let next = Self::build_cmyk_state(
            &self.srgb_profile,
            BUILTIN_CMYK_ID.to_string(),
            "builtin",
            None,
            Arc::from(BUILTIN_FREE_CMYK_ICC),
            guard.discovered_system.clone(),
            guard.discovered_user.clone(),
        )?;
        *guard = next;
        Ok(())
    }

    /// 切换默认 CMYK 兜底为指定本地 `.icc/.icm` 路径（系统目录或用户导入目录）。
    pub fn set_cmyk_fallback_path(&self, local_path: &Path, is_user: bool) -> Result<String, String> {
        let bytes = fs::read(local_path).map_err(|e| format!("读取本地 CMYK ICC 失败: {e}"))?;
        let source = if is_user { "user" } else { "system" };
        let id = format!("{source}:{}", local_path.to_string_lossy());
        let mut guard = self.cmyk.write();
        let next = Self::build_cmyk_state(
            &self.srgb_profile,
            id,
            source,
            Some(local_path.to_path_buf()),
            Arc::from(bytes.into_boxed_slice()),
            guard.discovered_system.clone(),
            guard.discovered_user.clone(),
        )?;
        let active_name = next.name.clone();
        *guard = next;
        Ok(active_name)
    }

    /// 导入本地 `.icc/.icm` 至用户个人目录并自动设为当前 CMYK 兜底。
    pub fn import_and_activate_user_cmyk_icc(
        &self,
        src_path: &Path,
        user_icc_dir: &Path,
    ) -> Result<CmykProfileEntry, String> {
        let (desc, dst_path) = icc_store::copy_user_icc_into_dir(src_path, user_icc_dir)?;
        self.refresh_user_icc_dir(user_icc_dir);
        let name = self.set_cmyk_fallback_path(&dst_path, true)?;
        let p_str = dst_path.to_string_lossy().into_owned();
        let can_soft_proof = fs::read(&dst_path)
            .map(|b| icc_bytes_support_soft_proof(&b))
            .unwrap_or(false);
        Ok(CmykProfileEntry {
            id: format!("user:{p_str}"),
            name: if name.is_empty() { desc } else { name },
            source: "user".to_string(),
            path: Some(p_str),
            active: true,
            can_soft_proof,
        })
    }

    pub fn active_cmyk_summary(&self) -> (String, String, Option<String>) {
        let st = self.cmyk.read();
        (st.name.clone(), st.source.clone(), st.path.as_ref().map(|p| p.to_string_lossy().into_owned()))
    }

    pub fn active_cmyk_bytes(&self) -> Arc<[u8]> { Arc::clone(&self.cmyk.read().bytes) }
    pub fn active_cmyk_profile(&self) -> ColorProfile { self.cmyk.read().profile.clone() }

    pub fn resolve_cmyk8_to_srgb_transform(
        &self,
        embedded_icc: Option<&[u8]>,
    ) -> Result<Arc<Transform8BitExecutor>, String> {
        self.resolve_cmyk8_to_srgb_transform_flagged(embedded_icc).map(|(t, _)| t)
    }

    pub(crate) fn resolve_cmyk8_to_srgb_transform_flagged(
        &self,
        embedded_icc: Option<&[u8]>,
    ) -> Result<(Arc<Transform8BitExecutor>, bool), String> {
        type Cmyk8Cache = SmallLru<Option<Arc<Transform8BitExecutor>>>;
        static CACHE: OnceLock<Cmyk8Cache> = OnceLock::new();
        if let Some(icc) = embedded_icc.filter(|b| !b.is_empty()) {
            let key = *blake3::hash(icc).as_bytes();
            let cached = CACHE.get_or_init(|| SmallLru::new(32)).get_or_insert_with(key, || {
                let prof = ColorProfile::new_from_slice(icc)
                    .ok()
                    .filter(|p| p.color_space == DataColorSpace::Cmyk)?;
                prof.create_transform_8bit(
                    Layout::Rgba,
                    &self.srgb_profile,
                    Layout::Rgb,
                    transform::cmyk_transform_options(),
                )
                .ok()
            });
            if let Some(t) = cached {
                return Ok((t, true));
            }
        }
        Ok((Arc::clone(&self.cmyk.read().t8_srgb), false))
    }

    pub fn resolve_cmyk16_to_srgb_transform(
        &self,
        embedded_icc: Option<&[u8]>,
    ) -> Result<Arc<Transform16BitExecutor>, String> {
        self.resolve_cmyk16_to_srgb_transform_flagged(embedded_icc).map(|(t, _)| t)
    }

    pub(crate) fn resolve_cmyk16_to_srgb_transform_flagged(
        &self,
        embedded_icc: Option<&[u8]>,
    ) -> Result<(Arc<Transform16BitExecutor>, bool), String> {
        type Cmyk16Cache = SmallLru<Option<Arc<Transform16BitExecutor>>>;
        static CACHE: OnceLock<Cmyk16Cache> = OnceLock::new();
        if let Some(icc) = embedded_icc.filter(|b| !b.is_empty()) {
            let key = *blake3::hash(icc).as_bytes();
            let cached = CACHE.get_or_init(|| SmallLru::new(32)).get_or_insert_with(key, || {
                let prof = ColorProfile::new_from_slice(icc)
                    .ok()
                    .filter(|p| p.color_space == DataColorSpace::Cmyk)?;
                prof.create_transform_16bit(
                    Layout::Rgba,
                    &self.srgb_profile,
                    Layout::Rgb,
                    transform::cmyk_transform_options(),
                )
                .ok()
            });
            if let Some(t) = cached {
                return Ok((t, true));
            }
        }
        Ok((Arc::clone(&self.cmyk.read().t16_srgb), false))
    }

    /// 轨 B 专用：创建并 LRU 缓存 `CMYK f32 [0..1] → Linear Display P3 f32` 变换（优先内嵌 ICC，否则回退活动 CMYK 配置）。
    pub fn resolve_cmyk_to_linear_p3_f32(
        &self,
        embedded_icc: Option<&[u8]>,
    ) -> Result<Arc<dyn TransformExecutor<f32> + Send + Sync>, String> {
        type CmykP3Cache = SmallLru<Option<DynF32Transform>>;
        static CACHE: OnceLock<CmykP3Cache> = OnceLock::new();
        let cache = CACHE.get_or_init(|| SmallLru::new(32));
        let mut opts = transform::cmyk_transform_options();
        opts.allow_extended_range_rgb_xyz = true;

        if let Some(icc) = embedded_icc.filter(|b| !b.is_empty()) {
            let key = *blake3::hash(icc).as_bytes();
            let cached = cache.get_or_insert_with(key, || {
                let prof = ColorProfile::new_from_slice(icc)
                    .ok()
                    .filter(|p| p.color_space == DataColorSpace::Cmyk)?;
                prof.create_transform_f32(Layout::Rgba, &self.linear_p3_profile, Layout::Rgb, opts)
                    .ok()
            });
            if let Some(t) = cached {
                return Ok(t);
            }
        }

        let active_bytes = self.active_cmyk_bytes();
        let active_key = *blake3::hash(&active_bytes).as_bytes();
        if let Some(t) = cache.get_or_insert_with(active_key, || {
            let prof = self.cmyk.read().profile.clone();
            prof.create_transform_f32(Layout::Rgba, &self.linear_p3_profile, Layout::Rgb, opts)
                .ok()
        }) {
            return Ok(t);
        }
        Err("创建 CMYK→LinearP3 变换失败".into())
    }

    /// 轨 B 专用：创建并 LRU 缓存 `RGB f32 [0..1] → Linear Display P3 f32` 变换（支持内嵌宽色域 ICC 或 sRGB 16-bit 线性化）。
    pub fn build_rgb_to_linear_p3_f32(
        &self,
        embedded_icc: Option<&[u8]>,
    ) -> Result<(Arc<dyn TransformExecutor<f32> + Send + Sync>, String), String> {
        type RgbP3Cache = SmallLru<Option<(DynF32Transform, String)>>;
        static CACHE: OnceLock<RgbP3Cache> = OnceLock::new();
        static DEFAULT_SRGB_P3: OnceLock<DynF32Transform> = OnceLock::new();

        if let Some(icc) = embedded_icc.filter(|b| !b.is_empty()) {
            let key = *blake3::hash(icc).as_bytes();
            let cached = CACHE.get_or_init(|| SmallLru::new(32)).get_or_insert_with(key, || {
                let prof = ColorProfile::new_from_slice(icc)
                    .ok()
                    .filter(|p| p.color_space == DataColorSpace::Rgb)?;
                let label = icc_store::profile_display_name(&prof, "Wide RGB");
                let t = prof
                    .create_transform_f32(
                        Layout::Rgb,
                        &self.linear_p3_profile,
                        Layout::Rgb,
                        transform::rgb_transform_options(true),
                    )
                    .ok()?;
                Some((t, label))
            });
            if let Some((t, label)) = cached {
                return Ok((t, label));
            }
        }

        if let Some(t) = DEFAULT_SRGB_P3.get() {
            return Ok((Arc::clone(t), "sRGB".to_string()));
        }
        let t = self
            .srgb_profile
            .create_transform_f32(
                Layout::Rgb,
                &self.linear_p3_profile,
                Layout::Rgb,
                transform::rgb_transform_options(true),
            )
            .map_err(|e| format!("创建 RGB→LinearP3 变换失败: {e:?}"))?;
        let _ = DEFAULT_SRGB_P3.set(Arc::clone(&t));
        Ok((t, "sRGB".to_string()))
    }

    /// 严格识别标准非线性 sRGB ICC（64 项内容哈希 LRU 缓存，避免每张缩略图重复解析 ICC 与跑 4 点 moxcms 探针；绝不误判含 `"sRGB"` 字样的显示器校准配置）。
    pub fn is_identity_srgb_icc(icc: &[u8]) -> bool {
        if icc.is_empty() {
            return false;
        }
        type IdentitySrgbCache =
            parking_lot::Mutex<std::collections::VecDeque<([u8; 32], bool)>>;
        static IDENTITY_CACHE: OnceLock<IdentitySrgbCache> = OnceLock::new();
        let key = *blake3::hash(icc).as_bytes();
        let cache = IDENTITY_CACHE
            .get_or_init(|| parking_lot::Mutex::new(std::collections::VecDeque::with_capacity(64)));
        {
            let mut guard = cache.lock();
            if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
                let entry = guard.remove(pos).unwrap();
                let res = entry.1;
                guard.push_back(entry);
                return res;
            }
        }
        let res = Self::compute_is_identity_srgb_icc(icc);
        let mut guard = cache.lock();
        if guard.iter().all(|(k, _)| *k != key) {
            if guard.len() >= 64 {
                guard.pop_front();
            }
            guard.push_back((key, res));
        }
        res
    }

    fn compute_is_identity_srgb_icc(icc: &[u8]) -> bool {
        let Some(desc) = hdr::extract_icc_description_ascii(icc) else { return false };
        if !is_standard_srgb_description(&desc) {
            return false;
        }
        let Ok(prof) = ColorProfile::new_from_slice(icc) else {
            // 仅含合法头部与标准 sRGB desc 标签的极简桩 Profile：以严格名称匹配放行
            return true;
        };
        if prof.color_space != DataColorSpace::Rgb || !prof.is_matrix_shaper() {
            return false;
        }
        if prof.lut_a_to_b_perceptual.is_some()
            || prof.lut_a_to_b_colorimetric.is_some()
            || prof.lut_a_to_b_saturation.is_some()
        {
            return false;
        }
        if let Some(cicp) = prof.cicp {
            if cicp.color_primaries != moxcms::CicpColorPrimaries::Bt709
                || !matches!(
                    cicp.transfer_characteristics,
                    moxcms::TransferCharacteristics::Srgb
                        | moxcms::TransferCharacteristics::Bt709
                        | moxcms::TransferCharacteristics::Unspecified
                )
            {
                return false;
            }
        }
        let srgb = ColorProfile::new_srgb();
        let dr = (prof.red_colorant.x - srgb.red_colorant.x).abs()
            + (prof.red_colorant.y - srgb.red_colorant.y).abs()
            + (prof.red_colorant.z - srgb.red_colorant.z).abs();
        let dg = (prof.green_colorant.x - srgb.green_colorant.x).abs()
            + (prof.green_colorant.y - srgb.green_colorant.y).abs()
            + (prof.green_colorant.z - srgb.green_colorant.z).abs();
        let db = (prof.blue_colorant.x - srgb.blue_colorant.x).abs()
            + (prof.blue_colorant.y - srgb.blue_colorant.y).abs()
            + (prof.blue_colorant.z - srgb.blue_colorant.z).abs();
        if dr + dg + db > 0.025 {
            return false;
        }
        // 4 点色彩恒等抽检（防止白点或自定义 Gamma 曲线偏移的显示器配置文件冒充标准 sRGB）
        let Ok(t) = prof.create_transform_8bit(
            Layout::Rgb,
            &srgb,
            Layout::Rgb,
            transform::rgb_transform_options(false),
        ) else {
            return false;
        };
        let probe_in: [u8; 12] = [0, 0, 0, 64, 128, 192, 180, 90, 45, 255, 255, 255];
        let mut probe_out = [0u8; 12];
        if t.transform(&probe_in, &mut probe_out).is_err() {
            return false;
        }
        probe_in
            .iter()
            .zip(probe_out.iter())
            .all(|(&a, &b)| a.abs_diff(b) <= 2)
    }
}

pub(crate) fn is_standard_srgb_description(desc: &str) -> bool {
    let norm = desc.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return false;
    }
    if matches!(
        norm.as_str(),
        "srgb"
            | "srgb iec61966-2.1"
            | "srgb iec61966-2-1"
            | "srgb built-in"
            | "srgb color space profile"
            | "srgb colour space profile"
            | "srgb2014"
            | "srgb v2"
            | "srgb v4"
            | "srgb_v4_icc_preference"
            | "iec 61966-2.1 default rgb colour space - srgb"
            | "iec 61966-2-1 default rgb colour space - srgb"
            | "rt_srgb"
            | "rtv4_srgb"
            | "gimp built-in srgb"
            | "skia srgb"
            | "lcms srgb"
            | "c2"
    ) {
        return true;
    }
    let starts_standard = norm.starts_with("srgb iec61966")
        || norm.starts_with("srgb v2")
        || norm.starts_with("srgb v4")
        || norm.starts_with("srgb2014");
    let has_disallowed = [
        "mode", "monitor", "display", "calibrated", "custom", "wide", "p3", "adobe", "prophoto",
        "2020", "2100", "linear", "pq", "hlg", "scrgb", "gamma",
    ]
    .iter()
    .any(|k| norm.contains(k));
    starts_standard && !has_disallowed
}

/// 将 FFI 渲染意图枚举码映射为 `moxcms::RenderingIntent`（`0 = Perceptual`, `1 = RelativeColorimetric`）。
pub fn rendering_intent_from_u8(code: u8) -> moxcms::RenderingIntent {
    match code {
        1 => moxcms::RenderingIntent::RelativeColorimetric,
        2 => moxcms::RenderingIntent::Saturation,
        3 => moxcms::RenderingIntent::AbsoluteColorimetric,
        _ => moxcms::RenderingIntent::Perceptual,
    }
}

#[cfg(test)]
#[path = "color_core_tests.rs"]
mod tests;
