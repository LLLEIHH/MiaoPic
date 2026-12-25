//! 完整 TIFF / EXIF 二进制解析器（IFD0 + Exif SubIFD + GPS SubIFD）。
//!
//! 特点：
//! - 零 panic、严格边界校验与每 IFD 条目上限，抵御畸形/截断文件；
//! - 兼容可选 `"Exif\0\0"` 前缀、Little-Endian (`II`) 与 Big-Endian (`MM`)；
//! - 完整解析相机/镜头/曝光三要素/焦距/35mm 等效/EV/测光/曝光程序/白平衡/闪光灯/
//!   色彩空间/方向/时间/作者/版权/GPS 经纬度海拔/tag 700 XMP；
//! - 正确识别 ComfyUI WebP EXIF 将 `"Prompt:{...}"` / `"Workflow:{...}"` 写入
//!   `Make` (0x010F)、`Model` (0x0110) 或 `ImageDescription` (0x010E) 的惯例，
//!   并将其路由至 AI `text_chunks` 而绝不污染相机 `make`/`model` 或版权溯源。

use std::borrow::Cow;
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};

use crate::db::exif_meta::AssetExifMetadata;

const MAX_IFD_ENTRIES: usize = 256;
const MAX_EXIF_TEXT_BYTES: usize = 4 * 1024 * 1024;
const MAX_SEEK_TIFF_READ_BYTES: usize = 2 * 1024 * 1024;
const SEEK_TIFF_WINDOW_BYTES: usize = 64 * 1024;

/// TIFF/EXIF 解析结果（结构化相机 EXIF + 嵌入式 AI 文本/XMP 片段）。
#[derive(Debug, Default, Clone)]
pub struct ParsedTiffExif {
    pub exif: AssetExifMetadata,
    pub text_chunks: Vec<(String, String)>,
    pub xmp_xml: Vec<String>,
    pub exif_texts: Vec<String>,
    pub has_camera_make: bool,
}

