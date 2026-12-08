//! 单文件自解压安装包格式（MIAOPIC_PKG_V1）：
//!
//! ```text
//! [ 原始安装器 .exe stub ] [ flate2/miniz_oxide 压缩流 ] [ 48B 校验尾标 ]
//! ```
//!
//! 压缩流内顺序存储若干文件条：
//! `[path_len: u16 LE][utf8 rel_path][file_size: u64 LE][raw bytes]`，
//! 以 `path_len == 0` 标记流结束；尾标包含 CRC32 校验与原始总字节数，
//! 支持先校验后解压与字节级 60fps 进度回报。

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crc32fast::Hasher as Crc32Hasher;
use flate2::read::DeflateDecoder;

#[path = "archive_pack.rs"]
mod pack;
pub use pack::pack_installer;

const TRAILER_MAGIC: &[u8; 16] = b"MIAOPIC_PKG_V1\0\0";
const TRAILER_LEN: u64 = 48;
/// 兼容 Windows Authenticode 代码签名（签名后 PE 末尾会追加 PKCS#7 证书块）。
const TAIL_SCAN_WINDOW: u64 = 128 * 1024;
/// 安装清单文件名：记录本次安装释放的全部相对文件路径，卸载时按清单精准清理，绝不盲删用户目录。
pub const INSTALL_MANIFEST_NAME: &str = "install-manifest.json";
pub const UNINSTALLER_EXE_NAME: &str = "Uninstall MiaoPic.exe";

#[cfg(test)]
#[path = "archive_tests.rs"]
mod tests;

/// 安装包尾标元数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveTrailer {
    pub payload_offset: u64,
    pub payload_len: u64,
    pub raw_total_bytes: u64,
    pub file_count: u32,
    pub payload_crc32: u32,
}

/// 打包统计信息。
#[derive(Debug, Clone)]
pub struct PackStats {
    pub stub_bytes: u64,
    pub payload_bytes: u64,
    pub raw_total_bytes: u64,
    pub file_count: u32,
    pub total_exe_bytes: u64,
}

/// 解压实时进度。
#[derive(Debug, Clone)]
pub struct ExtractProgress {
    pub extracted_bytes: u64,
    pub total_bytes: u64,
    pub extracted_files: u32,
    pub total_files: u32,
    pub current_file: String,
}

fn parse_trailer_bytes(buf: &[u8], trailer_pos: u64) -> Option<ArchiveTrailer> {
    if buf.len() < TRAILER_LEN as usize || &buf[0..16] != TRAILER_MAGIC {
        return None;
    }
    let payload_offset = u64::from_le_bytes(buf[16..24].try_into().ok()?);
    let payload_len = u64::from_le_bytes(buf[24..32].try_into().ok()?);
    let raw_total_bytes = u64::from_le_bytes(buf[32..40].try_into().ok()?);
    let file_count = u32::from_le_bytes(buf[40..44].try_into().ok()?);
    let payload_crc32 = u32::from_le_bytes(buf[44..48].try_into().ok()?);
    if payload_offset == 0 || payload_len == 0 {
        return None;
    }
    if payload_offset.checked_add(payload_len) != Some(trailer_pos) {
        return None;
    }
    Some(ArchiveTrailer {
        payload_offset,
        payload_len,
        raw_total_bytes,
        file_count,
        payload_crc32,
    })
}

/// 读取可执行文件末尾的 `MIAOPIC_PKG_V1` 尾标；若未附带载荷则返回 `Ok(None)`。
/// 同时兼容未签名安装包及经过 Windows Authenticode 签名（末尾追加 PKCS#7 证书块）的安装包。
pub fn read_trailer(exe_path: &Path) -> Result<Option<ArchiveTrailer>, String> {
    let mut file = File::open(exe_path).map_err(|e| format!("无法打开安装包: {e}"))?;
    let total_len = file
        .metadata()
        .map_err(|e| format!("读取安装包长度失败: {e}"))?
        .len();
    if total_len < TRAILER_LEN {
        return Ok(None);
    }

    let scan_len = total_len.min(TAIL_SCAN_WINDOW) as usize;
    let scan_start = total_len - scan_len as u64;
    file.seek(SeekFrom::Start(scan_start))
        .map_err(|e| format!("定位尾标失败: {e}"))?;
    let mut tail = vec![0u8; scan_len];
    file.read_exact(&mut tail)
        .map_err(|e| format!("读取尾标失败: {e}"))?;

    let tlen = TRAILER_LEN as usize;
    let eof_pos = scan_len - tlen;
    if &tail[eof_pos..eof_pos + 16] == TRAILER_MAGIC {
        let abs_pos = scan_start + eof_pos as u64;
        return parse_trailer_bytes(&tail[eof_pos..eof_pos + tlen], abs_pos)
            .map(Some)
            .ok_or_else(|| "安装包尾标长度校验失败，文件可能已损坏或未下载完整".into());
    }

    let mut pos = eof_pos;
    while pos > 0 {
        pos -= 1;
        if &tail[pos..pos + 16] == TRAILER_MAGIC {
            let abs_pos = scan_start + pos as u64;
            if let Some(trailer) = parse_trailer_bytes(&tail[pos..pos + tlen], abs_pos) {
                return Ok(Some(trailer));
            }
        }
    }
    Ok(None)
}

