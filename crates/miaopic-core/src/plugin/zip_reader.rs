//! 零外部依赖的纯 Rust 安全 ZIP 解压器（基于 `flate2`，供 `.mplugin` / `.zip` 插件包导入）。
//!
//! 安全防线：
//! - 严禁 Zip Slip（拦截 `..`、绝对路径、盘符、反斜杠越界、NUL 字节）；
//! - 限制单包最大条目数（2000）与解压总字节数（256 MB），防御 Zip Bomb；
//! - 拒绝符号链接（Unix mode `0o120000`）与重复/大小写冲突路径；
//! - 支持标准 Stored (0) 与 Deflate (8) 两种压缩方法。

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use flate2::read::DeflateDecoder;

use crate::db::util::is_windows_reserved_name;
use crate::error::{MiaoError, MiaoResult};

const SIG_LOCAL_HEADER: u32 = 0x0403_4b50;
const SIG_CENTRAL_DIR: u32 = 0x0201_4b50;
const SIG_EOCD: u32 = 0x0605_4b50;

pub const MAX_ZIP_ENTRIES: usize = 2_000;
pub const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_ZIP_PATH_DEPTH: usize = 32;

fn zip_err(msg: impl Into<String>) -> MiaoError {
    MiaoError::InvalidArgs(msg.into())
}

macro_rules! ensure_zip {
    ($cond:expr, $($arg:tt)+) => {
        if !$cond {
            return Err(MiaoError::InvalidArgs(format!($($arg)+)));
        }
    };
}

/// 校验并解析后的单个 ZIP 条目元数据。
#[derive(Debug, Clone)]
pub struct ZipEntryInfo {
    /// 规范化 POSIX 相对路径（已清除前导 `./`，不含 `..`）
    pub rel_path: String,
    pub is_dir: bool,
    pub method: u16,
    pub crc32: u32,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub local_header_offset: u64,
    pub unix_mode: u32,
}

/// 内存中的安全 ZIP 归档视图。
pub struct SafeZipArchive {
    data: Vec<u8>,
    entries: Vec<ZipEntryInfo>,
}