/// 解析 TIFF / EXIF 字节块（允许可选 `"Exif\0\0"` 前缀）。
pub fn parse_tiff_exif(raw: &[u8]) -> Option<ParsedTiffExif> {
    let tiff = raw.strip_prefix(b"Exif\0\0").unwrap_or(raw);
    if tiff.len() < 8 {
        return None;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let mut reader = TiffReader { src: SliceTiffSource(tiff), le };
    if reader.rd16(2) != Some(42) {
        return None;
    }
    let ifd0 = u64::from(reader.rd32(4)?);
    parse_tiff_exif_with_reader(&mut reader, ifd0)
}

/// 按需定位解析大型 TIFF 文件（支持 IFD0 / Exif SubIFD / GPS SubIFD / XMP 位于文件尾部超出前 2 MB 的布局，总读取量严格受 2 MB 上限约束）。
pub fn parse_tiff_exif_seek<R: Read + Seek>(reader: &mut R) -> Option<ParsedTiffExif> {
    let file_len = reader.seek(SeekFrom::End(0)).ok()?;
    if file_len < 8 {
        return None;
    }
    reader.seek(SeekFrom::Start(0)).ok()?;
    let mut head = [0u8; 8];
    reader.read_exact(&mut head).ok()?;
    let le = match &head[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let magic = if le {
        u16::from_le_bytes([head[2], head[3]])
    } else {
        u16::from_be_bytes([head[2], head[3]])
    };
    if magic != 42 {
        return None;
    }
    let ifd0 = u64::from(if le {
        u32::from_le_bytes([head[4], head[5], head[6], head[7]])
    } else {
        u32::from_be_bytes([head[4], head[5], head[6], head[7]])
    });
    let mut tiff_reader = TiffReader {
        src: SeekTiffSource {
            reader,
            file_len,
            remaining_budget: MAX_SEEK_TIFF_READ_BYTES,
            win_start: 0,
            win: Vec::new(),
        },
        le,
    };
    parse_tiff_exif_with_reader(&mut tiff_reader, ifd0)
}

fn parse_tiff_exif_with_reader<S: TiffSource>(
    reader: &mut TiffReader<S>,
    ifd0: u64,
) -> Option<ParsedTiffExif> {
    let le = reader.le;
    let mut parsed = ParsedTiffExif::default();
    let mut visited = HashSet::new();
    let mut exif_sub_ifds = Vec::new();
    let mut gps_sub_ifds = Vec::new();
    let mut fallback_datetime = String::new();
    let mut offset_time_orig = String::new();
    let mut gps_lat_ref = String::new();
    let mut gps_lon_ref = String::new();
    let mut gps_alt_ref: u8 = 0;

    let mut parse_ifd = |ifd_off: u64, is_gps: bool, out_exif_subs: &mut Vec<u64>, out_gps_subs: &mut Vec<u64>| {
        if ifd_off == 0 || !visited.insert((ifd_off, is_gps)) {
            return;
        }
        let Some(cnt) = reader.rd16(ifd_off).map(|v| v as usize) else {
            return;
        };
        for i in 0..cnt.min(MAX_IFD_ENTRIES) {
            let entry = ifd_off.saturating_add(2).saturating_add((i * 12) as u64);
            let (Some(tag), Some(dtype), Some(count), Some(val_off)) = (
                reader.rd16(entry),
                reader.rd16(entry + 2),
                reader.rd32(entry + 4),
                reader.rd32(entry + 8),
            ) else {
                break;
            };

            if is_gps {
                handle_gps_tag(
                    reader,
                    entry,
                    tag,
                    dtype,
                    count,
                    val_off,
                    &mut parsed.exif,
                    &mut gps_lat_ref,
                    &mut gps_lon_ref,
                    &mut gps_alt_ref,
                );
                continue;
            }

            match tag {
                0x8769 => {
                    if let Some(off) = read_single_u32(reader, entry, dtype, count, val_off) {
                        out_exif_subs.push(u64::from(off));
                    }
                }
                0x8825 => {
                    if let Some(off) = read_single_u32(reader, entry, dtype, count, val_off) {
                        out_gps_subs.push(u64::from(off));
                    }
                }
                0x02BC => {
                    // XMP packet (tag 700)
                    if let Some(bytes) = reader.value_bytes(entry, dtype, count, val_off) {
                        let xml = String::from_utf8_lossy(&bytes).trim_matches('\0').trim().to_string();
                        if !xml.is_empty() {
                            parsed.xmp_xml.push(xml);
                        }
                    }
                }
                0x010E..=0x0110 => {
                    if let Some(text) = read_ascii(reader, entry, dtype, count, val_off) {
                        if let Some(rest) = strip_prefix_ci(&text, "Prompt:") {
                            let val = rest.trim();
                            if !val.is_empty() {
                                parsed.text_chunks.push(("prompt".into(), val.to_string()));
                            }
                        } else if let Some(rest) = strip_prefix_ci(&text, "Workflow:") {
                            let val = rest.trim();
                            if !val.is_empty() {
                                parsed.text_chunks.push(("workflow".into(), val.to_string()));
                            }
                        } else {
                            match tag {
                                0x010E => parsed.exif_texts.push(text),
                                0x010F => {
                                    if !is_ai_vendor_str(&text) {
                                        parsed.has_camera_make = true;
                                        parsed.exif.make = text.clone();
                                    }
                                    parsed.exif_texts.push(format!("EXIF_MAKE:{text}"));
                                }
                                0x0110 => {
                                    if !is_ai_vendor_str(&text) {
                                        parsed.exif.model = text.clone();
                                    }
                                    parsed.exif_texts.push(text);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                0x0112 => {
                    if let Some(v) = read_single_u32(reader, entry, dtype, count, val_off) {
                        if (1..=8).contains(&v) {
                            parsed.exif.orientation = Some(v as i64);
                        }
                    }
                }
                0x0131 => {
                    if let Some(s) = read_ascii(reader, entry, dtype, count, val_off) {
                        parsed.exif.software = s.clone();
                        parsed.exif_texts.push(format!("EXIF_SOFTWARE:{s}"));
                    }
                }
                0x0132 => {
                    if fallback_datetime.is_empty() {
                        if let Some(s) = read_ascii(reader, entry, dtype, count, val_off) {
                            fallback_datetime = normalize_exif_datetime(&s);
                        }
                    }
                }
                0x013B => {
                    if let Some(s) = read_ascii(reader, entry, dtype, count, val_off) {
                        parsed.exif.artist = s;
                    }
                }
                0x8298 => {
                    if let Some(s) = read_ascii(reader, entry, dtype, count, val_off) {
                        parsed.exif.copyright = s;
                    }
                }
                0x829A => {
                    if let Some(sec) = read_urational(reader, entry, dtype, count, val_off)
                        .filter(|&v| v > 0.0 && v.is_finite())
                    {
                        parsed.exif.exposure_time_s = Some(sec);
                        parsed.exif.exposure_label = format_exposure_label(sec);
                    }
                }
                0x9201 => {
                    // ShutterSpeedValue APEX: t = 2^(-APEX)
                    if parsed.exif.exposure_time_s.is_none() {
                        if let Some(apex) = read_srational(reader, entry, dtype, count, val_off) {
                            let sec = 2.0_f64.powf(-apex);
                            if sec > 0.0 && sec.is_finite() && sec < 3600.0 {
                                parsed.exif.exposure_time_s = Some(sec);
                                parsed.exif.exposure_label = format_exposure_label(sec);
                            }
                        }
                    }
                }
                0x829D => {
                    if let Some(f) = read_urational(reader, entry, dtype, count, val_off)
                        .filter(|&v| v > 0.0 && v.is_finite())
                    {
                        parsed.exif.f_number = Some(round_2(f));
                    }
                }
                0x9202 => {
                    // ApertureValue APEX: N = 2^(APEX / 2)
                    if parsed.exif.f_number.is_none() {
                        if let Some(apex) = read_urational(reader, entry, dtype, count, val_off) {
                            let f = 2.0_f64.powf(apex * 0.5);
                            if f > 0.0 && f.is_finite() && f < 256.0 {
                                parsed.exif.f_number = Some(round_2(f));
                            }
                        }
                    }
                }
                0x8827 | 0x8832 | 0x8833 => {
                    if parsed.exif.iso.is_none() || tag == 0x8827 {
                        if let Some(iso) = read_single_u32(reader, entry, dtype, count, val_off) {
                            if iso > 0 && iso < 10_000_000 {
                                parsed.exif.iso = Some(i64::from(iso));
                            }
                        }
                    }
                }
                0x9003 => {
                    if let Some(s) = read_ascii(reader, entry, dtype, count, val_off) {
                        let norm = normalize_exif_datetime(&s);
                        if !norm.is_empty() {
                            parsed.exif.date_time_original = norm;
                        }
                    }
                }
                0x9011 => {
                    if let Some(s) = read_ascii(reader, entry, dtype, count, val_off) {
                        offset_time_orig = s;
                    }
                }
                0x9204 => {
                    if let Some(ev) = read_srational(reader, entry, dtype, count, val_off)
                        .filter(|v| v.is_finite() && v.abs() <= 20.0)
                    {
                        parsed.exif.exposure_bias_ev = Some(round_2(ev));
                    }
                }
                0x920A => {
                    if let Some(fl) = read_urational(reader, entry, dtype, count, val_off)
                        .filter(|&v| v > 0.0 && v.is_finite() && v < 10_000.0)
                    {
                        parsed.exif.focal_length_mm = Some(round_1(fl));
                    }
                }
                0xA405 => {
                    if let Some(fl35) = read_single_u32(reader, entry, dtype, count, val_off) {
                        if fl35 > 0 && fl35 < 10_000 {
                            parsed.exif.focal_length_35mm = Some(i64::from(fl35));
                        }
                    }
                }
                0xA433 => {
                    if let Some(s) = read_ascii(reader, entry, dtype, count, val_off) {
                        parsed.exif.lens_make = s;
                    }
                }
                0xA434 => {
                    if let Some(s) = read_ascii(reader, entry, dtype, count, val_off) {
                        parsed.exif.lens_model = s;
                    }
                }
                0x8822 => {
                    if let Some(v) = read_single_u32(reader, entry, dtype, count, val_off) {
                        parsed.exif.exposure_program = map_exposure_program(v as u16).to_string();
                    }
                }
                0x9207 => {
                    if let Some(v) = read_single_u32(reader, entry, dtype, count, val_off) {
                        parsed.exif.metering_mode = map_metering_mode(v as u16).to_string();
                    }
                }
                0x9209 => {
                    if let Some(v) = read_single_u32(reader, entry, dtype, count, val_off) {
                        parsed.exif.flash = map_flash(v as u16).to_string();
                    }
                }
                0xA403 => {
                    if let Some(v) = read_single_u32(reader, entry, dtype, count, val_off) {
                        parsed.exif.white_balance = map_white_balance(v as u16).to_string();
                    }
                }
                0xA001 => {
                    if let Some(v) = read_single_u32(reader, entry, dtype, count, val_off) {
                        parsed.exif.color_space = map_color_space(v as u16).to_string();
                    }
                }
                0x9286 => {
                    if let Some(bytes) = reader.value_bytes(entry, dtype, count, val_off) {
                        let s = decode_exif_user_comment(&bytes, le);
                        if !s.is_empty() {
                            parsed.exif_texts.push(s);
                        }
                    }
                }
                0x9C9C => {
                    if let Some(bytes) = reader.value_bytes(entry, dtype, count, val_off) {
                        let s = decode_utf16_le(&bytes);
                        if !s.is_empty() {
                            parsed.exif_texts.push(s);
                        }
                    }
                }
                _ => {}
            }
        }
    };

    parse_ifd(ifd0, false, &mut exif_sub_ifds, &mut gps_sub_ifds);
    let mut dummy_exif = Vec::new();
    let mut dummy_gps = Vec::new();
    for sub in exif_sub_ifds {
        parse_ifd(sub, false, &mut dummy_exif, &mut dummy_gps);
    }
    for gps in gps_sub_ifds {
        parse_ifd(gps, true, &mut dummy_exif, &mut dummy_gps);
    }

    if parsed.exif.date_time_original.is_empty() && !fallback_datetime.is_empty() {
        parsed.exif.date_time_original = fallback_datetime;
    }
    if !parsed.exif.date_time_original.is_empty()
        && !offset_time_orig.is_empty()
        && !parsed.exif.date_time_original.contains('+')
        && !parsed
            .exif
            .date_time_original
            .as_bytes()
            .get(19..)
            .is_some_and(|tail| tail.contains(&b'-'))
    {
        parsed.exif.date_time_original.push_str(offset_time_orig.trim());
    }

    // 应用 GPS 南/西半球与海拔符号
    if let Some(lat) = parsed.exif.gps_lat {
        if gps_lat_ref.eq_ignore_ascii_case("S") && lat > 0.0 {
            parsed.exif.gps_lat = Some(-lat);
        }
    }
    if let Some(lon) = parsed.exif.gps_lon {
        if gps_lon_ref.eq_ignore_ascii_case("W") && lon > 0.0 {
            parsed.exif.gps_lon = Some(-lon);
        }
    }
    if let Some(alt) = parsed.exif.gps_alt {
        if gps_alt_ref == 1 && alt > 0.0 {
            parsed.exif.gps_alt = Some(-alt);
        }
    }

    Some(parsed)
}

#[allow(clippy::too_many_arguments)]
fn handle_gps_tag<S: TiffSource>(
    reader: &mut TiffReader<S>,
    entry: u64,
    tag: u16,
    dtype: u16,
    count: u32,
    val_off: u32,
    exif: &mut AssetExifMetadata,
    lat_ref: &mut String,
    lon_ref: &mut String,
    alt_ref: &mut u8,
) {
    match tag {
        0x0001 => {
            if let Some(s) = read_ascii(reader, entry, dtype, count, val_off) {
                *lat_ref = s;
            }
        }
        0x0002 => {
            if let Some(deg) = read_gps_dms(reader, entry, dtype, count, val_off) {
                if (0.0..=90.0).contains(&deg) {
                    exif.gps_lat = Some(round_6(deg));
                }
            }
        }
        0x0003 => {
            if let Some(s) = read_ascii(reader, entry, dtype, count, val_off) {
                *lon_ref = s;
            }
        }
        0x0004 => {
            if let Some(deg) = read_gps_dms(reader, entry, dtype, count, val_off) {
                if (0.0..=180.0).contains(&deg) {
                    exif.gps_lon = Some(round_6(deg));
                }
            }
        }
        0x0005 => {
            if let Some(bytes) = reader.value_bytes(entry, dtype, count, val_off) {
                if let Some(&b) = bytes.first() {
                    *alt_ref = b;
                }
            }
        }
        0x0006 => {
            if let Some(alt) = read_urational(reader, entry, dtype, count, val_off)
                .filter(|v| v.is_finite() && *v < 100_000.0)
            {
                exif.gps_alt = Some(round_1(alt));
            }
        }
        _ => {}
    }
}

/// 合并两份 `AssetExifMetadata`（仅填补目标中为空/None 的字段，不覆盖已有更优值）。
pub fn merge_exif_into(dst: &mut AssetExifMetadata, src: &AssetExifMetadata) {
    macro_rules! fill_str {
        ($field:ident) => {
            if dst.$field.is_empty() && !src.$field.is_empty() {
                dst.$field = src.$field.clone();
            }
        };
    }
    macro_rules! fill_opt {
        ($field:ident) => {
            if dst.$field.is_none() && src.$field.is_some() {
                dst.$field = src.$field;
            }
        };
    }
    fill_str!(make);
    fill_str!(model);
    fill_str!(lens_make);
    fill_str!(lens_model);
    fill_str!(software);
    fill_str!(date_time_original);
    fill_opt!(exposure_time_s);
    fill_str!(exposure_label);
    fill_opt!(f_number);
    fill_opt!(iso);
    fill_opt!(focal_length_mm);
    fill_opt!(focal_length_35mm);
    fill_opt!(exposure_bias_ev);
    fill_str!(metering_mode);
    fill_str!(exposure_program);
    fill_str!(white_balance);
    fill_str!(flash);
    fill_str!(color_space);
    fill_opt!(orientation);
    fill_str!(artist);
    fill_str!(copyright);
    fill_opt!(gps_lat);
    fill_opt!(gps_lon);
    fill_opt!(gps_alt);
}

/// 将曝光秒数格式化为可读快门标签（如 `1/1000s`、`1/60s`、`0.5s`、`2s`）。
pub fn format_exposure_label(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return String::new();
    }
    if secs < 0.3 {
        let denom = (1.0 / secs).round().max(1.0) as i64;
        format!("1/{denom}s")
    } else if (secs - secs.round()).abs() < 0.05 {
        format!("{}s", secs.round() as i64)
    } else {
        format!("{:.1}s", secs)
    }
}

/// 将 `YYYY:MM:DD HH:MM:SS` 规范为 `YYYY-MM-DD HH:MM:SS`。
pub fn normalize_exif_datetime(raw: &str) -> String {
    let t = raw.trim_matches('\0').trim();
    if t.len() >= 19 && t.as_bytes()[4] == b':' && t.as_bytes()[7] == b':' {
        let mut bytes = t.as_bytes().to_vec();
        bytes[4] = b'-';
        bytes[7] = b'-';
        if let Ok(s) = String::from_utf8(bytes) {
            return s;
        }
    }
    t.to_string()
}

pub fn map_exposure_program(v: u16) -> &'static str {
    match v {
        1 => "手动 (M)",
        2 => "程序自动 (P)",
        3 => "光圈优先 (A/Av)",
        4 => "快门优先 (S/Tv)",
        5 => "创意模式",
        6 => "运动模式",
        7 => "人像模式",
        8 => "风景模式",
        _ => "",
    }
}

pub fn map_metering_mode(v: u16) -> &'static str {
    match v {
        1 => "平均测光",
        2 => "中央重点",
        3 => "点测光",
        4 => "多点测光",
        5 => "评价/矩阵",
        6 => "局部测光",
        _ => "",
    }
}

pub fn map_white_balance(v: u16) -> &'static str {
    match v {
        0 => "自动白平衡",
        1 => "手动白平衡",
        _ => "",
    }
}

pub fn map_flash(v: u16) -> &'static str {
    if v & 0x01 != 0 {
        "闪光灯开启"
    } else if v == 0 || v == 16 || v == 24 || v == 32 {
        "闪光灯关闭"
    } else {
        ""
    }
}

pub fn map_color_space(v: u16) -> &'static str {
    match v {
        1 => "sRGB",
        2 => "Adobe RGB",
        0xFFFF => "未校准",
        _ => "",
    }
}

pub fn dms_to_decimal(d: f64, m: f64, s: f64) -> Option<f64> {
    if !d.is_finite() || !m.is_finite() || !s.is_finite() {
        return None;
    }
    Some(round_6(d + m / 60.0 + s / 3600.0))
}

trait TiffSource {
    fn read_slice(&mut self, off: u64, len: usize) -> Option<Cow<'_, [u8]>>;
}

struct SliceTiffSource<'a>(&'a [u8]);