/// 校验载荷 CRC32 完整性（带进度回调）。
pub fn verify_payload_crc<F>(
    exe_path: &Path,
    trailer: &ArchiveTrailer,
    cancel: &AtomicBool,
    mut on_ratio: F,
) -> Result<(), String>
where
    F: FnMut(f32),
{
    let mut file = File::open(exe_path).map_err(|e| format!("打开安装包失败: {e}"))?;
    file.seek(SeekFrom::Start(trailer.payload_offset))
        .map_err(|e| format!("定位载荷失败: {e}"))?;
    let mut limited = file.take(trailer.payload_len);
    let mut hasher = Crc32Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut read_total = 0u64;
    let mut last_emit = Instant::now();

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("安装已由用户取消".into());
        }
        let n = limited
            .read(&mut buf)
            .map_err(|e| format!("校验安装包读取失败: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        read_total += n as u64;
        if last_emit.elapsed() >= Duration::from_millis(25) && trailer.payload_len > 0 {
            on_ratio((read_total as f32 / trailer.payload_len as f32).clamp(0.0, 1.0));
            last_emit = Instant::now();
        }
    }
    on_ratio(1.0);
    if hasher.finalize() != trailer.payload_crc32 {
        return Err("安装包完整性校验失败（CRC32 不匹配），请重新下载安装包".into());
    }
    Ok(())
}

fn sanitize_rel_path(rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if p.is_absolute() {
        return Err(format!("非法绝对路径条目: {rel}"));
    }
    let mut clean = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(s) => clean.push(s),
            Component::CurDir => {}
            _ => return Err(format!("检测到非法路径穿越条目: {rel}")),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("空路径条目".into());
    }
    Ok(clean)
}