impl SafeZipArchive {
    /// 从字节缓冲解析 ZIP 中央目录并完成全量路径与大小安全校验。
    pub fn from_bytes(data: Vec<u8>) -> MiaoResult<Self> {
        ensure_zip!(data.len() >= 22, "插件包不是有效的 ZIP 文件（体积过小）");
        let eocd_pos = find_eocd(&data)
            .ok_or_else(|| zip_err("插件包缺少 ZIP 中央目录尾记录（可能已损坏）"))?;

        let total_entries = read_u16(&data, eocd_pos + 10)? as usize;
        let cd_size = read_u32(&data, eocd_pos + 12)? as usize;
        let cd_offset = read_u32(&data, eocd_pos + 16)? as usize;

        ensure_zip!(
            total_entries <= MAX_ZIP_ENTRIES,
            "插件包文件数量超限（{total_entries} > {MAX_ZIP_ENTRIES}）"
        );
        let cd_end = cd_offset
            .checked_add(cd_size)
            .ok_or_else(|| zip_err("ZIP 中央目录偏移溢出"))?;
        ensure_zip!(cd_end <= data.len(), "ZIP 中央目录越界（文件可能不完整）");

        let mut cursor = cd_offset;
        let mut entries = Vec::with_capacity(total_entries);
        let mut seen_paths = HashSet::with_capacity(total_entries);
        let mut total_uncompressed: u64 = 0;

        for _ in 0..total_entries {
            ensure_zip!(cursor + 46 <= cd_end, "ZIP 中央目录条目截断");
            ensure_zip!(read_u32(&data, cursor)? == SIG_CENTRAL_DIR, "ZIP 中央目录签名无效");
            ensure_zip!((read_u16(&data, cursor + 8)? & 0x0001) == 0, "不支持加密的插件压缩包");

            let method = read_u16(&data, cursor + 10)?;
            let crc32 = read_u32(&data, cursor + 16)?;
            let comp_size = u64::from(read_u32(&data, cursor + 20)?);
            let uncomp_size = u64::from(read_u32(&data, cursor + 24)?);
            let name_len = read_u16(&data, cursor + 28)? as usize;
            let extra_len = read_u16(&data, cursor + 30)? as usize;
            let comment_len = read_u16(&data, cursor + 32)? as usize;
            let ext_attrs = read_u32(&data, cursor + 38)?;
            let local_offset = u64::from(read_u32(&data, cursor + 42)?);

            // 拒绝 Unix symlink（高位 16-bit 文件类型 == 0o120000）
            ensure_zip!(((ext_attrs >> 16) & 0o170000) != 0o120000, "插件包内禁止包含符号链接");

            let name_start = cursor + 46;
            let name_end = name_start + name_len;
            let next_cursor = name_end + extra_len + comment_len;
            ensure_zip!(next_cursor <= cd_end, "ZIP 条目文件名或扩展段越界");

            let raw_name = String::from_utf8_lossy(&data[name_start..name_end]).into_owned();
            let is_dir = raw_name.ends_with('/') || raw_name.ends_with('\\');
            let rel_path = sanitize_rel_path(&raw_name, "插件包", true)?;

            if !is_dir {
                ensure_zip!(
                    method == 0 || method == 8,
                    "不支持的 ZIP 压缩算法（method={method}），请使用标准 Deflate 或 Store 打包"
                );
                total_uncompressed = total_uncompressed.saturating_add(uncomp_size);
                ensure_zip!(
                    total_uncompressed <= MAX_ZIP_UNCOMPRESSED_BYTES,
                    "插件包解压总体积超限（>{} MB）",
                    MAX_ZIP_UNCOMPRESSED_BYTES / (1024 * 1024)
                );
            }

            if !rel_path.is_empty() {
                // 拒绝重复或大小写冲突路径（防 ZIP 双 manifest.json / MANIFEST.JSON 覆写提权）
                ensure_zip!(
                    seen_paths.insert(rel_path.to_ascii_lowercase()),
                    "插件包包含重复或大小写冲突路径: {rel_path}"
                );
                entries.push(ZipEntryInfo {
                    rel_path,
                    is_dir,
                    method,
                    crc32,
                    compressed_size: comp_size,
                    uncompressed_size: uncomp_size,
                    local_header_offset: local_offset,
                    unix_mode: (ext_attrs >> 16) & 0o777,
                });
            }
            cursor = next_cursor;
        }

        Ok(Self { data, entries })
    }

    pub fn open(path: &Path) -> MiaoResult<Self> {
        let meta = fs::metadata(path).map_err(|e| zip_err(format!("读取插件包失败: {e}")))?;
        ensure_zip!(
            meta.len() <= MAX_ZIP_UNCOMPRESSED_BYTES,
            "插件压缩包体积过大（上限 {} MB）",
            MAX_ZIP_UNCOMPRESSED_BYTES / (1024 * 1024)
        );
        let bytes = fs::read(path).map_err(|e| zip_err(format!("读取插件包字节失败: {e}")))?;
        Self::from_bytes(bytes)
    }

    pub fn entries(&self) -> &[ZipEntryInfo] {
        &self.entries
    }

