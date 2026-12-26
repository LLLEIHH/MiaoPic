//! 纯 Rust 标准 ZIP / ZIP64 流式写入器与随机访问读取器（零新增外部依赖，复用 `flate2`）。
//!
//! - 写入：`blobs/...` 采用 Method 0（Store）单遍 256 KiB 流式写入 + 同步计算 CRC-32 与 BLAKE3，
//!   随后原位回填 Local File Header；`manifest.json` 采用 Method 8（Deflate）压缩。
//! - 读取：解析 EOCD / ZIP64 EOCD 与 Central Directory，支持 O(1) 条目定位、路径穿越拦截、
//!   Zip Bomb 体积上限保护与双校验（ZIP CRC-32 + BLAKE3）。

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};

use crate::error::{MiaoError, MiaoResult};

const SIG_LFH: u32 = 0x0403_4b50;
const SIG_CDH: u32 = 0x0201_4b50;
const SIG_Z64_EOCD: u32 = 0x0606_4b50;
const SIG_Z64_LOC: u32 = 0x0706_4b50;
const SIG_EOCD: u32 = 0x0605_4b50;
const EXTRA_ZIP64_ID: u16 = 0x0001;
const FLAG_UTF8: u16 = 0x0800;
const METHOD_STORE: u16 = 0;
const METHOD_DEFLATE: u16 = 8;
const U32_MAX_U64: u64 = 0xFFFF_FFFF;
const STREAM_BUF_SIZE: usize = 256 * 1024;
const MAX_CD_BYTES: u64 = 512 * 1024 * 1024;
/// 元数据 JSON 条目（如 `manifest.json`）读取上限（64 MiB）。
pub const MAX_JSON_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
/// `read_entry_bytes` 初始预分配封顶（1 MiB），防止伪造超大 `uncomp_size` 瞬时耗尽内存。
const MAX_PREALLOC_BYTES: u64 = 1024 * 1024;
/// 单条目流式解压默认上限（4 GiB），阻断高压缩比单文件 Zip Bomb。
pub const MAX_SINGLE_EXTRACT_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// 整包累计流式解压默认预算（32 GiB），阻断多条目组合型 Zip Bomb。
pub const MAX_ARCHIVE_EXTRACT_BYTES: u64 = 32 * 1024 * 1024 * 1024;

struct CentralEntry {
    name: Vec<u8>,
    method: u16,
    crc32: u32,
    comp_size: u64,
    uncomp_size: u64,
    local_offset: u64,
}

/// 标准 ZIP / ZIP64 流式写入器。
pub struct ZipWriter {
    inner: BufWriter<File>,
    pos: u64,
    entries: Vec<CentralEntry>,
    buf: Vec<u8>,
    poisoned: bool,
}

impl ZipWriter {
    pub fn create(file: File) -> Self {
        Self {
            inner: BufWriter::with_capacity(STREAM_BUF_SIZE, file),
            pos: 0,
            entries: Vec::new(),
            buf: vec![0u8; STREAM_BUF_SIZE],
            poisoned: false,
        }
    }

    fn ensure_healthy(&self) -> MiaoResult<()> {
        if self.poisoned {
            return Err(MiaoError::Unknown(
                "素材包写入器因前序写入回滚失败已损坏，无法继续写入".into(),
            ));
        }
        Ok(())
    }

    fn rollback_to(&mut self, offset: u64) {
        let flush_ok = self.inner.flush().is_ok();
        let seek_ok = self.inner.seek(SeekFrom::Start(offset)).is_ok();
        let trunc_ok = self.inner.get_ref().set_len(offset).is_ok();
        if flush_ok && seek_ok && trunc_ok {
            self.pos = offset;
        } else {
            self.poisoned = true;
        }
    }

    /// 以 Store（Method 0）单遍流式写入磁盘文件，返回 `(写入字节数, BLAKE3 十六进制)`。
    /// 若中途发生读取或写入错误，自动将归档回退并截断至本条日起始偏移，绝不残留损坏的 LFH/数据片段。
    pub fn add_stored_file(&mut self, name: &str, src_path: &Path) -> MiaoResult<(u64, String)> {
        self.ensure_healthy()?;
        validate_entry_name(name)?;
        let mut src = File::open(src_path)
            .map_err(|e| io_err(&format!("打开待打包文件 {} 失败", src_path.display()), e))?;
        let expected_len = src
            .metadata()
            .map_err(|e| io_err(&format!("读取文件元数据 {} 失败", src_path.display()), e))?
            .len();
        let label = src_path.display().to_string();
        self.add_stored_reader(name, &mut src, expected_len, &label)
    }