/// 将压缩载荷流式解压至目标安装目录，清洗并写出 `Uninstall MiaoPic.exe` 与 `install-manifest.json`。
pub fn extract_payload<F>(
    exe_path: &Path,
    trailer: &ArchiveTrailer,
    dest_dir: &Path,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<Vec<String>, String>
where
    F: FnMut(ExtractProgress),
{
    fs::create_dir_all(dest_dir).map_err(|e| {
        format!(
            "创建安装目录失败（{}）：{e}\n提示：若选择了系统受保护目录，请允许管理员权限或更换安装路径。",
            dest_dir.display()
        )
    })?;

    let mut file = File::open(exe_path).map_err(|e| format!("打开安装包失败: {e}"))?;
    file.seek(SeekFrom::Start(trailer.payload_offset))
        .map_err(|e| format!("定位压缩载荷失败: {e}"))?;

    let limited = BufReader::with_capacity(256 * 1024, file.take(trailer.payload_len));
    let mut decoder = DeflateDecoder::new(limited);

    let mut extracted_bytes = 0u64;
    let mut extracted_files = 0u32;
    let mut installed_rel_files: Vec<String> = Vec::with_capacity(trailer.file_count as usize + 2);
    let mut copy_buf = vec![0u8; 64 * 1024];
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("安装已由用户取消".into());
        }
        let mut len_bytes = [0u8; 2];
        decoder
            .read_exact(&mut len_bytes)
            .map_err(|e| format!("读取条目头失败: {e}"))?;
        let path_len = u16::from_le_bytes(len_bytes) as usize;
        if path_len == 0 {
            break;
        }
        let mut path_buf = vec![0u8; path_len];
        decoder
            .read_exact(&mut path_buf)
            .map_err(|e| format!("读取条目路径失败: {e}"))?;
        let rel_str =
            String::from_utf8(path_buf).map_err(|_| "安装包条目路径不是合法 UTF-8".to_string())?;
        let clean_rel = sanitize_rel_path(&rel_str)?;
        let clean_posix = path_to_posix(&clean_rel);

        let mut size_bytes = [0u8; 8];
        decoder
            .read_exact(&mut size_bytes)
            .map_err(|e| format!("读取文件大小失败: {e}"))?;
        let mut remaining = u64::from_le_bytes(size_bytes);

        let target = dest_dir.join(&clean_rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建子目录失败 {}: {e}", parent.display()))?;
        }
        let out_file = File::create(&target)
            .map_err(|e| format!("写入文件失败 {}（请确认 MiaoPic 未在运行）: {e}", rel_str))?;
        let mut out = BufWriter::with_capacity(64 * 1024, out_file);

        while remaining > 0 {
            if cancel.load(Ordering::Relaxed) {
                return Err("安装已由用户取消".into());
            }
            let chunk = remaining.min(copy_buf.len() as u64) as usize;
            let n = decoder
                .read(&mut copy_buf[..chunk])
                .map_err(|e| format!("解压文件内容失败 {rel_str}: {e}"))?;
            if n == 0 {
                return Err(format!("压缩流意外提前结束: {rel_str}"));
            }
            out.write_all(&copy_buf[..n])
                .map_err(|e| format!("写出文件失败 {rel_str}: {e}"))?;
            remaining -= n as u64;
            extracted_bytes += n as u64;

            if last_emit.elapsed() >= Duration::from_millis(20) {
                on_progress(ExtractProgress {
                    extracted_bytes,
                    total_bytes: trailer.raw_total_bytes,
                    extracted_files,
                    total_files: trailer.file_count,
                    current_file: rel_str.clone(),
                });
                last_emit = Instant::now();
            }
        }
        out.flush().map_err(|e| format!("落盘失败 {rel_str}: {e}"))?;
        installed_rel_files.push(clean_posix);
        extracted_files += 1;
    }

    on_progress(ExtractProgress {
        extracted_bytes: trailer.raw_total_bytes,
        total_bytes: trailer.raw_total_bytes,
        extracted_files,
        total_files: trailer.file_count,
        current_file: "写入卸载程序组件与安装清单...".into(),
    });

    // 复制干净的安装器 stub（不含载荷）作为卸载程序，并清零 PE Security Directory 防止截断签名报错
    let uninstaller_path = dest_dir.join(UNINSTALLER_EXE_NAME);
    let mut src = File::open(exe_path).map_err(|e| format!("打开 stub 失败: {e}"))?;
    let mut stub_buf = Vec::with_capacity(trailer.payload_offset.min(32 * 1024 * 1024) as usize);
    Read::by_ref(&mut src)
        .take(trailer.payload_offset)
        .read_to_end(&mut stub_buf)
        .map_err(|e| format!("读取卸载程序 stub 失败: {e}"))?;
    clear_pe_security_directory(&mut stub_buf);
    fs::write(&uninstaller_path, &stub_buf).map_err(|e| format!("写入卸载程序失败: {e}"))?;

    installed_rel_files.push(UNINSTALLER_EXE_NAME.to_string());
    installed_rel_files.push(INSTALL_MANIFEST_NAME.to_string());
    write_install_manifest(dest_dir, crate::state::APP_VERSION, &installed_rel_files)?;

    Ok(installed_rel_files)
}

