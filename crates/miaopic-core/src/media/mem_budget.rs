//! 全局在途像素字节预算信号量（512 MiB 上限）与 64 KB 文件头预检防解压炸弹护栏。

use std::cell::RefCell;
use std::fs::File;
use std::io::Read;
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::thread::ThreadId;
use std::time::Duration;

use parking_lot::{Condvar, Mutex};

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{
    for_each_jpeg_marker, MAX_DECODE_ALLOC_BYTES, MAX_DECODE_DIM, MAX_DECODE_PIXELS,
};
use crate::media::format::{self, ImageFormat};

/// 后台批量转码全局在途像素内存预算上限（512 MiB）。
pub const DEFAULT_TRANSCODE_BUDGET_BYTES: usize = 512 * 1024 * 1024;
/// Lightbox 交互式预览/HDR/瓦片在途解码峰值预算上限（256 MiB，避免多路预热叠加撑爆内存）。
pub const DEFAULT_PREVIEW_BUDGET_BYTES: usize = 256 * 1024 * 1024;
/// 前台缩略图滚动解码在途像素预算上限（256 MiB，独立于后台转码池防止互锁饥饿）。
pub const DEFAULT_THUMB_FG_BUDGET_BYTES: usize = 256 * 1024 * 1024;
/// 文件头预检最大读取字节数（64 KB）。
pub const HEADER_PRECHECK_BYTES: usize = 64 * 1024;

/// 内存预算隔离池：防止后台批量转码阻塞前台 Lightbox 预览或画廊缩略图滚动。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetPool {
    Preview,
    ThumbFg,
    BgTranscode,
}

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

thread_local! {
    /// 记录当前线程在各个 `PixelByteBudget` 实例上持有的 `(budget_addr, depth, held_bytes)`，
    /// 避免同线程嵌套申请预算时（例如转码外层已持有配额再进入 L3 解码/编码）在条件变量上自死锁。
    static HELD_BUDGETS: RefCell<Vec<(usize, usize, usize)>> = const { RefCell::new(Vec::new()) };
}

/// RAII 预算许可：作用域退出或发生 panic 时自动归还字节配额并唤醒等待线程（`!Send` 防止跨线程破坏 TLS 记账）。
pub struct BudgetPermit<'a> {
    budget: &'a PixelByteBudget,
    reserved: usize,
    owner_thread: ThreadId,
    _not_send: std::marker::PhantomData<*mut ()>,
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

    /// 申请 `requested_bytes` 像素预算；单张超上限时独占全量配额，同线程重入不阻塞且精确记账。
    pub fn acquire(&self, requested_bytes: usize) -> BudgetPermit<'_> {
        self.acquire_cancellable(requested_bytes, None, "")
            .expect("unconditional acquire cannot be cancelled")
    }

    /// 可中断版本预算申请：等待期间每 10ms 检查一次 `cancel` 标志，快速切图时零等待中止。
    pub fn acquire_cancellable(
        &self,
        requested_bytes: usize,
        cancel: Option<&AtomicBool>,
        cancel_msg: &str,
    ) -> MiaoResult<BudgetPermit<'_>> {
        if cancel.is_some_and(|f| f.load(Ordering::Relaxed)) {
            return Err(MiaoError::Cancelled(cancel_msg.into()));
        }
        let reserve = requested_bytes.clamp(1, self.capacity);
        let addr = (self as *const PixelByteBudget) as usize;
        let (is_reentrant, already_held) = HELD_BUDGETS.with(|cell| {
            let list = cell.borrow();
            list.iter()
                .find(|&&(a, _, _)| a == addr)
                .map_or((false, 0), |&(_, depth, held)| (depth > 0, held))
        });

        let added = if is_reentrant {
            let delta = reserve.saturating_sub(already_held);
            if delta > 0 {
                let mut st = self.state.lock();
                st.in_flight = st.in_flight.saturating_add(delta);
                if st.in_flight > st.peak_in_flight {
                    st.peak_in_flight = st.in_flight;
                }
            }
            delta
        } else {
            let mut st = self.state.lock();
            while st.in_flight.saturating_add(reserve) > self.capacity {
                if cancel.is_some_and(|f| f.load(Ordering::Relaxed)) {
                    return Err(MiaoError::Cancelled(cancel_msg.into()));
                }
                if cancel.is_some() {
                    self.cv.wait_for(&mut st, Duration::from_millis(10));
                } else {
                    self.cv.wait(&mut st);
                }
            }
            if cancel.is_some_and(|f| f.load(Ordering::Relaxed)) {
                return Err(MiaoError::Cancelled(cancel_msg.into()));
            }
            st.in_flight += reserve;
            if st.in_flight > st.peak_in_flight {
                st.peak_in_flight = st.in_flight;
            }
            reserve
        };

        HELD_BUDGETS.with(|cell| {
            let mut list = cell.borrow_mut();
            if let Some(entry) = list.iter_mut().find(|e| e.0 == addr) {
                entry.1 += 1;
                entry.2 = entry.2.saturating_add(added);
            } else {
                list.push((addr, 1, added));
            }
        });

        Ok(BudgetPermit {
            budget: self,
            reserved: added,
            owner_thread: std::thread::current().id(),
            _not_send: std::marker::PhantomData,
        })
    }
}

