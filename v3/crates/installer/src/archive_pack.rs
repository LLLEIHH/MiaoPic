use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crc32fast::Hasher as Crc32Hasher;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use walkdir::WalkDir;

use super::{read_trailer, PackStats, TRAILER_LEN, TRAILER_MAGIC};

struct CrcCountingWriter<W: Write> {
    inner: W,
    hasher: Crc32Hasher,
    written: u64,
}

impl<W: Write> CrcCountingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Crc32Hasher::new(),
            written: 0,
        }
    }
    fn finish(self) -> (W, u64, u32) {
        (self.inner, self.written, self.hasher.finalize())
    }
}

impl<W: Write> Write for CrcCountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// 将 `source_dir`（如 `win-unpacked/`）流式压缩并拼接到 `stub_exe` 后生成单文件安装包。
pub fn pack_installer(
    stub_exe: &Path,
    source_dir: &Path,
    output_exe: &Path,
) -> Result<PackStats, String> {
    if !source_dir.is_dir() {
        return Err(format!("源目录不存在: {}", source_dir.display()));
    }
    if let Some(parent) = output_exe.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败: {e}"))?;
    }

    // 若 stub 本身已带载荷，则仅拷贝干净的 stub 前缀
    let stub_bytes = match read_trailer(stub_exe)? {
        Some(t) => t.payload_offset,
        None => fs::metadata(stub_exe)
            .map_err(|e| format!("读取 stub 信息失败: {e}"))?
            .len(),
    };

    let mut stub_in = File::open(stub_exe).map_err(|e| format!("打开 stub 失败: {e}"))?;
    let out_file = File::create(output_exe).map_err(|e| format!("创建输出安装包失败: {e}"))?;
    let mut out = BufWriter::with_capacity(256 * 1024, out_file);
    io::copy(&mut Read::by_ref(&mut stub_in).take(stub_bytes), &mut out)
        .map_err(|e| format!("写入 stub 失败: {e}"))?;
    out.flush().map_err(|e| format!("刷新 stub 失败: {e}"))?;

    let mut entries: Vec<(String, PathBuf, u64)> = Vec::new();
    for entry in WalkDir::new(source_dir).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        let abs = entry.path().to_path_buf();
        let rel = abs
            .strip_prefix(source_dir)
            .map_err(|e| format!("计算相对路径失败: {e}"))?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let len = entry
            .metadata()
            .map_err(|e| format!("读取文件大小失败: {e}"))?
            .len();
        entries.push((rel_str, abs, len));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let crc_writer = CrcCountingWriter::new(out);
    let mut encoder = DeflateEncoder::new(crc_writer, Compression::new(5));
    let mut raw_total_bytes = 0u64;
    let mut buf = vec![0u8; 128 * 1024];

    for (rel_str, abs, len) in &entries {
        let rel_bytes = rel_str.as_bytes();
        let path_len = u16::try_from(rel_bytes.len())
            .map_err(|_| format!("文件路径过长: {rel_str}"))?;
        encoder
            .write_all(&path_len.to_le_bytes())
            .map_err(|e| format!("写入条目头失败: {e}"))?;
        encoder
            .write_all(rel_bytes)
            .map_err(|e| format!("写入条目路径失败: {e}"))?;
        encoder
            .write_all(&len.to_le_bytes())
            .map_err(|e| format!("写入条目大小失败: {e}"))?;

        let mut f = File::open(abs).map_err(|e| format!("打开源文件失败 {}: {e}", abs.display()))?;
        let mut copied = 0u64;
        loop {
            let n = f.read(&mut buf).map_err(|e| format!("读取源文件失败: {e}"))?;
            if n == 0 {
                break;
            }
            encoder
                .write_all(&buf[..n])
                .map_err(|e| format!("压缩写入失败: {e}"))?;
            copied += n as u64;
        }
        if copied != *len {
            return Err(format!("文件在打包期间发生变化: {rel_str}"));
        }
        raw_total_bytes += copied;
    }

    // EOF 哨兵
    encoder
        .write_all(&0u16.to_le_bytes())
        .map_err(|e| format!("写入结束哨兵失败: {e}"))?;
    let crc_writer = encoder.finish().map_err(|e| format!("结束压缩流失败: {e}"))?;
    let (mut out, payload_bytes, payload_crc32) = crc_writer.finish();

    let file_count = entries.len() as u32;
    let mut trailer = [0u8; TRAILER_LEN as usize];
    trailer[0..16].copy_from_slice(TRAILER_MAGIC);
    trailer[16..24].copy_from_slice(&stub_bytes.to_le_bytes());
    trailer[24..32].copy_from_slice(&payload_bytes.to_le_bytes());
    trailer[32..40].copy_from_slice(&raw_total_bytes.to_le_bytes());
    trailer[40..44].copy_from_slice(&file_count.to_le_bytes());
    trailer[44..48].copy_from_slice(&payload_crc32.to_le_bytes());
    out.write_all(&trailer)
        .map_err(|e| format!("写入安装包尾标失败: {e}"))?;
    out.flush().map_err(|e| format!("刷新安装包失败: {e}"))?;

    Ok(PackStats {
        stub_bytes,
        payload_bytes,
        raw_total_bytes,
        file_count,
        total_exe_bytes: stub_bytes + payload_bytes + TRAILER_LEN,
    })
}