    /// 内部通用 Store 流式写入实现（便于测试注入中途读失败并验证回退截断）。
    pub(crate) fn add_stored_reader(
        &mut self,
        name: &str,
        src: &mut impl Read,
        expected_len: u64,
        src_label: &str,
    ) -> MiaoResult<(u64, String)> {
        self.ensure_healthy()?;
        validate_entry_name(name)?;

        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| MiaoError::InvalidArgs(format!("归档路径过长: {name}")))?;
        let use_zip64_lfh = expected_len >= U32_MAX_U64;
        let extra_len: u16 = if use_zip64_lfh { 20 } else { 0 };
        let local_offset = self.pos;

        let write_entry = (|| -> MiaoResult<(u64, u32, String)> {
            let mut lfh = [0u8; 30];
            lfh[0..4].copy_from_slice(&SIG_LFH.to_le_bytes());
            lfh[4..6].copy_from_slice(&(if use_zip64_lfh { 45u16 } else { 20u16 }).to_le_bytes());
            lfh[6..8].copy_from_slice(&FLAG_UTF8.to_le_bytes());
            lfh[8..10].copy_from_slice(&METHOD_STORE.to_le_bytes());
            lfh[12..14].copy_from_slice(&0x0021u16.to_le_bytes());
            if use_zip64_lfh {
                lfh[18..22].copy_from_slice(&u32::MAX.to_le_bytes());
                lfh[22..26].copy_from_slice(&u32::MAX.to_le_bytes());
            }
            lfh[26..28].copy_from_slice(&name_len.to_le_bytes());
            lfh[28..30].copy_from_slice(&extra_len.to_le_bytes());

            self.write_all_counted(&lfh)?;
            self.write_all_counted(name_bytes)?;
            if use_zip64_lfh {
                let mut z64 = [0u8; 20];
                z64[0..2].copy_from_slice(&EXTRA_ZIP64_ID.to_le_bytes());
                z64[2..4].copy_from_slice(&16u16.to_le_bytes());
                self.write_all_counted(&z64)?;
            }

            let mut crc = Crc::new();
            let mut hasher = blake3::Hasher::new();
            let mut actual_len = 0u64;
            loop {
                let n = src
                    .read(&mut self.buf)
                    .map_err(|e| io_err(&format!("读取待打包文件 {src_label} 失败"), e))?;
                if n == 0 {
                    break;
                }
                let chunk = &self.buf[..n];
                crc.update(chunk);
                hasher.update(chunk);
                self.inner
                    .write_all(chunk)
                    .map_err(|e| io_err("写入素材包数据失败", e))?;
                actual_len = actual_len.saturating_add(n as u64);
                self.pos = self.pos.saturating_add(n as u64);
                if !use_zip64_lfh && actual_len >= U32_MAX_U64 {
                    return Err(MiaoError::Unknown(format!(
                        "打包期间源文件增长超过 4 GiB：{src_label}"
                    )));
                }
            }

            let final_crc = crc.sum();
            let final_hash = hasher.finalize().to_hex().to_string();
            let end_pos = self.pos;

            // 回填 LFH 中的 CRC-32 与精确大小
            self.inner
                .seek(SeekFrom::Start(local_offset + 14))
                .map_err(|e| io_err("回填素材包头部定位失败", e))?;
            if use_zip64_lfh {
                self.inner
                    .write_all(&final_crc.to_le_bytes())
                    .map_err(|e| io_err("回填 CRC-32 失败", e))?;
                let z64_data_pos = local_offset + 30 + name_bytes.len() as u64 + 4;
                self.inner
                    .seek(SeekFrom::Start(z64_data_pos))
                    .map_err(|e| io_err("回填 ZIP64 扩展头定位失败", e))?;
                let mut sizes = [0u8; 16];
                sizes[0..8].copy_from_slice(&actual_len.to_le_bytes());
                sizes[8..16].copy_from_slice(&actual_len.to_le_bytes());
                self.inner
                    .write_all(&sizes)
                    .map_err(|e| io_err("回填 ZIP64 尺寸失败", e))?;
            } else {
                let sz32 = actual_len as u32;
                let mut patch = [0u8; 12];
                patch[0..4].copy_from_slice(&final_crc.to_le_bytes());
                patch[4..8].copy_from_slice(&sz32.to_le_bytes());
                patch[8..12].copy_from_slice(&sz32.to_le_bytes());
                self.inner
                    .write_all(&patch)
                    .map_err(|e| io_err("回填素材包头部失败", e))?;
            }
            self.inner
                .seek(SeekFrom::Start(end_pos))
                .map_err(|e| io_err("恢复素材包写入尾指针失败", e))?;
            Ok((actual_len, final_crc, final_hash))
        })();