impl Drop for BudgetPermit<'_> {
    fn drop(&mut self) {
        if std::thread::current().id() == self.owner_thread {
            let addr = (self.budget as *const PixelByteBudget) as usize;
            let _ = HELD_BUDGETS.try_with(|cell| {
                let mut list = cell.borrow_mut();
                if let Some(idx) = list.iter().position(|e| e.0 == addr) {
                    list[idx].1 = list[idx].1.saturating_sub(1);
                    list[idx].2 = list[idx].2.saturating_sub(self.reserved);
                    if list[idx].1 == 0 {
                        list.swap_remove(idx);
                    }
                }
            });
        }
        if self.reserved > 0 {
            let mut st = self.budget.state.lock();
            st.in_flight = st.in_flight.saturating_sub(self.reserved);
            self.budget.cv.notify_all();
        }
    }
}

/// 全局批量转码/导出在途像素字节预算单例（512 MiB 上限）。
pub fn global_transcode_budget() -> &'static PixelByteBudget {
    static BUDGET: OnceLock<PixelByteBudget> = OnceLock::new();
    BUDGET.get_or_init(|| PixelByteBudget::new(DEFAULT_TRANSCODE_BUDGET_BYTES))
}

/// 全局 Lightbox 预览 / HDR / 瓦片在途解码峰值预算单例（256 MiB 上限，独立于后台转码池防止互锁饥饿）。
pub fn global_preview_budget() -> &'static PixelByteBudget {
    static BUDGET: OnceLock<PixelByteBudget> = OnceLock::new();
    BUDGET.get_or_init(|| PixelByteBudget::new(DEFAULT_PREVIEW_BUDGET_BYTES))
}

/// 全局前台缩略图滚动解码在途像素预算单例（256 MiB 上限，独立于后台转码池防止互锁饥饿）。
pub fn global_thumb_fg_budget() -> &'static PixelByteBudget {
    static BUDGET: OnceLock<PixelByteBudget> = OnceLock::new();
    BUDGET.get_or_init(|| PixelByteBudget::new(DEFAULT_THUMB_FG_BUDGET_BYTES))
}

/// 按隔离池枚举获取对应全局预算单例。
pub fn global_budget(pool: BudgetPool) -> &'static PixelByteBudget {
    match pool {
        BudgetPool::Preview => global_preview_budget(),
        BudgetPool::ThumbFg => global_thumb_fg_budget(),
        BudgetPool::BgTranscode => global_transcode_budget(),
    }
}

