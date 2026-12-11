//! 全局在途像素字节预算信号量（512 MiB 上限）与 64 KB 文件头预检防解压炸弹护栏。

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;

use parking_lot::{Condvar, Mutex};

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{MAX_DECODE_ALLOC_BYTES, MAX_DECODE_DIM, MAX_DECODE_PIXELS};
use crate::media::format::{self, ImageFormat};

/// 后台批量转码全局在途像素内存预算上限（512 MiB）。
pub const DEFAULT_TRANSCODE_BUDGET_BYTES: usize = 512 * 1024 * 1024;
/// 文件头预检最大读取字节数（64 KB）。
pub const HEADER_PRECHECK_BYTES: usize = 64 * 1024;

struct BudgetState {
    in_flight: usize,
    peak_in_flight: usize,
}

/// 线程安全的在途像素字节预算信号量（防止多张 8K 16-bit PSD / HDR 并发转码撑爆内存）。
pub struct PixelByteBudget {
    capacity: usize,
    state: Mutex<BudgetState>,
    cv: Condvar,
}

/// RAII 预算许可：作用域退出或发生 panic 时自动归还字节配额并唤醒等待线程。
pub struct BudgetPermit<'a> {
    budget: &'a PixelByteBudget,
    reserved: usize,
}

impl PixelByteBudget {
    pub fn new(capacity_bytes: usize) -> Self {
        Self {
            capacity: capacity_bytes.max(1024 * 1024),
            state: Mutex::new(BudgetState { in_flight: 0, peak_in_flight: 0 }),
            cv: Condvar::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn in_flight_bytes(&self) -> usize {
        self.state.lock().in_flight
    }

    pub fn peak_in_flight_bytes(&self) -> usize {
        self.state.lock().peak_in_flight
    }

    /// 申请 `requested_bytes` 像素预算；单张超上限时独占全量配额，绝不死锁。
    pub fn acquire(&self, requested_bytes: usize) -> BudgetPermit<'_> {
        let reserve = requested_bytes.clamp(1, self.capacity);
        let mut st = self.state.lock();
        while st.in_flight.saturating_add(reserve) > self.capacity {
            self.cv.wait(&mut st);
        }
        st.in_flight += reserve;
        if st.in_flight > st.peak_in_flight {
            st.peak_in_flight = st.in_flight;
        }
        BudgetPermit { budget: self, reserved: reserve }
    }
}

impl Drop for BudgetPermit<'_> {
    fn drop(&mut self) {
        let mut st = self.budget.state.lock();
        st.in_flight = st.in_flight.saturating_sub(self.reserved);
        self.budget.cv.notify_all();
    }
}

/// 全局批量转码/导出在途像素字节预算单例（512 MiB 上限）。
pub fn global_transcode_budget() -> &'static PixelByteBudget {
    static BUDGET: OnceLock<PixelByteBudget> = OnceLock::new();
    BUDGET.get_or_init(|| PixelByteBudget::new(DEFAULT_TRANSCODE_BUDGET_BYTES))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderPrecheck {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub is_progressive_jpeg: bool,
    pub estimated_decode_bytes: usize,
    pub exceeds_single_decode_limit: bool,
}

impl HeaderPrecheck {
    /// 判断是否为超高像素 Progressive JPEG 解压炸弹（需拦截全量 DCT 缓冲分配）。
    pub fn is_progressive_jpeg_bomb(&self) -> bool {
        self.is_progressive_jpeg
            && (self.exceeds_single_decode_limit || self.estimated_decode_bytes > MAX_DECODE_ALLOC_BYTES)
    }
}

/// 仅读取文件前 64 KB 执行尺寸、渐进式 JPEG 与像素峰值内存预检（防解压炸弹 OOM）。
pub fn precheck_image_header_64k(path: &Path) -> MiaoResult<HeaderPrecheck> {
    let mut f = File::open(path)?;
    let mut buf = Vec::with_capacity(HEADER_PRECHECK_BYTES.min(8192));
    (&mut f).take(HEADER_PRECHECK_BYTES as u64).read_to_end(&mut buf)?;
    if buf.is_empty() {
        return Err(MiaoError::DecodeFailed("源文件为空".into()));
    }
    let fmt = format::detect_format(path, &buf)?;
    Ok(precheck_image_header_bytes(fmt, &buf))
}