        let (actual_len, final_crc, final_hash) = match write_entry {
            Ok(v) => v,
            Err(e) => {
                self.rollback_to(local_offset);
                return Err(e);
            }
        };

        self.entries.push(CentralEntry {
            name: name_bytes.to_vec(),
            method: METHOD_STORE,
            crc32: final_crc,
            comp_size: actual_len,
            uncomp_size: actual_len,
            local_offset,
        });
        Ok((actual_len, final_hash))
    }

    /// 写入内存中字节（自动尝试 Deflate 压缩，压缩不减小时回退 Store）。
    pub fn add_deflated_bytes(&mut self, name: &str, data: &[u8]) -> MiaoResult<()> {
        self.ensure_healthy()?;
        validate_entry_name(name)?;
        let mut crc = Crc::new();
        crc.update(data);
        let crc_val = crc.sum();

        let mut enc = DeflateEncoder::new(Vec::with_capacity(data.len() / 2), Compression::default());
        enc.write_all(data)
            .map_err(|e| io_err("压缩清单数据失败", e))?;
        let deflated = enc
            .finish()
            .map_err(|e| io_err("完成清单压缩失败", e))?;

        let (method, payload): (u16, &[u8]) = if deflated.len() < data.len() {
            (METHOD_DEFLATE, &deflated)
        } else {
            (METHOD_STORE, data)
        };

        let uncomp_size = data.len() as u64;
        let comp_size = payload.len() as u64;
        let name_bytes = name.as_bytes();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| MiaoError::InvalidArgs(format!("归档路径过长: {name}")))?;
        let use_zip64_lfh = uncomp_size >= U32_MAX_U64 || comp_size >= U32_MAX_U64;
        let extra_len: u16 = if use_zip64_lfh { 20 } else { 0 };
        let local_offset = self.pos;

        let write_entry = (|| -> MiaoResult<()> {
            let mut lfh = [0u8; 30];
            lfh[0..4].copy_from_slice(&SIG_LFH.to_le_bytes());
            lfh[4..6].copy_from_slice(&(if use_zip64_lfh { 45u16 } else { 20u16 }).to_le_bytes());
            lfh[6..8].copy_from_slice(&FLAG_UTF8.to_le_bytes());
            lfh[8..10].copy_from_slice(&method.to_le_bytes());
            lfh[12..14].copy_from_slice(&0x0021u16.to_le_bytes());
            lfh[14..18].copy_from_slice(&crc_val.to_le_bytes());
            lfh[18..22].copy_from_slice(
                &(if use_zip64_lfh { u32::MAX } else { comp_size as u32 }).to_le_bytes(),
            );
            lfh[22..26].copy_from_slice(
                &(if use_zip64_lfh { u32::MAX } else { uncomp_size as u32 }).to_le_bytes(),
            );
            lfh[26..28].copy_from_slice(&name_len.to_le_bytes());
            lfh[28..30].copy_from_slice(&extra_len.to_le_bytes());

            self.write_all_counted(&lfh)?;
            self.write_all_counted(name_bytes)?;
            if use_zip64_lfh {
                let mut z64 = [0u8; 20];
                z64[0..2].copy_from_slice(&EXTRA_ZIP64_ID.to_le_bytes());
                z64[2..4].copy_from_slice(&16u16.to_le_bytes());
                z64[4..12].copy_from_slice(&uncomp_size.to_le_bytes());
                z64[12..20].copy_from_slice(&comp_size.to_le_bytes());
                self.write_all_counted(&z64)?;
            }
            self.write_all_counted(payload)?;
            Ok(())
        })();
        if let Err(e) = write_entry {
            self.rollback_to(local_offset);
            return Err(e);
        }

        self.entries.push(CentralEntry {
            name: name_bytes.to_vec(),
            method,
            crc32: crc_val,
            comp_size,
            uncomp_size,
            local_offset,
        });
        Ok(())
    }

    /// 写入 Central Directory（按需自动启用 ZIP64）、EOCD 并 `sync_data` 刷盘，返回最终归档总字节数。
    pub fn finish(mut self) -> MiaoResult<u64> {
        self.ensure_healthy()?;
        let cd_offset = self.pos;
        let entries = std::mem::take(&mut self.entries);
        let entry_count = entries.len() as u64;

        for e in &entries {
            let need_u = e.uncomp_size >= U32_MAX_U64;
            let need_c = e.comp_size >= U32_MAX_U64;
            let need_o = e.local_offset >= U32_MAX_U64;
            let need_z64 = need_u || need_c || need_o;

            let mut z64_extra = Vec::new();
            if need_z64 {
                let data_bytes = ((need_u as usize) + (need_c as usize) + (need_o as usize)) * 8;
                z64_extra.extend_from_slice(&EXTRA_ZIP64_ID.to_le_bytes());
                z64_extra.extend_from_slice(&(data_bytes as u16).to_le_bytes());
                if need_u {
                    z64_extra.extend_from_slice(&e.uncomp_size.to_le_bytes());
                }
                if need_c {
                    z64_extra.extend_from_slice(&e.comp_size.to_le_bytes());
                }
                if need_o {
                    z64_extra.extend_from_slice(&e.local_offset.to_le_bytes());
                }
            }

            let ver: u16 = if need_z64 { 45 } else { 20 };
            let mut cdh = [0u8; 46];
            cdh[0..4].copy_from_slice(&SIG_CDH.to_le_bytes());
            cdh[4..6].copy_from_slice(&ver.to_le_bytes());
            cdh[6..8].copy_from_slice(&ver.to_le_bytes());
            cdh[8..10].copy_from_slice(&FLAG_UTF8.to_le_bytes());
            cdh[10..12].copy_from_slice(&e.method.to_le_bytes());
            cdh[14..16].copy_from_slice(&0x0021u16.to_le_bytes());
            cdh[16..20].copy_from_slice(&e.crc32.to_le_bytes());
            cdh[20..24]
                .copy_from_slice(&(if need_c { u32::MAX } else { e.comp_size as u32 }).to_le_bytes());
            cdh[24..28].copy_from_slice(
                &(if need_u { u32::MAX } else { e.uncomp_size as u32 }).to_le_bytes(),
            );
            cdh[28..30].copy_from_slice(&(e.name.len() as u16).to_le_bytes());
            cdh[30..32].copy_from_slice(&(z64_extra.len() as u16).to_le_bytes());
            cdh[42..46].copy_from_slice(
                &(if need_o { u32::MAX } else { e.local_offset as u32 }).to_le_bytes(),
            );

            self.write_all_counted(&cdh)?;
            self.write_all_counted(&e.name)?;
            if !z64_extra.is_empty() {
                self.write_all_counted(&z64_extra)?;
            }
        }

        let cd_size = self.pos - cd_offset;
        let need_z64_eocd = entry_count >= u16::MAX as u64
            || cd_size >= U32_MAX_U64
            || cd_offset >= U32_MAX_U64;

        if need_z64_eocd {
            let z64_eocd_offset = self.pos;
            let mut z64_eocd = [0u8; 56];
            z64_eocd[0..4].copy_from_slice(&SIG_Z64_EOCD.to_le_bytes());
            z64_eocd[4..12].copy_from_slice(&44u64.to_le_bytes());
            z64_eocd[12..14].copy_from_slice(&45u16.to_le_bytes());
            z64_eocd[14..16].copy_from_slice(&45u16.to_le_bytes());
            z64_eocd[24..32].copy_from_slice(&entry_count.to_le_bytes());
            z64_eocd[32..40].copy_from_slice(&entry_count.to_le_bytes());
            z64_eocd[40..48].copy_from_slice(&cd_size.to_le_bytes());
            z64_eocd[48..56].copy_from_slice(&cd_offset.to_le_bytes());
            self.write_all_counted(&z64_eocd)?;

            let mut z64_loc = [0u8; 20];
            z64_loc[0..4].copy_from_slice(&SIG_Z64_LOC.to_le_bytes());
            z64_loc[8..16].copy_from_slice(&z64_eocd_offset.to_le_bytes());
            z64_loc[16..20].copy_from_slice(&1u32.to_le_bytes());
            self.write_all_counted(&z64_loc)?;
        }

        let count16 = entry_count.min(u16::MAX as u64) as u16;
        let cd_size32 = cd_size.min(U32_MAX_U64) as u32;
        let cd_off32 = cd_offset.min(U32_MAX_U64) as u32;
        let mut eocd = [0u8; 22];
        eocd[0..4].copy_from_slice(&SIG_EOCD.to_le_bytes());
        eocd[8..10].copy_from_slice(&count16.to_le_bytes());
        eocd[10..12].copy_from_slice(&count16.to_le_bytes());
        eocd[12..16].copy_from_slice(&cd_size32.to_le_bytes());
        eocd[16..20].copy_from_slice(&cd_off32.to_le_bytes());
        self.write_all_counted(&eocd)?;

        self.inner
            .flush()
            .map_err(|e| io_err("刷新素材包输出缓冲失败", e))?;
        let file = self
            .inner
            .into_inner()
            .map_err(|e| io_err("完成素材包写入失败", e.into_error()))?;
        file.sync_data()
            .map_err(|e| io_err("同步素材包落盘失败", e))?;
        Ok(self.pos)
    }

    fn write_all_counted(&mut self, bytes: &[u8]) -> MiaoResult<()> {
        self.inner
            .write_all(bytes)
            .map_err(|e| io_err("写入素材包数据失败", e))?;
        self.pos = self.pos.saturating_add(bytes.len() as u64);
        Ok(())
    }
}