impl TiffSource for SliceTiffSource<'_> {
    fn read_slice(&mut self, off: u64, len: usize) -> Option<Cow<'_, [u8]>> {
        let start = usize::try_from(off).ok()?;
        let end = start.checked_add(len)?;
        self.0.get(start..end).map(Cow::Borrowed)
    }
}

struct SeekTiffSource<'a, R: Read + Seek> {
    reader: &'a mut R,
    file_len: u64,
    remaining_budget: usize,
    win_start: u64,
    win: Vec<u8>,
}

impl<R: Read + Seek> TiffSource for SeekTiffSource<'_, R> {
    fn read_slice(&mut self, off: u64, len: usize) -> Option<Cow<'_, [u8]>> {
        if len == 0 {
            return Some(Cow::Borrowed(&[]));
        }
        if len > MAX_EXIF_TEXT_BYTES {
            return None;
        }
        let end = off.checked_add(len as u64)?;
        if end > self.file_len {
            return None;
        }
        if !self.win.is_empty()
            && off >= self.win_start
            && end <= self.win_start.saturating_add(self.win.len() as u64)
        {
            let rel = (off - self.win_start) as usize;
            return Some(Cow::Borrowed(&self.win[rel..rel + len]));
        }
        if len > self.remaining_budget {
            return None;
        }
        if len <= SEEK_TIFF_WINDOW_BYTES {
            let avail = (self.file_len - off).min(SEEK_TIFF_WINDOW_BYTES as u64) as usize;
            let to_read = avail.min(self.remaining_budget).max(len);
            self.reader.seek(SeekFrom::Start(off)).ok()?;
            self.win.resize(to_read, 0);
            self.reader.read_exact(&mut self.win).ok()?;
            self.win_start = off;
            self.remaining_budget -= to_read;
            return Some(Cow::Borrowed(&self.win[..len]));
        }
        self.reader.seek(SeekFrom::Start(off)).ok()?;
        let mut buf = vec![0u8; len];
        self.reader.read_exact(&mut buf).ok()?;
        self.remaining_budget -= len;
        Some(Cow::Owned(buf))
    }
}

