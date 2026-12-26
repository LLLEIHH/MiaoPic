//! 单文件自解压安装包格式（MIAOPIC_PKG_V1）：
//! `[ 原始安装器 .exe stub ] [ flate2 压缩流 ] [ 48B 校验尾标 ]`
//!
//! 压缩流内顺序存储若干文件条：`[path_len: u16 LE][utf8 rel_path][file_size: u64 LE][raw bytes]`，
//! 以 `path_len == 0` 标记流结束；支持 Authenticode 签名尾标扫描与清单精准卸载。

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Take, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crc32fast::Hasher as Crc32Hasher;
use flate2::read::DeflateDecoder;

#[cfg(any(feature = "dev-tools", test))]
#[path = "archive_pack.rs"]
mod pack;
#[cfg(any(feature = "dev-tools", test))]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveTrailer {
    pub payload_offset: u64,
    pub payload_len: u64,
    pub raw_total_bytes: u64,
    pub file_count: u32,
    pub payload_crc32: u32,
}

#[cfg(any(feature = "dev-tools", test))]
#[cfg_attr(not(feature = "dev-tools"), allow(dead_code))]
#[derive(Debug, Clone)]
pub struct PackStats {
    pub stub_bytes: u64,
    pub payload_bytes: u64,
    pub raw_total_bytes: u64,
    pub file_count: u32,
    pub total_exe_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct ExtractProgress {
    pub extracted_bytes: u64,
    pub total_bytes: u64,
    pub extracted_files: u32,
    pub total_files: u32,
    pub current_file: String,
}

fn le_u16(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn le_u32(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn le_u64(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

fn parse_trailer_bytes(buf: &[u8], trailer_pos: u64) -> Option<ArchiveTrailer> {
    if buf.len() < TRAILER_LEN as usize || &buf[0..16] != TRAILER_MAGIC {
        return None;
    }
    let payload_offset = le_u64(buf, 16)?;
    let payload_len = le_u64(buf, 24)?;
    if payload_offset == 0 || payload_len == 0 || payload_offset.checked_add(payload_len) != Some(trailer_pos) {
        return None;
    }
    Some(ArchiveTrailer {
        payload_offset,
        payload_len,
        raw_total_bytes: le_u64(buf, 32)?,
        file_count: le_u32(buf, 40)?,
        payload_crc32: le_u32(buf, 44)?,
    })
}

fn open_payload_reader(exe_path: &Path, trailer: &ArchiveTrailer) -> Result<Take<File>, String> {
    let mut file = File::open(exe_path).map_err(|e| format!("打开安装包失败: {e}"))?;
    file.seek(SeekFrom::Start(trailer.payload_offset))
        .map_err(|e| format!("定位压缩载荷失败: {e}"))?;
    Ok(file.take(trailer.payload_len))
}

/// 读取可执行文件末尾的 `MIAOPIC_PKG_V1` 尾标；兼容未签名及 Authenticode 签名安装包。
pub fn read_trailer(exe_path: &Path) -> Result<Option<ArchiveTrailer>, String> {
    let mut file = File::open(exe_path).map_err(|e| format!("无法打开安装包: {e}"))?;
    let total_len = file.metadata().map_err(|e| format!("读取安装包长度失败: {e}"))?.len();
    if total_len < TRAILER_LEN {
        return Ok(None);
    }
    let scan_len = total_len.min(TAIL_SCAN_WINDOW) as usize;
    let scan_start = total_len - scan_len as u64;
    file.seek(SeekFrom::Start(scan_start)).map_err(|e| format!("定位尾标失败: {e}"))?;
    let mut tail = vec![0u8; scan_len];
    file.read_exact(&mut tail).map_err(|e| format!("读取尾标失败: {e}"))?;

    let tlen = TRAILER_LEN as usize;
    let eof_pos = scan_len - tlen;
    if &tail[eof_pos..eof_pos + 16] == TRAILER_MAGIC {
        return parse_trailer_bytes(&tail[eof_pos..eof_pos + tlen], scan_start + eof_pos as u64)
            .map(Some)
            .ok_or_else(|| "安装包尾标长度校验失败，文件可能已损坏或未下载完整".into());
    }
    for pos in (0..eof_pos).rev() {
        if &tail[pos..pos + 16] == TRAILER_MAGIC {
            if let Some(t) = parse_trailer_bytes(&tail[pos..pos + tlen], scan_start + pos as u64) {
                return Ok(Some(t));
            }
        }
    }
    Ok(None)
}

/// 校验载荷 CRC32 完整性（带进度回调）。
pub fn verify_payload_crc(
    exe_path: &Path,
    trailer: &ArchiveTrailer,
    cancel: &AtomicBool,
    mut on_ratio: impl FnMut(f32),
) -> Result<(), String> {
    let mut limited = open_payload_reader(exe_path, trailer)?;
    let (mut hasher, mut buf, mut read_total, mut last_emit) =
        (Crc32Hasher::new(), vec![0u8; 256 * 1024], 0u64, Instant::now());

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("安装已由用户取消".into());
        }
        let n = limited.read(&mut buf).map_err(|e| format!("校验安装包读取失败: {e}"))?;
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

fn atomic_temp_path_for(target: &Path) -> PathBuf {
    let fname = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("payload");
    target.with_file_name(format!(".{fname}.miaopic-inst.tmp"))
}

fn write_bytes_atomic(target: &Path, bytes: &[u8], label: &str) -> Result<(), String> {
    let tmp = atomic_temp_path_for(target);
    if let Err(e) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入临时{label}失败: {e}"));
    }
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("替换{label}失败（请确认 MiaoPic 未在运行）: {e}"));
    }
    Ok(())
}

/// 将压缩载荷流式解压至目标安装目录，清洗并写出 `Uninstall MiaoPic.exe` 与 `install-manifest.json`。
pub fn extract_payload(
    exe_path: &Path,
    trailer: &ArchiveTrailer,
    dest_dir: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(ExtractProgress),
) -> Result<Vec<String>, String> {
    fs::create_dir_all(dest_dir).map_err(|e| {
        format!(
            "创建安装目录失败（{}）：{e}\n提示：若选择了系统受保护目录，请允许管理员权限或更换安装路径。",
            dest_dir.display()
        )
    })?;
    let previous_manifest = read_install_manifest(dest_dir);

    let mut decoder = DeflateDecoder::new(BufReader::with_capacity(
        256 * 1024,
        open_payload_reader(exe_path, trailer)?,
    ));

    let (mut extracted_bytes, mut extracted_files) = (0u64, 0u32);
    let mut installed_rel_files = Vec::with_capacity(trailer.file_count as usize + 2);
    let mut copy_buf = vec![0u8; 64 * 1024];
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("安装已由用户取消".into());
        }
        let mut len_bytes = [0u8; 2];
        decoder.read_exact(&mut len_bytes).map_err(|e| format!("读取条目头失败: {e}"))?;
        let path_len = u16::from_le_bytes(len_bytes) as usize;
        if path_len == 0 {
            break;
        }
        let mut path_buf = vec![0u8; path_len];
        decoder.read_exact(&mut path_buf).map_err(|e| format!("读取条目路径失败: {e}"))?;
        let rel_str = String::from_utf8(path_buf).map_err(|_| "安装包条目路径不是合法 UTF-8".to_string())?;
        let clean_rel = sanitize_rel_path(&rel_str)?;
        let clean_posix = clean_rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");