/// ZIP 中央目录解析出的条目索引。
#[derive(Debug, Clone)]
pub struct ZipEntryInfo {
    pub method: u16,
    pub crc32: u32,
    pub comp_size: u64,
    pub uncomp_size: u64,
    pub local_offset: u64,
}

/// 标准 ZIP / ZIP64 随机访问读取器。
pub struct ZipReader {
    file: File,
    file_len: u64,
    entries: HashMap<String, ZipEntryInfo>,
    extracted_total_bytes: u64,
    max_single_extract_bytes: u64,
    max_total_extract_bytes: u64,
}

impl ZipReader {
    pub fn open(path: &Path) -> MiaoResult<Self> {
        let mut file = File::open(path)
            .map_err(|e| io_err(&format!("打开素材包 {} 失败", path.display()), e))?;
        let file_len = file
            .metadata()
            .map_err(|e| io_err("读取素材包大小失败", e))?
            .len();
        if file_len < 22 {
            return Err(MiaoError::InvalidArgs("无效的 .miaopack 文件（文件过小）".into()));
        }

        let tail_len = file_len.min(65_535 + 22) as usize;
        let tail_start = file_len - tail_len as u64;
        file.seek(SeekFrom::Start(tail_start))
            .map_err(|e| io_err("定位素材包尾部失败", e))?;
        let mut tail = vec![0u8; tail_len];
        file.read_exact(&mut tail)
            .map_err(|e| io_err("读取素材包尾部失败", e))?;

        let mut eocd_rel = None;
        for i in (0..=tail_len - 22).rev() {
            if read_u32_le(&tail, i) == SIG_EOCD {
                let comment_len = read_u16_le(&tail, i + 20) as usize;
                if i + 22 + comment_len == tail_len {
                    eocd_rel = Some(i);
                    break;
                }
            }
        }
        let eocd_rel = eocd_rel
            .ok_or_else(|| MiaoError::InvalidArgs("无效的 .miaopack 文件（未找到 ZIP 目录尾）".into()))?;
        let eocd_abs = tail_start + eocd_rel as u64;

        let mut total_entries = read_u16_le(&tail, eocd_rel + 10) as u64;
        let mut cd_size = read_u32_le(&tail, eocd_rel + 12) as u64;
        let mut cd_offset = read_u32_le(&tail, eocd_rel + 16) as u64;

        // 检测 ZIP64 EOCD Locator（紧贴 EOCD 前 20 字节）
        if eocd_abs >= 20 {
            let mut loc = [0u8; 20];
            file.seek(SeekFrom::Start(eocd_abs - 20))
                .map_err(|e| io_err("定位 ZIP64 Locator 失败", e))?;
            file.read_exact(&mut loc)
                .map_err(|e| io_err("读取 ZIP64 Locator 失败", e))?;
            if read_u32_le(&loc, 0) == SIG_Z64_LOC {
                let z64_off = read_u64_le(&loc, 8);
                if z64_off.checked_add(56).is_none_or(|end| end > eocd_abs - 20) {
                    return Err(MiaoError::InvalidArgs("损坏的 .miaopack（ZIP64 偏移越界）".into()));
                }
                let mut z64 = [0u8; 56];
                file.seek(SeekFrom::Start(z64_off))
                    .map_err(|e| io_err("定位 ZIP64 EOCD 失败", e))?;
                file.read_exact(&mut z64)
                    .map_err(|e| io_err("读取 ZIP64 EOCD 失败", e))?;
                if read_u32_le(&z64, 0) != SIG_Z64_EOCD {
                    return Err(MiaoError::InvalidArgs("损坏的 .miaopack（ZIP64 签名无效）".into()));
                }
                total_entries = read_u64_le(&z64, 32);
                cd_size = read_u64_le(&z64, 40);
                cd_offset = read_u64_le(&z64, 48);
            }
        }

        if cd_size > MAX_CD_BYTES || cd_offset.saturating_add(cd_size) > eocd_abs {
            return Err(MiaoError::InvalidArgs("损坏的 .miaopack（中央目录区间非法）".into()));
        }

        file.seek(SeekFrom::Start(cd_offset))
            .map_err(|e| io_err("定位中央目录失败", e))?;
        let mut cd_buf = vec![0u8; cd_size as usize];
        file.read_exact(&mut cd_buf)
            .map_err(|e| io_err("读取中央目录失败", e))?;

        let mut entries = HashMap::with_capacity((total_entries as usize).min(65_536));
        let mut cursor = 0usize;
        for _ in 0..total_entries {
            if cursor + 46 > cd_buf.len() || read_u32_le(&cd_buf, cursor) != SIG_CDH {
                return Err(MiaoError::InvalidArgs("损坏的 .miaopack（中央目录条目异常）".into()));
            }
            let method = read_u16_le(&cd_buf, cursor + 10);
            let crc32 = read_u32_le(&cd_buf, cursor + 16);
            let mut comp_size = read_u32_le(&cd_buf, cursor + 20) as u64;
            let mut uncomp_size = read_u32_le(&cd_buf, cursor + 24) as u64;
            let name_len = read_u16_le(&cd_buf, cursor + 28) as usize;
            let extra_len = read_u16_le(&cd_buf, cursor + 30) as usize;
            let comment_len = read_u16_le(&cd_buf, cursor + 32) as usize;
            let mut local_offset = read_u32_le(&cd_buf, cursor + 42) as u64;

            let name_start = cursor + 46;
            let extra_start = name_start + name_len;
            let next_cursor = extra_start + extra_len + comment_len;
            if next_cursor > cd_buf.len() {
                return Err(MiaoError::InvalidArgs("损坏的 .miaopack（中央目录越界）".into()));
            }
            let name = std::str::from_utf8(&cd_buf[name_start..extra_start])
                .map_err(|_| MiaoError::InvalidArgs("损坏的 .miaopack（条目名非有效 UTF-8）".into()))?
                .to_string();
            validate_entry_name(&name)?;

            if extra_len > 0
                && (uncomp_size == U32_MAX_U64
                    || comp_size == U32_MAX_U64
                    || local_offset == U32_MAX_U64)
            {
                parse_zip64_extra(
                    &cd_buf[extra_start..extra_start + extra_len],
                    &mut uncomp_size,
                    &mut comp_size,
                    &mut local_offset,
                )?;
            }

            entries.insert(
                name,
                ZipEntryInfo { method, crc32, comp_size, uncomp_size, local_offset },
            );
            cursor = next_cursor;
        }

        Ok(Self {
            file,
            file_len,
            entries,
            extracted_total_bytes: 0,
            max_single_extract_bytes: MAX_SINGLE_EXTRACT_BYTES,
            max_total_extract_bytes: MAX_ARCHIVE_EXTRACT_BYTES,
        })
    }