    /// 读取单个非目录条目的解压字节（严格按上限截断防 Zip Bomb）。
    pub fn read_entry(&self, entry: &ZipEntryInfo) -> MiaoResult<Vec<u8>> {
        if entry.is_dir {
            return Ok(Vec::new());
        }
        let off = entry.local_header_offset as usize;
        ensure_zip!(off + 30 <= self.data.len(), "ZIP 本地文件头越界");
        ensure_zip!(read_u32(&self.data, off)? == SIG_LOCAL_HEADER, "ZIP 本地文件头签名无效");
        let data_start = off + 30 + read_u16(&self.data, off + 26)? as usize + read_u16(&self.data, off + 28)? as usize;
        let data_end = data_start
            .checked_add(entry.compressed_size as usize)
            .ok_or_else(|| zip_err("ZIP 压缩数据长度溢出"))?;
        ensure_zip!(data_end <= self.data.len(), "ZIP 条目压缩数据截断");
        let raw = &self.data[data_start..data_end];

        let out = match entry.method {
            0 => raw.to_vec(),
            8 => {
                let cap = entry.uncompressed_size.min(4 * 1024 * 1024) as usize;
                let mut out = Vec::with_capacity(cap);
                DeflateDecoder::new(raw)
                    .take(MAX_ZIP_UNCOMPRESSED_BYTES + 1)
                    .read_to_end(&mut out)
                    .map_err(|e| zip_err(format!("解压 {} 失败: {e}", entry.rel_path)))?;
                ensure_zip!((out.len() as u64) <= MAX_ZIP_UNCOMPRESSED_BYTES, "解压结果超过安全体积上限");
                out
            }
            other => return Err(zip_err(format!("不支持的 ZIP 压缩算法: {other}"))),
        };

        ensure_zip!(
            (out.len() as u64) == entry.uncompressed_size,
            "ZIP 条目 {} 解压长度与中央目录不匹配（预期 {}，实际 {}）",
            entry.rel_path,
            entry.uncompressed_size,
            out.len()
        );
        let actual_crc = crc32_ieee(&out);
        ensure_zip!(
            actual_crc == entry.crc32,
            "ZIP 条目 {} CRC-32 校验失败（预期 {:#010x}，实际 {:#010x}，插件包已损坏或被篡改）",
            entry.rel_path,
            entry.crc32,
            actual_crc
        );
        Ok(out)
    }

    /// 将归档内满足 `strip_prefix`（如单层包装目录 `my-plugin/`）的全部文件安全解压到 `dest_dir`。
    pub fn extract_to(&self, dest_dir: &Path, strip_prefix: &str) -> MiaoResult<(usize, u64)> {
        fs::create_dir_all(dest_dir)
            .map_err(|e| MiaoError::Unknown(format!("创建解压目录失败: {e}")))?;
        let (mut files_written, mut total_bytes) = (0usize, 0u64);

        for entry in &self.entries {
            let trimmed = if strip_prefix.is_empty() {
                entry.rel_path.as_str()
            } else {
                match entry.rel_path.strip_prefix(strip_prefix) {
                    Some(rest) => rest,
                    None => continue,
                }
            };
            if trimmed.is_empty() {
                continue;
            }
            let target = join_safe_path(dest_dir, trimmed)?;
            if entry.is_dir {
                fs::create_dir_all(&target)
                    .map_err(|e| MiaoError::Unknown(format!("创建子目录失败: {e}")))?;
                continue;
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| MiaoError::Unknown(format!("创建父目录失败: {e}")))?;
            }
            let content = self.read_entry(entry)?;
            total_bytes = total_bytes.saturating_add(content.len() as u64);
            ensure_zip!(
                total_bytes <= MAX_ZIP_UNCOMPRESSED_BYTES,
                "解压总体积超过 {} MB 上限",
                MAX_ZIP_UNCOMPRESSED_BYTES / (1024 * 1024)
            );
            fs::write(&target, &content)
                .map_err(|e| MiaoError::Unknown(format!("写入插件文件失败: {e}")))?;
            #[cfg(unix)]
            if (entry.unix_mode & 0o111) != 0 {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o755));
            }
            files_written += 1;
        }
        Ok((files_written, total_bytes))
    }
}