/// 选择当前线程解码应归属的预算池：若外层已持有 `Preview` / `ThumbFg` / `BgTranscode` 任一许可，
/// 则继续在同一池中重入记账（绝不跨池阻塞于饱和的后台转码池）；否则回退至 `default_pool`。
pub fn active_decode_budget(default_pool: BudgetPool) -> &'static PixelByteBudget {
    let preview = global_preview_budget();
    let thumb_fg = global_thumb_fg_budget();
    let bg = global_transcode_budget();
    let p_addr = (preview as *const PixelByteBudget) as usize;
    let t_addr = (thumb_fg as *const PixelByteBudget) as usize;
    let b_addr = (bg as *const PixelByteBudget) as usize;

    let held_pool = HELD_BUDGETS.with(|cell| {
        let list = cell.borrow();
        if list.iter().any(|&(a, d, _)| a == p_addr && d > 0) {
            Some(BudgetPool::Preview)
        } else if list.iter().any(|&(a, d, _)| a == t_addr && d > 0) {
            Some(BudgetPool::ThumbFg)
        } else if list.iter().any(|&(a, d, _)| a == b_addr && d > 0) {
            Some(BudgetPool::BgTranscode)
        } else {
            None
        }
    });
    global_budget(held_pool.unwrap_or(default_pool))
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
                channels = usize::from(comp).max(1);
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
        ImageFormat::Avif | ImageFormat::Heif => {
            let probe = crate::media::hdr::isobmff::probe_isobmff(header);
            if probe.width > 0 && probe.height > 0 {
                width = probe.width;
                height = probe.height;
                bit_depth = probe.bit_depth.max(8);
            }
        }
        ImageFormat::Jxr => {
            if let Ok(info) = crate::media::hdr::jxr::parse_jxr_header(header) {
                width = info.width;
                height = info.height;
                bit_depth = info.pixel_format.bit_depth().max(16);
            }
        }
        ImageFormat::Jxl | ImageFormat::Dds | ImageFormat::Tga => {
            if let Some((w, h)) = crate::media::decode::probe_fast_dimensions(fmt, header) {
                width = w;
                height = h;
                bit_depth = if fmt == ImageFormat::Jxl { 16 } else { 8 };
            }
        }
        ImageFormat::Tiff => {
            if let Ok(mut dec) = tiff::decoder::Decoder::new(std::io::Cursor::new(header)) {
                if let Ok((w, h)) = dec.dimensions() {
                    width = w;
                    height = h;
                    bit_depth = 16;
                }
            }
        }
        ImageFormat::CameraRaw => {
            return HeaderPrecheck {
                format: fmt,
                width: 0,
                height: 0,
                bit_depth: 16,
                is_progressive_jpeg: false,
                estimated_decode_bytes: 256 * 1024 * 1024,
                exceeds_single_decode_limit: false,
            };
        }
        ImageFormat::Exr | ImageFormat::RadianceHdr => {
            return HeaderPrecheck {
                format: fmt,
                width: 0,
                height: 0,
                bit_depth: 32,
                is_progressive_jpeg: false,
                estimated_decode_bytes: 128 * 1024 * 1024,
                exceeds_single_decode_limit: false,
            };
        }
        _ => {}
    }

    let pixels = (width as usize).saturating_mul(height as usize);
    let bps = match bit_depth {
        0..=8 => 1usize,
        9..=16 => 2usize,
        _ => 4usize,
    };
    // 估算解码 + 工作空间的峰值在途字节：
    // 渐进式 JPEG 按真实分量数（RGB=3, CMYK=4）估算 i16 DCT 系数缓冲（2 B/样点），
    // 确保 45–64 MP 合法 RGB/CMYK 渐进式 JPEG（<= 512 MiB）正常通过，仅拦截 >64 MP 或畸形分量数炸弹。
    let base_bytes = if is_progressive_jpeg {
        pixels
            .saturating_mul(channels.max(1))
            .saturating_mul(2)
            .max(pixels.saturating_mul(4))
    } else {
        pixels
            .saturating_mul(channels.max(4))
            .saturating_mul(bps)
            .saturating_mul(2)
    };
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
    let mut found = None;
    for_each_jpeg_marker(bytes, |seg| {
        // SOF0..SOF3, SOF5..SOF7, SOF9..SOF11, SOF13..SOF15（排除 DHT=C4, JPG=C8, DAC=CC）
        let is_sof = matches!(seg.marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if is_sof && seg.payload.len() >= 6 {
            let h = u32::from(u16::from_be_bytes([seg.payload[1], seg.payload[2]]));
            let w = u32::from(u16::from_be_bytes([seg.payload[3], seg.payload[4]]));
            let comp = seg.payload[5];
            let progressive = matches!(seg.marker, 0xC2 | 0xC6 | 0xCA | 0xCE);
            found = Some((w, h, comp, progressive));
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn acquire_cancellable_aborts_when_waiting_for_full_budget() {
        let budget = Arc::new(PixelByteBudget::new(64 * 1024 * 1024));
        let _held = budget.acquire(64 * 1024 * 1024);

        let cancel = Arc::new(AtomicBool::new(false));
        let b2 = Arc::clone(&budget);
        let c2 = Arc::clone(&cancel);
        let handle = std::thread::spawn(move || {
            b2.acquire_cancellable(32 * 1024 * 1024, Some(&c2), "cancelled").map(|_| ())
        });

        std::thread::sleep(Duration::from_millis(25));
        cancel.store(true, Ordering::Relaxed);
        let res = handle.join().unwrap();
        assert!(matches!(res, Err(MiaoError::Cancelled(_))));
        assert_eq!(budget.in_flight_bytes(), 64 * 1024 * 1024);
    }

    fn synthetic_progressive_sof2(w: u16, h: u16, components: u8) -> Vec<u8> {
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xC2];
        let seg_len = (8u16) + u16::from(components) * 3;
        jpeg.extend_from_slice(&seg_len.to_be_bytes());
        jpeg.push(8);
        jpeg.extend_from_slice(&h.to_be_bytes());
        jpeg.extend_from_slice(&w.to_be_bytes());
        jpeg.push(components);
        for c in 1..=components {
            jpeg.extend_from_slice(&[c, 0x11, 0]);
        }
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        jpeg
    }

    #[test]
    fn valid_45_to_64mp_progressive_rgb_jpeg_not_rejected_as_bomb() {
        // 50 MP RGB (8688×5792 = 50.3 MP) & 64 MP RGB (8000×8000) 必须通过
        for (w, h, comp) in [(8688, 5792, 3), (8000, 8000, 3), (8000, 8000, 4)] {
            let bytes = synthetic_progressive_sof2(w, h, comp);
            let pre = precheck_image_header_bytes(ImageFormat::Jpeg, &bytes);
            assert!(pre.is_progressive_jpeg);
            assert!(
                !pre.is_progressive_jpeg_bomb(),
                "{w}×{h} ({comp}ch) 合法渐进式 JPEG 不应被误判为炸弹（est={}）",
                pre.estimated_decode_bytes
            );
            let scan = crate::media::decode::scan_jpeg_headers_once(&bytes);
            assert!(
                !scan.is_progressive_bomb(),
                "{w}×{h} ({comp}ch) scan_jpeg_headers_once 不应误判为炸弹"
            );
        }

        // >64 MP (8192×8000 = 65.5 MP) 或异常大分量炸弹仍须拦截
        let over_64mp = synthetic_progressive_sof2(8192, 8000, 3);
        assert!(precheck_image_header_bytes(ImageFormat::Jpeg, &over_64mp).is_progressive_jpeg_bomb());
        assert!(crate::media::decode::scan_jpeg_headers_once(&over_64mp).is_progressive_bomb());
    }

    #[test]
    fn isolated_budget_pools_prevent_bg_transcode_from_starving_preview_or_thumb_fg() {
        let preview = global_budget(BudgetPool::Preview);
        let thumb_fg = global_budget(BudgetPool::ThumbFg);
        let bg = global_budget(BudgetPool::BgTranscode);
        assert!(!std::ptr::eq(preview, bg));
        assert!(!std::ptr::eq(thumb_fg, bg));
        assert!(!std::ptr::eq(preview, thumb_fg));

        // 持有 Preview 许可时，嵌套调用 active_decode_budget 必须留在 Preview 池而非落入 BgTranscode
        let _p = preview.acquire(1024 * 1024);
        assert!(std::ptr::eq(active_decode_budget(BudgetPool::BgTranscode), preview));
    }
}