    #[cfg(test)]
    pub(crate) fn set_extract_limits(&mut self, max_single_bytes: u64, max_total_bytes: u64) {
        self.max_single_extract_bytes = max_single_bytes;
        self.max_total_extract_bytes = max_total_bytes;
    }

    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    pub fn get(&self, name: &str) -> Option<&ZipEntryInfo> {
        self.entries.get(name)
    }

    /// 读取单个条目全部字节到内存（带最大解压字节上限防 Zip Bomb，初始预分配封顶 1 MiB 按流扩容，自动校验 CRC-32）。
    pub fn read_entry_bytes(&mut self, name: &str, max_bytes: u64) -> MiaoResult<Vec<u8>> {
        let effective_max = max_bytes.min(MAX_JSON_ENTRY_BYTES);
        let info = self
            .entries
            .get(name)
            .cloned()
            .ok_or_else(|| MiaoError::InvalidArgs(format!("素材包缺少条目：{name}")))?;
        if info.uncomp_size > effective_max {
            return Err(MiaoError::InvalidArgs(format!(
                "素材包条目 {name} 超过允许体积上限（{} > {effective_max}）",
                info.uncomp_size
            )));
        }
        let prealloc = info.uncomp_size.min(effective_max).min(MAX_PREALLOC_BYTES) as usize;
        let mut out = Vec::with_capacity(prealloc);
        let (written, _) = self.stream_entry(&info, name, effective_max, &mut out)?;
        if written != info.uncomp_size {
            return Err(MiaoError::InvalidArgs(format!("素材包条目 {name} 长度不匹配")));
        }
        Ok(out)
    }