/// 构造一个未压缩（Stored）的最小合法 ZIP 字节流（供单测与打包辅助使用）。
#[cfg(test)]
pub fn build_stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let (offset, crc, nb) = (out.len() as u32, crc32_ieee(data), name.as_bytes());
        let (nlen, size) = (nb.len() as u16, data.len() as u32);
        let mut common = Vec::with_capacity(26);
        common.extend_from_slice(&20u16.to_le_bytes());
        common.extend_from_slice(&0x0800u16.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        common.extend_from_slice(&0u32.to_le_bytes());
        common.extend_from_slice(&crc.to_le_bytes());
        common.extend_from_slice(&size.to_le_bytes());
        common.extend_from_slice(&size.to_le_bytes());
        common.extend_from_slice(&nlen.to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());

        out.extend_from_slice(&SIG_LOCAL_HEADER.to_le_bytes());
        out.extend_from_slice(&common);
        out.extend_from_slice(nb);
        out.extend_from_slice(data);

        central.extend_from_slice(&SIG_CENTRAL_DIR.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&common);
        central.extend_from_slice(&[0u8; 10]); // comment/disk/internal/external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(nb);
    }
    let (cd_offset, cd_size, count) = (out.len() as u32, central.len() as u32, files.len() as u16);
    out.extend_from_slice(&central);
    out.extend_from_slice(&SIG_EOCD.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

pub(crate) fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

/// 判断单个文件名段是否非法（尾随点/空格或 Windows 保留设备名）。
pub(crate) fn is_invalid_win_segment(segment: &str) -> bool {
    segment.ends_with('.') || segment.ends_with(' ') || is_windows_reserved_name(segment)
}

/// 统一相对路径安全规范化与校验（防 Zip Slip、绝对路径、盘符、保留设备名与超深嵌套）。
pub(crate) fn sanitize_rel_path(raw: &str, label: &str, allow_empty: bool) -> MiaoResult<String> {
    ensure_zip!(!raw.contains('\0'), "{label}路径包含非法空字节");
    let normalized = raw.replace('\\', "/");
    ensure_zip!(
        !normalized.starts_with('/') && !normalized.contains(':') && !Path::new(raw).is_absolute(),
        "{label}不允许使用绝对路径或非法字符: {raw}"
    );
    let mut parts = Vec::new();
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        ensure_zip!(seg != "..", "{label}存在路径穿越风险（Zip Slip）: {raw}");
        ensure_zip!(
            !is_invalid_win_segment(seg),
            "{label}包含 Windows 保留设备名或非法尾随字符: {raw}"
        );
        parts.push(seg);
        ensure_zip!(
            parts.len() <= MAX_ZIP_PATH_DEPTH,
            "{label}目录嵌套深度超过上限（{MAX_ZIP_PATH_DEPTH}）: {raw}"
        );
    }
    ensure_zip!(allow_empty || !parts.is_empty(), "{label}路径不能为空");
    let joined = parts.join("/");
    for comp in Path::new(&joined).components() {
        ensure_zip!(
            matches!(comp, Component::Normal(_) | Component::CurDir),
            "{label}存在路径穿越风险（Zip Slip）: {raw}"
        );
    }
    Ok(joined)
}

fn find_eocd(data: &[u8]) -> Option<usize> {
    let min_pos = data.len().saturating_sub(22 + 65_535);
    let mut pos = data.len().checked_sub(22)?;
    loop {
        if read_u32(data, pos).ok() == Some(SIG_EOCD) {
            let comment_len = read_u16(data, pos + 20).ok()? as usize;
            if pos + 22 + comment_len == data.len() {
                return Some(pos);
            }
        }
        if pos == min_pos {
            return None;
        }
        pos -= 1;
    }
}

fn read_u16(data: &[u8], off: usize) -> MiaoResult<u16> {
    let s = data.get(off..off + 2).ok_or_else(|| zip_err("ZIP 数据截断"))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(data: &[u8], off: usize) -> MiaoResult<u32> {
    let s = data.get(off..off + 4).ok_or_else(|| zip_err("ZIP 数据截断"))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn join_safe_path(root: &Path, rel_posix: &str) -> MiaoResult<PathBuf> {
    let mut dst = root.to_path_buf();
    for comp in Path::new(rel_posix).components() {
        match comp {
            Component::Normal(seg) => dst.push(seg),
            Component::CurDir => {}
            _ => return Err(zip_err(format!("插件包目标路径非法: {rel_posix}"))),
        }
    }
    Ok(dst)
}