struct TiffReader<S> {
    src: S,
    le: bool,
}

impl<S: TiffSource> TiffReader<S> {
    fn rd8(&mut self, off: u64) -> Option<u8> {
        let s = self.src.read_slice(off, 1)?;
        Some(s[0])
    }

    fn rd16(&mut self, off: u64) -> Option<u16> {
        let s = self.src.read_slice(off, 2)?;
        Some(if self.le { u16::from_le_bytes([s[0], s[1]]) } else { u16::from_be_bytes([s[0], s[1]]) })
    }

    fn rd32(&mut self, off: u64) -> Option<u32> {
        let s = self.src.read_slice(off, 4)?;
        Some(if self.le {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    }

    fn rdi32(&mut self, off: u64) -> Option<i32> {
        let s = self.src.read_slice(off, 4)?;
        Some(if self.le {
            i32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            i32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    }

    fn value_bytes(&mut self, entry: u64, dtype: u16, count: u32, val_off: u32) -> Option<Cow<'_, [u8]>> {
        let unit = match dtype {
            1 | 2 | 6 | 7 => 1usize,
            3 | 8 => 2usize,
            4 | 9 | 11 => 4usize,
            5 | 10 | 12 => 8usize,
            _ => return None,
        };
        let byte_len = (count as usize).checked_mul(unit)?;
        if byte_len == 0 || byte_len > MAX_EXIF_TEXT_BYTES {
            return None;
        }
        if byte_len <= 4 {
            self.src.read_slice(entry.checked_add(8)?, byte_len)
        } else {
            self.src.read_slice(u64::from(val_off), byte_len)
        }
    }
}

fn read_single_u32<S: TiffSource>(
    r: &mut TiffReader<S>,
    entry: u64,
    dtype: u16,
    count: u32,
    val_off: u32,
) -> Option<u32> {
    if count == 0 {
        return None;
    }
    match dtype {
        1 => {
            if count <= 4 {
                r.rd8(entry.checked_add(8)?).map(u32::from)
            } else {
                r.rd8(u64::from(val_off)).map(u32::from)
            }
        }
        3 => {
            if count <= 2 {
                r.rd16(entry.checked_add(8)?).map(u32::from)
            } else {
                r.rd16(u64::from(val_off)).map(u32::from)
            }
        }
        4 => {
            if count == 1 {
                r.rd32(entry.checked_add(8)?)
            } else {
                r.rd32(u64::from(val_off))
            }
        }
        _ => None,
    }
}

fn read_ascii<S: TiffSource>(
    r: &mut TiffReader<S>,
    entry: u64,
    dtype: u16,
    count: u32,
    val_off: u32,
) -> Option<String> {
    if !matches!(dtype, 1 | 2 | 7) {
        return None;
    }
    let bytes = r.value_bytes(entry, dtype, count, val_off)?;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let s = String::from_utf8_lossy(&bytes[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn read_urational<S: TiffSource>(
    r: &mut TiffReader<S>,
    _entry: u64,
    dtype: u16,
    count: u32,
    val_off: u32,
) -> Option<f64> {
    if dtype != 5 || count == 0 {
        return None;
    }
    let off = u64::from(val_off);
    let n = r.rd32(off)? as f64;
    let d = r.rd32(off.checked_add(4)?)? as f64;
    if d == 0.0 {
        return None;
    }
    Some(n / d)
}

fn read_srational<S: TiffSource>(
    r: &mut TiffReader<S>,
    entry: u64,
    dtype: u16,
    count: u32,
    val_off: u32,
) -> Option<f64> {
    if count == 0 {
        return None;
    }
    if dtype == 5 {
        return read_urational(r, entry, dtype, count, val_off);
    }
    if dtype != 10 {
        return None;
    }
    let off = u64::from(val_off);
    let n = r.rdi32(off)? as f64;
    let d = r.rdi32(off.checked_add(4)?)? as f64;
    if d == 0.0 {
        return None;
    }
    Some(n / d)
}

fn read_gps_dms<S: TiffSource>(
    r: &mut TiffReader<S>,
    _entry: u64,
    dtype: u16,
    count: u32,
    val_off: u32,
) -> Option<f64> {
    if dtype != 5 || count < 3 {
        return None;
    }
    let off = u64::from(val_off);
    let mut vals = [0.0f64; 3];
    for (i, slot) in vals.iter_mut().enumerate() {
        let p = off.checked_add((i * 8) as u64)?;
        let n = r.rd32(p)? as f64;
        let d = r.rd32(p.checked_add(4)?)? as f64;
        if d == 0.0 {
            return None;
        }
        *slot = n / d;
    }
    dms_to_decimal(vals[0], vals[1], vals[2])
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn is_ai_vendor_str(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.contains("comfy")
        || l.contains("midjourney")
        || l.contains("stable diffusion")
        || l.contains("automatic1111")
        || l.contains("novelai")
        || l.contains("swarmui")
        || l.contains("fooocus")
        || l.contains("invokeai")
        || l.contains("jimeng")
        || l.contains("keling")
}

fn decode_exif_user_comment(bytes: &[u8], default_le: bool) -> String {
    if bytes.len() >= 8 {
        match &bytes[0..8] {
            b"UNICODE\0" => {
                let payload = &bytes[8..];
                if payload.starts_with(&[0xFE, 0xFF]) {
                    return decode_utf16_be(&payload[2..]);
                }
                if payload.starts_with(&[0xFF, 0xFE]) {
                    return decode_utf16_le(&payload[2..]);
                }
                let be_zeros = payload.iter().step_by(2).take(32).filter(|&&b| b == 0).count();
                let le_zeros = payload.iter().skip(1).step_by(2).take(32).filter(|&&b| b == 0).count();
                let use_be = if be_zeros != le_zeros { be_zeros > le_zeros } else { !default_le };
                return if use_be { decode_utf16_be(payload) } else { decode_utf16_le(payload) };
            }
            b"ASCII\0\0\0" => {
                return String::from_utf8_lossy(&bytes[8..]).trim_matches('\0').trim().to_string();
            }
            _ => {}
        }
    }
    String::from_utf8_lossy(bytes).trim_matches('\0').trim().to_string()
}

fn decode_utf16_be(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units).trim_matches('\0').trim().to_string()
}

fn decode_utf16_le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units).trim_matches('\0').trim().to_string()
}

pub(crate) fn round_1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

pub(crate) fn round_2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

pub(crate) fn round_6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_multibyte_utf8_exif_datetime_never_panics() {
        // 构造含多字节 UTF-8 DateTimeOriginal（前 18 字节 ASCII + 3 字节中文字符 '秒'，字节索引 19 落在 UTF-8 续字节上）
        let dt_bytes = "2024-05-10 12:30:0秒\0".as_bytes();
        assert!(!std::str::from_utf8(&dt_bytes[..dt_bytes.len() - 1])
            .unwrap()
            .is_char_boundary(19));
        let off_bytes = b"+08:00\0";

        let mut tiff = Vec::new();
        // TIFF LE header -> IFD0 at 8
        tiff.extend_from_slice(&[0x49, 0x49, 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00]);
        // IFD0: 2 entries (DateTimeOriginal 0x9003 + OffsetTimeOriginal 0x9011)
        let data_start: u32 = 8 + 2 + 2 * 12 + 4;
        let off_start: u32 = data_start + dt_bytes.len() as u32;
        tiff.extend_from_slice(&2u16.to_le_bytes());
        // Entry 1: 0x9003 ASCII
        tiff.extend_from_slice(&0x9003u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(dt_bytes.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&data_start.to_le_bytes());
        // Entry 2: 0x9011 ASCII
        tiff.extend_from_slice(&0x9011u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(off_bytes.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&off_start.to_le_bytes());
        // Next IFD = 0
        tiff.extend_from_slice(&0u32.to_le_bytes());
        tiff.extend_from_slice(dt_bytes);
        tiff.extend_from_slice(off_bytes);

        let parsed = parse_tiff_exif(&tiff).expect("多字节 UTF-8 EXIF 日期不应 panic");
        assert!(parsed.exif.date_time_original.ends_with("+08:00"));
    }
}