    /// 将单个条目流式解压/提取到 `out`（受单条目与整包解压字节上限守卫防 Zip Bomb），同步计算并校验 CRC-32，返回 `(写入字节数, BLAKE3 十六进制)`。
    pub fn extract_entry_to_writer(
        &mut self,
        name: &str,
        out: &mut impl Write,
    ) -> MiaoResult<(u64, String)> {
        let info = self
            .entries
            .get(name)
            .cloned()
            .ok_or_else(|| MiaoError::InvalidArgs(format!("素材包缺少条目：{name}")))?;
        if info.uncomp_size > self.max_single_extract_bytes {
            return Err(MiaoError::InvalidArgs(format!(
                "素材包条目 {name} 解压体积超过单文件安全上限（{} > {}）",
                info.uncomp_size, self.max_single_extract_bytes
            )));
        }
        let remaining_budget = self
            .max_total_extract_bytes
            .saturating_sub(self.extracted_total_bytes);
        if info.uncomp_size > remaining_budget {
            return Err(MiaoError::InvalidArgs(format!(
                "素材包累计解压体积超过安全预算上限（{}）",
                self.max_total_extract_bytes
            )));
        }
        let cap = info
            .uncomp_size
            .min(self.max_single_extract_bytes)
            .min(remaining_budget);
        let (written, hash) = self.stream_entry(&info, name, cap, out)?;
        self.extracted_total_bytes = self.extracted_total_bytes.saturating_add(written);
        Ok((written, hash))
    }

