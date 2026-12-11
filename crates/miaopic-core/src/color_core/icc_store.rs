//! 自由 ICC 静态内置、系统色彩目录只读扫描与用户本地 ICC 空间管理（严格遵守 GPL-3.0 边界）。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use moxcms::{ColorProfile, DataColorSpace, ProfileText};
use serde::Serialize;

/// 静态编译嵌入 CC0-1.0 公有领域微型 CMYK 配置（8.3 KB，100% 符合 GPL-3.0 分发红线）。
pub const BUILTIN_FREE_CMYK_ICC: &[u8] =
    include_bytes!("../../assets/icc/CGATS001Compat-v2-micro.icc");

pub const BUILTIN_CMYK_ID: &str = "builtin:cgats001-micro";
pub const BUILTIN_CMYK_NAME: &str = "CGATS001 Compact (内置 CC0-1.0)";

const MAX_ICC_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CmykProfileEntry {
    pub id: String,
    pub name: String,
    /// `"builtin"` | `"system"` | `"user"`
    pub source: String,
    pub path: Option<String>,
    pub active: bool,
    /// 是否包含双向 `BToA` 表（支持 Lightbox 实时 CMYK 印刷软打样）。
    pub can_soft_proof: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredIcc {
    pub name: String,
    pub path: PathBuf,
    pub is_user: bool,
    pub can_soft_proof: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayIccInfo {
    pub valid: bool,
    pub name: String,
    pub is_identity_srgb: bool,
    pub is_wide_gamut: bool,
    pub path: String,
}

/// 探测本机显示器 RGB ICC 文件的有效性、可读名称、是否为标准 sRGB 与广色域标记。
pub fn probe_display_icc_file(path: &Path) -> DisplayIccInfo {
    let path_str = path.to_string_lossy().into_owned();
    let invalid = || DisplayIccInfo {
        valid: false,
        name: String::new(),
        is_identity_srgb: true,
        is_wide_gamut: false,
        path: path_str.clone(),
    };
    let Ok(meta) = fs::metadata(path) else { return invalid() };
    if meta.len() == 0 || meta.len() > MAX_ICC_FILE_BYTES {
        return invalid();
    }
    let Ok(bytes) = fs::read(path) else { return invalid() };
    let Ok(prof) = ColorProfile::new_from_slice(&bytes) else { return invalid() };
    if prof.color_space != DataColorSpace::Rgb {
        return invalid();
    }
    let fallback = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Display ICC");
    let name = profile_display_name(&prof, fallback);
    let is_identity_srgb = super::ColorCore::is_identity_srgb_icc(&bytes);
    let is_wide_gamut = !is_identity_srgb && super::transform::is_wide_gamut_rgb_profile(&prof);
    DisplayIccInfo {
        valid: true,
        name,
        is_identity_srgb,
        is_wide_gamut,
        path: path_str,
    }
}

/// 使用 `moxcms` 校验字节流是否为合法 CMYK ICC Profile，成功返回可读描述名。
pub fn validate_cmyk_profile(bytes: &[u8]) -> Result<String, String> {
    if bytes.is_empty() {
        return Err("ICC profile 字节为空".into());
    }
    let prof = ColorProfile::new_from_slice(bytes)
        .map_err(|e| format!("解析 ICC profile 失败: {e:?}"))?;
    if prof.color_space != DataColorSpace::Cmyk {
        return Err(format!(
            "期望 CMYK 色彩空间，实际为 {:?}",
            prof.color_space
        ));
    }
    Ok(profile_display_name(&prof, "CMYK Profile"))
}

/// 校验字节流是否为合法 RGB / 显示器 ICC Profile，成功返回可读描述名。
pub fn validate_rgb_profile(bytes: &[u8]) -> Result<String, String> {
    if bytes.is_empty() {
        return Err("ICC profile 字节为空".into());
    }
    let prof = ColorProfile::new_from_slice(bytes)
        .map_err(|e| format!("解析 ICC profile 失败: {e:?}"))?;
    if prof.color_space != DataColorSpace::Rgb {
        return Err(format!(
            "期望 RGB 显示器色彩空间，实际为 {:?}",
            prof.color_space
        ));
    }
    Ok(profile_display_name(&prof, "RGB Display Profile"))
}

/// 从 `moxcms::ColorProfile` 的 `description` 字段提取可读名称。
pub fn profile_display_name(prof: &ColorProfile, fallback: &str) -> String {
    let raw = match &prof.description {
        Some(ProfileText::PlainString(s)) => s.trim().to_string(),
        Some(ProfileText::Description(d)) => {
            if !d.unicode_string.trim().is_empty() {
                d.unicode_string.trim().to_string()
            } else {
                d.ascii_string.trim().to_string()
            }
        }
        Some(ProfileText::Localizable(list)) => list
            .iter()
            .find(|l| !l.value.trim().is_empty())
            .map(|l| l.value.trim().to_string())
            .unwrap_or_default(),
        None => String::new(),
    };
    let clean = raw.trim_matches('\0').trim();
    if clean.is_empty() {
        fallback.to_string()
    } else {
        clean.to_string()
    }
}

/// 只读扫描操作系统本机色彩目录中的 CMYK ICC/ICM（绝不复制或随包分发）。
pub fn scan_os_cmyk_directories() -> Vec<DiscoveredIcc> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Ok(sys_root) = std::env::var("SystemRoot") {
            dirs.push(PathBuf::from(sys_root).join(r"System32\spool\drivers\color"));
        } else {
            dirs.push(PathBuf::from(r"C:\Windows\System32\spool\drivers\color"));
        }
        if let Ok(common) = std::env::var("CommonProgramFiles") {
            dirs.push(PathBuf::from(common).join(r"Adobe\Color\Profiles\Recommended"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/Library/ColorSync/Profiles"));
        dirs.push(PathBuf::from("/System/Library/ColorSync/Profiles"));
        dirs.push(PathBuf::from("/Library/Application Support/Adobe/Color/Profiles/Recommended"));
    }
    #[cfg(target_os = "linux")]
    {
        dirs.push(PathBuf::from("/usr/share/color/icc"));
        dirs.push(PathBuf::from("/usr/local/share/color/icc"));
    }
    scan_cmyk_dirs(&dirs, false)
}

/// 只读扫描用户个人配置目录内自行导入的 CMYK ICC/ICM。
pub fn scan_user_cmyk_directory(dir: &Path) -> Vec<DiscoveredIcc> {
    if !dir.is_dir() {
        return Vec::new();
    }
    scan_cmyk_dirs(&[dir.to_path_buf()], true)
}

fn scan_cmyk_dirs(dirs: &[PathBuf], is_user: bool) -> Vec<DiscoveredIcc> {
    let mut found = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else { continue };
            if !ext.eq_ignore_ascii_case("icc") && !ext.eq_ignore_ascii_case("icm") {
                continue;
            }
            let Some(can_soft_proof) = quick_probe_cmyk_icc(&path) else {
                continue;
            };
            let dedup_key = path.to_string_lossy().to_ascii_lowercase();
            if !seen_paths.insert(dedup_key) {
                continue;
            }
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("CMYK")
                .to_string();
            found.push(DiscoveredIcc { name, path, is_user, can_soft_proof });
        }
    }
    found.sort_by(|a, b| {
        system_cmyk_rank(&b.name)
            .cmp(&system_cmyk_rank(&a.name))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    found
}

/// 判断内存中的 ICC 字节流是否包含 `B2A0` 或 `B2A1` 双向查表（支持 RGB → CMYK 软打样）。
pub fn icc_bytes_support_soft_proof(bytes: &[u8]) -> bool {
    if bytes.len() < 132 || &bytes[16..20] != b"CMYK" || &bytes[36..40] != b"acsp" {
        return false;
    }
    let tag_count = (u32::from_be_bytes([bytes[128], bytes[129], bytes[130], bytes[131]]) as usize).min(256);
    for i in 0..tag_count {
        let off = 132 + i * 12;
        if off + 4 > bytes.len() {
            break;
        }
        let sig = &bytes[off..off + 4];
        if sig == b"B2A0" || sig == b"B2A1" {
            return true;
        }
    }
    false
}

/// 仅读文件前 4 KB 头部与标签目录，判定是否为合法 CMYK ICC 及是否具备双向 `BToA` 软打样能力。
fn quick_probe_cmyk_icc(path: &Path) -> Option<bool> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() < 132 || meta.len() > MAX_ICC_FILE_BYTES {
        return None;
    }
    let mut f = fs::File::open(path).ok()?;
    let read_len = (meta.len() as usize).min(4096);
    let mut head = vec![0u8; read_len];
    f.read_exact(&mut head).ok()?;
    if &head[16..20] != b"CMYK" || &head[36..40] != b"acsp" {
        return None;
    }
    Some(icc_bytes_support_soft_proof(&head))
}

fn system_cmyk_rank(name: &str) -> u32 {
    let lower = name.to_ascii_lowercase();
    if lower.contains("gracol2013") {
        100
    } else if lower.contains("gracol") {
        95
    } else if lower.contains("isocoated_v2") || lower.contains("fogra39") || lower.contains("pso_coated") {
        90
    } else if lower.contains("japancolor") {
        85
    } else if lower.contains("uswebcoatedswop") || lower.contains("swop") {
        80
    } else if lower.contains("rswop") {
        75
    } else {
        10
    }
}

/// 从发现的系统 CMYK ICC 列表中选出优先度最高的本机印刷配置（如 GRACoL / ISOcoated / RSWOP）。
pub fn pick_preferred_system_cmyk(discovered: &[DiscoveredIcc]) -> Option<&DiscoveredIcc> {
    discovered
        .iter()
        .filter(|d| !d.is_user && system_cmyk_rank(&d.name) >= 75)
        .max_by_key(|d| system_cmyk_rank(&d.name))
}

/// 将用户选择的本地 `.icc/.icm` 校验后复制到用户个人配置目录（与安装包物理隔离）。
pub fn copy_user_icc_into_dir(src_path: &Path, user_icc_dir: &Path) -> Result<(String, PathBuf), String> {
    let meta = fs::metadata(src_path).map_err(|e| format!("无法读取 ICC 文件: {e}"))?;
    if meta.len() == 0 || meta.len() > MAX_ICC_FILE_BYTES {
        return Err("ICC 文件为空或体积超过 16 MB 上限".into());
    }
    let bytes = fs::read(src_path).map_err(|e| format!("读取 ICC 字节失败: {e}"))?;
    let desc = validate_cmyk_profile(&bytes)?;

    fs::create_dir_all(user_icc_dir).map_err(|e| format!("创建用户 ICC 目录失败: {e}"))?;
    let file_name = src_path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or("custom-cmyk.icc");
    let dst = user_icc_dir.join(file_name);
    if !same_path_ci(src_path, &dst) {
        fs::write(&dst, &bytes).map_err(|e| format!("保存用户 ICC 失败: {e}"))?;
    }
    Ok((desc, dst))
}

fn same_path_ci(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    cfg!(windows) && a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}