        let mut size_bytes = [0u8; 8];
        decoder.read_exact(&mut size_bytes).map_err(|e| format!("读取文件大小失败: {e}"))?;
        let mut remaining = u64::from_le_bytes(size_bytes);

        let target = dest_dir.join(&clean_rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建子目录失败 {}: {e}", parent.display()))?;
        }
        let tmp_target = atomic_temp_path_for(&target);
        let out_file = File::create(&tmp_target)
            .map_err(|e| format!("创建临时文件失败 {rel_str}: {e}"))?;
        let mut out = BufWriter::with_capacity(64 * 1024, out_file);

        while remaining > 0 {
            if cancel.load(Ordering::Relaxed) {
                drop(out);
                let _ = fs::remove_file(&tmp_target);
                return Err("安装已由用户取消".into());
            }
            let chunk = remaining.min(copy_buf.len() as u64) as usize;
            let n = match decoder.read(&mut copy_buf[..chunk]) {
                Ok(n) => n,
                Err(e) => {
                    drop(out);
                    let _ = fs::remove_file(&tmp_target);
                    return Err(format!("解压文件内容失败 {rel_str}: {e}"));
                }
            };
            if n == 0 {
                drop(out);
                let _ = fs::remove_file(&tmp_target);
                return Err(format!("压缩流意外提前结束: {rel_str}"));
            }
            if let Err(e) = out.write_all(&copy_buf[..n]) {
                drop(out);
                let _ = fs::remove_file(&tmp_target);
                return Err(format!("写出文件失败 {rel_str}: {e}"));
            }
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
        if let Err(e) = out.flush() {
            drop(out);
            let _ = fs::remove_file(&tmp_target);
            return Err(format!("落盘失败 {rel_str}: {e}"));
        }
        drop(out);
        if let Err(e) = fs::rename(&tmp_target, &target) {
            let _ = fs::remove_file(&tmp_target);
            return Err(format!("写入文件失败 {rel_str}（请确认 MiaoPic 未在运行）: {e}"));
        }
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
    let mut src = File::open(exe_path).map_err(|e| format!("打开 stub 失败: {e}"))?;
    let mut stub_buf = Vec::with_capacity(trailer.payload_offset.min(32 * 1024 * 1024) as usize);
    Read::by_ref(&mut src)
        .take(trailer.payload_offset)
        .read_to_end(&mut stub_buf)
        .map_err(|e| format!("读取卸载程序 stub 失败: {e}"))?;
    clear_pe_security_directory(&mut stub_buf);
    write_bytes_atomic(&dest_dir.join(UNINSTALLER_EXE_NAME), &stub_buf, "卸载程序")?;

    installed_rel_files.push(UNINSTALLER_EXE_NAME.to_string());
    installed_rel_files.push(INSTALL_MANIFEST_NAME.to_string());
    prune_obsolete_files_on_upgrade(dest_dir, previous_manifest.as_deref(), &installed_rel_files);
    write_install_manifest(dest_dir, crate::state::APP_VERSION, &installed_rel_files)?;
    Ok(installed_rel_files)
}

/// 历史版本曾随包安装但现已下线的内置文件路径（用于无旧清单或二次覆盖升级时精准兜底清理）。
const RETIRED_BUILTIN_FILES: &[&str] = &[
    "plugins-official/miaopic.format-imagemagick/manifest.json",
    "plugins-official/miaopic.exif-ai-inspector/manifest.json",
    "miaopic-plugin-sidecar.exe",
    "assets/imagemagick/policy.xml",
];

fn normalize_manifest_key(rel: &str) -> String {
    rel.replace('\\', "/").trim_start_matches("./").to_ascii_lowercase()
}

/// 覆盖安装升级时按新旧 `install-manifest.json` 差集清理已移除的旧版本内置文件及空子目录（绝不触碰用户文件）。
fn prune_obsolete_files_on_upgrade(
    dest_dir: &Path,
    previous_manifest: Option<&[String]>,
    new_files: &[String],
) {
    let keep: std::collections::HashSet<String> =
        new_files.iter().map(|r| normalize_manifest_key(r)).collect();

    let mut obsolete_rels: Vec<&str> = Vec::new();
    if let Some(prev) = previous_manifest {
        for rel in prev {
            if rel == UNINSTALLER_EXE_NAME || rel == INSTALL_MANIFEST_NAME {
                continue;
            }
            if !keep.contains(&normalize_manifest_key(rel)) {
                obsolete_rels.push(rel.as_str());
            }
        }
    }
    for retired in RETIRED_BUILTIN_FILES {
        if !keep.contains(&normalize_manifest_key(retired)) {
            obsolete_rels.push(retired);
        }
    }

    let mut candidate_dirs: Vec<PathBuf> = Vec::new();
    for rel in obsolete_rels {
        let Ok(clean_rel) = sanitize_rel_path(rel) else {
            continue;
        };
        let target = dest_dir.join(&clean_rel);
        if target.is_file() {
            let _ = fs::remove_file(&target);
        }
        let mut cur = target.parent();
        while let Some(p) = cur {
            if p == dest_dir || !p.starts_with(dest_dir) {
                break;
            }
            candidate_dirs.push(p.to_path_buf());
            cur = p.parent();
        }
    }

    candidate_dirs.sort_by(|a, b| {
        b.components()
            .count()
            .cmp(&a.components().count())
            .then_with(|| a.cmp(b))
    });
    candidate_dirs.dedup();
    for sub in candidate_dirs {
        let _ = fs::remove_dir(&sub);
    }
}

/// 切片 PE stub 时清零 Optional Header 的 `DataDirectory[4]`（Authenticode Security Directory）与 `CheckSum`。
pub fn clear_pe_security_directory(pe: &mut [u8]) -> bool {
    if pe.len() < 0x40 || &pe[0..2] != b"MZ" {
        return false;
    }
    let Some(pe_off) = le_u32(pe, 0x3C).map(|v| v as usize) else {
        return false;
    };
    if pe.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
        return false;
    }
    let opt_off = pe_off + 24;
    let dd_rel = match le_u16(pe, opt_off) {
        Some(0x010B) => 96usize,  // PE32
        Some(0x020B) => 112usize, // PE32+ (x64)
        _ => return false,
    };
    let sec_dir_off = opt_off + dd_rel + 4 * 8; // IMAGE_DIRECTORY_ENTRY_SECURITY = 4
    let Some(num_rva) = le_u32(pe, opt_off + dd_rel - 4) else {
        return false;
    };
    if num_rva <= 4 || sec_dir_off + 8 > pe.len() || pe[sec_dir_off..sec_dir_off + 8].iter().all(|&b| b == 0) {
        return false;
    }
    pe[sec_dir_off..sec_dir_off + 8].fill(0);
    if opt_off + 68 <= pe.len() {
        pe[opt_off + 64..opt_off + 68].fill(0);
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
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 写出安装清单 `install-manifest.json`（零外部依赖纯 Rust JSON 编码）。
pub fn write_install_manifest(dest_dir: &Path, version: &str, files: &[String]) -> Result<(), String> {
    let items: Vec<String> = files.iter().map(|r| format!("    {}", json_escape_str(r))).collect();
    let json = format!(
        "{{\n  \"version\": {},\n  \"files\": [\n{}\n  ]\n}}\n",
        json_escape_str(version),
        items.join(",\n")
    );
    write_bytes_atomic(&dest_dir.join(INSTALL_MANIFEST_NAME), json.as_bytes(), "安装清单")
}

/// 解析 `install-manifest.json` 中的 `"files"` 字符串数组。
pub fn read_install_manifest(dir: &Path) -> Option<Vec<String>> {
    let raw = fs::read_to_string(dir.join(INSTALL_MANIFEST_NAME)).ok()?;
    let after_key = &raw[raw.find("\"files\"")? + 7..];
    let mut chars = after_key[after_key.find('[')? + 1..].chars();
    let mut out = Vec::new();
    while let Some(c) = chars.next() {
        if c == ']' {
            break;
        }
        if c != '"' {
            continue;
        }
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
                        let hex: String = (0..4).filter_map(|_| chars.next()).collect();
                        if hex.len() == 4 {
                            if let Some(u) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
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
    (!out.is_empty()).then_some(out)
}

/// 运行中的卸载器进程自身可能加载同目录 MSVC CRT DLL，若删除被锁交由退出后延迟清理脚本处理。
const DEFERRED_SELF_CLEANUP_FILES: &[&str] = &[
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "msvcp140_1.dll",
    "msvcp140_2.dll",
];

fn is_deferred_self_cleanup(rel: &str) -> bool {
    let norm = normalize_manifest_key(rel);
    DEFERRED_SELF_CLEANUP_FILES.contains(&norm.as_str())
}

/// 校验目标目录是否为有效的 MiaoPic 安装目录（必须存在 `install-manifest.json` 或 `MiaoPic.exe`）。
/// 静默卸载与 GUI `--uninstall` 共享此守卫，防止在任意目录触发卸载误清快捷方式或注册表。
pub fn validate_uninstall_dir(install_dir: &Path) -> Result<(), String> {
    if !install_dir.join(INSTALL_MANIFEST_NAME).is_file()
        && !install_dir.join("MiaoPic.exe").is_file()
    {
        return Err(format!(
            "目标目录不含安装清单或 MiaoPic.exe，已拒绝卸载以防误删或误清快捷方式/注册表: {}",
            install_dir.display()
        ));
    }
    Ok(())
}

/// 按 `install-manifest.json` 精准卸载已安装文件并仅移除变空的子目录（绝不盲目递归删除用户目录）。
///
/// 若存在被占用（如 `MiaoPic.exe` 仍在运行）或无权删除的程序文件，返回包含文件清单的明确错误，绝不静默报成功。
pub fn uninstall_by_manifest(dir: &Path) -> Result<usize, String> {
    let mut removed_files = 0usize;
    let mut failed_files: Vec<String> = Vec::new();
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
                match fs::remove_file(&target) {
                    Ok(()) => removed_files += 1,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) if is_deferred_self_cleanup(&rel) => {}
                    Err(e) => failed_files.push(format!("{rel} ({e})")),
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
        // 历史版本无清单兜底：严禁 remove_dir_all，仅移除已知核心程序文件
        for name in ["MiaoPic.exe", "miaopic_ffi.dll", "miaopic-plugin-sidecar.exe", "qt.conf"] {
            let p = dir.join(name);
            if p.is_file() {
                match fs::remove_file(&p) {
                    Ok(()) => removed_files += 1,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => failed_files.push(format!("{name} ({e})")),
                }
            }
        }
    }

    candidate_dirs.sort_by(|a, b| {
        b.components()
            .count()
            .cmp(&a.components().count())
            .then_with(|| a.cmp(b))
    });
    candidate_dirs.dedup();
    for sub in candidate_dirs {
        let _ = fs::remove_dir(&sub);
    }

    if !failed_files.is_empty() {
        let preview: Vec<&str> = failed_files.iter().take(5).map(String::as_str).collect();
        let more = if failed_files.len() > 5 {
            format!("\n... 另有 {} 个文件未能删除", failed_files.len() - 5)
        } else {
            String::new()
        };
        return Err(format!(
            "以下 {} 个程序文件正被占用或无权限删除（请先完全退出 MiaoPic 后点击「返回重试」）：\n{}{}",
            failed_files.len(),
            preview.join("\n"),
            more
        ));
    }

    Ok(removed_files)
}