    fn stream_entry(
        &mut self,
        info: &ZipEntryInfo,
        name: &str,
        max_out_bytes: u64,
        out: &mut impl Write,
    ) -> MiaoResult<(u64, String)> {
        if info.local_offset.saturating_add(30) > self.file_len {
            return Err(MiaoError::InvalidArgs(format!("素材包条目 {name} 头部偏移越界")));
        }
        self.file
            .seek(SeekFrom::Start(info.local_offset))
            .map_err(|e| io_err("定位素材包条目失败", e))?;
        let mut lfh = [0u8; 30];
        self.file
            .read_exact(&mut lfh)
            .map_err(|e| io_err("读取素材包条目头失败", e))?;
        if read_u32_le(&lfh, 0) != SIG_LFH {
            return Err(MiaoError::InvalidArgs(format!("素材包条目 {name} 本地头签名损坏")));
        }
        let name_len = read_u16_le(&lfh, 26) as u64;
        let extra_len = read_u16_le(&lfh, 28) as u64;
        let data_start = info.local_offset + 30 + name_len + extra_len;
        if data_start.saturating_add(info.comp_size) > self.file_len {
            return Err(MiaoError::InvalidArgs(format!("素材包条目 {name} 数据区间越界")));
        }
        self.file
            .seek(SeekFrom::Start(data_start))
            .map_err(|e| io_err("定位素材包条目数据失败", e))?;

        let limited = (&mut self.file).take(info.comp_size);
        let mut crc = Crc::new();
        let mut hasher = blake3::Hasher::new();
        let mut written = 0u64;
        let mut buf = vec![0u8; STREAM_BUF_SIZE];

        let mut pump = |reader: &mut dyn Read| -> MiaoResult<()> {
            loop {
                let n = reader
                    .read(&mut buf)
                    .map_err(|e| io_err(&format!("解压素材包条目 {name} 失败"), e))?;
                if n == 0 {
                    break;
                }
                written = written.saturating_add(n as u64);
                if written > max_out_bytes {
                    return Err(MiaoError::InvalidArgs(format!(
                        "素材包条目 {name} 实际输出超出声明长度"
                    )));
                }
                let slice = &buf[..n];
                crc.update(slice);
                hasher.update(slice);
                out.write_all(slice)
                    .map_err(|e| io_err(&format!("写出素材包条目 {name} 失败"), e))?;
            }
            Ok(())
        };

        match info.method {
            METHOD_STORE => {
                let mut r = limited;
                pump(&mut r)?;
            }
            METHOD_DEFLATE => {
                let mut dec = DeflateDecoder::new(limited);
                pump(&mut dec)?;
            }
            other => {
                return Err(MiaoError::InvalidArgs(format!(
                    "素材包条目 {name} 使用了不支持的压缩方式 ({other})"
                )));
            }
        }

        if written != info.uncomp_size {
            return Err(MiaoError::InvalidArgs(format!(
                "素材包条目 {name} 字节数不匹配（预期 {}，实际 {written}）",
                info.uncomp_size
            )));
        }
        if crc.sum() != info.crc32 {
            return Err(MiaoError::InvalidArgs(format!(
                "素材包条目 {name} CRC-32 校验失败，文件可能已损坏"
            )));
        }
        Ok((written, hasher.finalize().to_hex().to_string()))
    }
}