fn path_to_posix(p: &Path) -> String {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// 切片 PE stub 时清零 Optional Header 的 `DataDirectory[4]`（Authenticode Security Directory）与 `CheckSum`。
///
/// 原因：经代码签名的完整安装包在文件末尾附带 PKCS#7 证书块；仅截取前段 stub 作为
/// `Uninstall MiaoPic.exe` 时若保留原 Security Directory 偏移，Windows 会将其判定为签名被篡改的损坏文件。
pub fn clear_pe_security_directory(pe: &mut [u8]) -> bool {
    if pe.len() < 0x40 || &pe[0..2] != b"MZ" {
        return false;
    }
    let pe_off = u32::from_le_bytes([pe[0x3C], pe[0x3D], pe[0x3E], pe[0x3F]]) as usize;
    if pe_off.checked_add(24).is_none_or(|end| end > pe.len()) {
        return false;
    }
    if &pe[pe_off..pe_off + 4] != b"PE\0\0" {
        return false;
    }
    let opt_off = pe_off + 24;
    if opt_off + 2 > pe.len() {
        return false;
    }
    let magic = u16::from_le_bytes([pe[opt_off], pe[opt_off + 1]]);
    let dd_rel = match magic {
        0x010B => 96usize,  // PE32
        0x020B => 112usize, // PE32+ (x64)
        _ => return false,
    };
    let num_rva_off = opt_off + dd_rel - 4;
    let sec_dir_off = opt_off + dd_rel + 4 * 8; // IMAGE_DIRECTORY_ENTRY_SECURITY = 4
    if sec_dir_off + 8 > pe.len() {
        return false;
    }
    let num_rva = u32::from_le_bytes([
        pe[num_rva_off],
        pe[num_rva_off + 1],
        pe[num_rva_off + 2],
        pe[num_rva_off + 3],
    ]);
    if num_rva <= 4 {
        return false;
    }
    let had_sec = pe[sec_dir_off..sec_dir_off + 8].iter().any(|&b| b != 0);
    if !had_sec {
        return false;
    }
    pe[sec_dir_off..sec_dir_off + 8].fill(0);
    // 同步清零 OptionalHeader.CheckSum（offset +64），避免旧签名校验和失配
    let checksum_off = opt_off + 64;
    if checksum_off + 4 <= pe.len() {
        pe[checksum_off..checksum_off + 4].fill(0);
    }
    true
}

fn json_escape_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 写出安装清单 `install-manifest.json`（零外部依赖纯 Rust JSON 编码）。
pub fn write_install_manifest(dest_dir: &Path, version: &str, files: &[String]) -> Result<(), String> {
    let mut json = String::with_capacity(files.len() * 32 + 64);
    json.push_str("{\n  \"version\": ");
    json.push_str(&json_escape_str(version));
    json.push_str(",\n  \"files\": [\n");
    for (idx, rel) in files.iter().enumerate() {
        json.push_str("    ");
        json.push_str(&json_escape_str(rel));
        if idx + 1 < files.len() {
            json.push(',');
        }
        json.push('\n');
    }
    json.push_str("  ]\n}\n");
    fs::write(dest_dir.join(INSTALL_MANIFEST_NAME), json)
        .map_err(|e| format!("写入安装清单失败: {e}"))
}

/// 解析 `install-manifest.json` 中的 `"files"` 字符串数组。
pub fn read_install_manifest(dir: &Path) -> Option<Vec<String>> {
    let raw = fs::read_to_string(dir.join(INSTALL_MANIFEST_NAME)).ok()?;
    let files_key = raw.find("\"files\"")?;
    let after_key = &raw[files_key + 7..];
    let arr_start = after_key.find('[')?;
    let mut chars = after_key[arr_start + 1..].chars().peekable();
    let mut out = Vec::new();
    while let Some(c) = chars.next() {
        match c {
            ']' => break,
            '"' => {
                let mut s = String::new();
                while let Some(ch) = chars.next() {
                    if ch == '"' {
                        break;
                    }
                    if ch == '\\' {
                        match chars.next()? {
                            '"' => s.push('"'),
                            '\\' => s.push('\\'),
                            '/' => s.push('/'),
                            'n' => s.push('\n'),
                            'r' => s.push('\r'),
                            't' => s.push('\t'),
                            'u' => {
                                let mut hex = String::with_capacity(4);
                                for _ in 0..4 {
                                    hex.push(chars.next()?);
                                }
                                if let Ok(code) = u32::from_str_radix(&hex, 16) {
                                    if let Some(u) = char::from_u32(code) {
                                        s.push(u);
                                    }
                                }
                            }
                            other => s.push(other),
                        }
                    } else {
                        s.push(ch);
                    }
                }
                if !s.is_empty() {
                    out.push(s);
                }
            }
            _ => {}
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 按 `install-manifest.json` 精准卸载已安装文件并仅移除变空的子目录（绝不盲目递归删除用户目录）。
pub fn uninstall_by_manifest(dir: &Path) -> Result<usize, String> {
    let mut removed_files = 0usize;
    let mut candidate_dirs: Vec<PathBuf> = Vec::new();

    if let Some(manifest_files) = read_install_manifest(dir) {
        for rel in manifest_files {
            if rel == UNINSTALLER_EXE_NAME || rel == INSTALL_MANIFEST_NAME {
                continue;
            }
            let Ok(clean_rel) = sanitize_rel_path(&rel) else {
                continue;
            };
            let target = dir.join(&clean_rel);
            if target.is_file() {
                if fs::remove_file(&target).is_ok() {
                    removed_files += 1;
                }
            }
            let mut cur = target.parent();
            while let Some(p) = cur {
                if p == dir || !p.starts_with(dir) {
                    break;
                }
                candidate_dirs.push(p.to_path_buf());
                cur = p.parent();
            }
        }
    } else {
        // 历史版本无清单兜底：严禁 remove_dir_all，仅移除已知核心程序文件与空子目录
        const LEGACY_KNOWN_FILES: &[&str] = &[
            "MiaoPic.exe",
            "miaopic_ffi.dll",
            "miaopic-plugin-sidecar.exe",
            "qt.conf",
        ];
        for name in LEGACY_KNOWN_FILES {
            let p = dir.join(name);
            if p.is_file() && fs::remove_file(&p).is_ok() {
                removed_files += 1;
            }
        }
    }

    // 按目录路径深度降序尝试 remove_dir（仅在目录完全为空时才会被操作系统删除，零误删用户文件风险）
    candidate_dirs.sort_by(|a, b| b.components().count().cmp(&a.components().count()));
    candidate_dirs.dedup();
    for sub in candidate_dirs {
        let _ = fs::remove_dir(&sub);
    }
    Ok(removed_files)
}