/// 对前 64 KB 字节切片执行头部尺寸与解码内存预估（纯内存，供单元测试与热路径复用）。
pub fn precheck_image_header_bytes(fmt: ImageFormat, header: &[u8]) -> HeaderPrecheck {
    let mut width = 0u32;
    let mut height = 0u32;
    let mut bit_depth = 8u8;
    let mut channels = 4usize;
    let mut is_progressive_jpeg = false;

    match fmt {
        ImageFormat::Jpeg => {
            if let Some((w, h, comp, prog)) = scan_jpeg_sof_64k(header) {
                width = w;
                height = h;
                channels = usize::from(comp).max(3);
                is_progressive_jpeg = prog;
            }
        }
        ImageFormat::Png => {
            if header.len() >= 26 && header.starts_with(b"\x89PNG\r\n\x1a\n") && &header[12..16] == b"IHDR" {
                width = u32::from_be_bytes(header[16..20].try_into().unwrap());
                height = u32::from_be_bytes(header[20..24].try_into().unwrap());
                bit_depth = header[24].max(8);
            }
        }
        ImageFormat::WebP => {
            if let Some((w, h)) = crate::media::router::webp_dimensions(header) {
                width = w;
                height = h;
            }
        }
        ImageFormat::PsdRgb8 => {
            if header.len() >= 26 && &header[0..4] == b"8BPS" {
                channels = usize::from(u16::from_be_bytes([header[12], header[13]])).max(4);
                height = u32::from_be_bytes(header[14..18].try_into().unwrap());
                width = u32::from_be_bytes(header[18..22].try_into().unwrap());
                bit_depth = u16::from_be_bytes([header[22], header[23]]).min(32) as u8;
            }
        }
        ImageFormat::Qoi => {
            if let Some((w, h)) = crate::media::qoi::probe_qoi_dimensions(header) {
                width = w;
                height = h;
            }
        }
        ImageFormat::Gif => {
            if header.len() >= 10 && (&header[0..6] == b"GIF87a" || &header[0..6] == b"GIF89a") {
                width = u32::from(u16::from_le_bytes([header[6], header[7]]));
                height = u32::from(u16::from_le_bytes([header[8], header[9]]));
            }
        }
        ImageFormat::Bmp if header.len() >= 26 && &header[0..2] == b"BM" => {
            width = i32::from_le_bytes(header[18..22].try_into().unwrap()).unsigned_abs();
            height = i32::from_le_bytes(header[22..26].try_into().unwrap()).unsigned_abs();
        }
        _ => {}
    }

    let pixels = (width as usize).saturating_mul(height as usize);
    let bps = match bit_depth {
        0..=8 => 1usize,
        9..=16 => 2usize,
        _ => 4usize,
    };
    // 估算解码 + 工作空间的峰值在途字节（渐进式 JPEG 需额外保存全图 DCT 系数矩阵）
    let base_bytes = pixels
        .saturating_mul(channels.max(4))
        .saturating_mul(bps)
        .saturating_mul(if is_progressive_jpeg { 3 } else { 2 });
    let estimated_decode_bytes = base_bytes.max(4 * 1024 * 1024);
    let exceeds_single_decode_limit =
        width > MAX_DECODE_DIM || height > MAX_DECODE_DIM || pixels > MAX_DECODE_PIXELS;

    HeaderPrecheck {
        format: fmt,
        width,
        height,
        bit_depth,
        is_progressive_jpeg,
        estimated_decode_bytes,
        exceeds_single_decode_limit,
    }
}

/// 扫描前 64 KB JPEG 头部定位 SOF0/SOF1/SOF2（精确识别 Progressive `0xC2`/`0xCA` 与宽高）。
fn scan_jpeg_sof_64k(bytes: &[u8]) -> Option<(u32, u32, u8, bool)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut pos = 2usize;
    while pos + 4 <= bytes.len() {
        if bytes[pos] != 0xFF {
            pos += 1;
            continue;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > bytes.len() {
            break;
        }
        // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15（排除 DHT=C4, JPG=C8, DAC=CC）
        let is_sof = matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if is_sof && seg_len >= 8 {
            let h = u32::from(u16::from_be_bytes([bytes[pos + 3], bytes[pos + 4]]));
            let w = u32::from(u16::from_be_bytes([bytes[pos + 5], bytes[pos + 6]]));
            let comp = bytes[pos + 7];
            let progressive = matches!(marker, 0xC2 | 0xC6 | 0xCA | 0xCE);
            return Some((w, h, comp, progressive));
        }
        pos += seg_len;
    }
    None
}