/// 严格校验归档内路径名，彻底拒绝路径穿越、绝对路径与反斜杠。
pub fn validate_entry_name(name: &str) -> MiaoResult<()> {
    if name.is_empty()
        || name.starts_with('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.split('/').any(|seg| seg == ".." || seg == ".")
    {
        return Err(MiaoError::InvalidArgs(format!("非法素材包内部路径：{name:?}")));
    }
    Ok(())
}

fn parse_zip64_extra(
    extra: &[u8],
    uncomp_size: &mut u64,
    comp_size: &mut u64,
    local_offset: &mut u64,
) -> MiaoResult<()> {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let header_id = read_u16_le(extra, pos);
        let size = read_u16_le(extra, pos + 2) as usize;
        pos += 4;
        if pos + size > extra.len() {
            break;
        }
        if header_id == EXTRA_ZIP64_ID {
            let mut off = pos;
            let end = pos + size;
            if *uncomp_size == U32_MAX_U64 && off + 8 <= end {
                *uncomp_size = read_u64_le(extra, off);
                off += 8;
            }
            if *comp_size == U32_MAX_U64 && off + 8 <= end {
                *comp_size = read_u64_le(extra, off);
                off += 8;
            }
            if *local_offset == U32_MAX_U64 && off + 8 <= end {
                *local_offset = read_u64_le(extra, off);
            }
            return Ok(());
        }
        pos += size;
    }
    Err(MiaoError::InvalidArgs("损坏的 .miaopack（缺少 ZIP64 扩展字段）".into()))
}

#[inline]
fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn read_u64_le(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

fn io_err(ctx: &str, e: std::io::Error) -> MiaoError {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        MiaoError::IoPermission(format!("{ctx}: {e}"))
    } else {
        MiaoError::Unknown(format!("{ctx}: {e}"))
    }
}
