//! 相机 RAW 原片（DNG / CR2 / CR3 / NEF / ARW / RAF / ORF / RW2 / PEF 等）EXIF 解析器。
//!
//! 复用工作区已集成的纯 Rust `rawler`（LGPL-2.1）读取完整 `RawMetadata`（含厂商清洗后的
//! `make` / `model`、镜头数据库匹配结果 `lens` 与 `Exif` / `ExifGPS`）；同时对前 512 KB
//! 尝试直接 TIFF IFD 解析以补充 `rawler` 未暴露的 `XMP` / `UserComment` / `OffsetTimeOriginal` 等字段。

use std::fs::File;
use std::io::Read;
use std::path::Path;

use rawler::decoders::{RawDecodeParams, RawMetadata};
use rawler::formats::tiff::{Rational, SRational};
use rawler::rawsource::RawSource;

use crate::db::exif_meta::AssetExifMetadata;

use super::containers::RawContainerMeta;
use super::exif_tiff::{
    dms_to_decimal, format_exposure_label, map_color_space, map_exposure_program, map_flash,
    map_metering_mode, map_white_balance, normalize_exif_datetime, parse_tiff_exif, round_1,
    round_2,
};

const TIFF_HEAD_PROBE_BYTES: usize = 512 * 1024;

/// 从本地相机 RAW 文件路径提取 EXIF 与嵌入式 XMP/UserComment。
pub fn extract_raw_meta(path: &Path) -> RawContainerMeta {
    let mut out = RawContainerMeta::default();
    if let Ok(rawsource) = RawSource::new(path) {
        if let Ok(dec) = rawler::get_decoder(&rawsource) {
            if let Ok(rm) = dec.raw_metadata(&rawsource, &RawDecodeParams::default()) {
                apply_rawler_metadata(&rm, &mut out);
            }
        }
    }
    if let Ok(f) = File::open(path) {
        let mut head = Vec::with_capacity(64 * 1024);
        if f.take(TIFF_HEAD_PROBE_BYTES as u64).read_to_end(&mut head).is_ok() {
            if let Some(parsed) = parse_tiff_exif(&head) {
                out.merge_tiff_exif(parsed);
            }
        }
    }
    out
}

/// 从内存字节提取相机 RAW EXIF 与嵌入式 XMP/UserComment。
pub fn extract_raw_bytes_meta(bytes: &[u8]) -> RawContainerMeta {
    let mut out = RawContainerMeta::default();
    let rawsource = RawSource::new_from_slice(bytes);
    if let Ok(dec) = rawler::get_decoder(&rawsource) {
        if let Ok(rm) = dec.raw_metadata(&rawsource, &RawDecodeParams::default()) {
            apply_rawler_metadata(&rm, &mut out);
        }
    }
    let slice = &bytes[..bytes.len().min(TIFF_HEAD_PROBE_BYTES)];
    if let Some(parsed) = parse_tiff_exif(slice) {
        out.merge_tiff_exif(parsed);
    }
    out
}

fn rational_to_f64(r: Rational) -> Option<f64> {
    if r.d == 0 {
        None
    } else {
        Some(f64::from(r.n) / f64::from(r.d))
    }
}

fn srational_to_f64(r: SRational) -> Option<f64> {
    if r.d == 0 {
        None
    } else {
        Some(f64::from(r.n) / f64::from(r.d))
    }
}

fn apply_rawler_metadata(rm: &RawMetadata, out: &mut RawContainerMeta) {
    let e = &rm.exif;
    let mut meta = AssetExifMetadata {
        make: rm.make.trim().to_string(),
        model: rm.model.trim().to_string(),
        ..Default::default()
    };
    if let Some(lens) = &rm.lens {
        meta.lens_make = lens.lens_make.trim().to_string();
        meta.lens_model = lens.lens_model.trim().to_string();
    }
    if meta.lens_make.is_empty() {
        if let Some(lm) = &e.lens_make {
            meta.lens_make = lm.trim().to_string();
        }
    }
    if meta.lens_model.is_empty() {
        if let Some(lm) = &e.lens_model {
            meta.lens_model = lm.trim().to_string();
        }
    }
    if let Some(a) = &e.artist {
        meta.artist = a.trim().to_string();
    }
    if let Some(c) = &e.copyright {
        meta.copyright = c.trim().to_string();
    }
    if let Some(ori) = e.orientation {
        meta.orientation = Some(i64::from(ori));
    }

    if let Some(et) = e.exposure_time.and_then(rational_to_f64).filter(|&v| v > 0.0 && v.is_finite()) {
        meta.exposure_time_s = Some(et);
        meta.exposure_label = format_exposure_label(et);
    } else if let Some(apex) = e.shutter_speed_value.and_then(srational_to_f64) {
        let sec = 2.0_f64.powf(-apex);
        if sec > 0.0 && sec.is_finite() && sec < 3600.0 {
            meta.exposure_time_s = Some(sec);
            meta.exposure_label = format_exposure_label(sec);
        }
    }

    if let Some(fnv) = e.fnumber.and_then(rational_to_f64).filter(|&v| v > 0.0 && v.is_finite()) {
        meta.f_number = Some(round_2(fnv));
    } else if let Some(apex) = e.aperture_value.and_then(rational_to_f64) {
        let f = 2.0_f64.powf(apex * 0.5);
        if f > 0.0 && f.is_finite() && f < 256.0 {
            meta.f_number = Some(round_2(f));
        }
    }

    if let Some(iso) = e
        .iso_speed_ratings
        .map(u32::from)
        .or(e.recommended_exposure_index)
        .or(e.iso_speed)
    {
        if iso > 0 {
            meta.iso = Some(i64::from(iso));
        }
    }

    if let Some(fl) = e.focal_length.and_then(rational_to_f64).filter(|&v| v > 0.0 && v.is_finite()) {
        meta.focal_length_mm = Some(round_1(fl));
    }
    if let Some(ev) = e.exposure_bias.and_then(srational_to_f64).filter(|v| v.is_finite() && v.abs() <= 20.0) {
        meta.exposure_bias_ev = Some(round_2(ev));
    }

    if let Some(dt) = e
        .date_time_original
        .as_deref()
        .or(e.create_date.as_deref())
        .or(e.modify_date.as_deref())
    {
        meta.date_time_original = normalize_exif_datetime(dt);
        if let Some(off) = e.offset_time_original.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if !meta.date_time_original.contains('+')
                && !meta
                    .date_time_original
                    .as_bytes()
                    .get(19..)
                    .is_some_and(|tail| tail.contains(&b'-'))
            {
                meta.date_time_original.push_str(off);
            }
        }
    }

    if let Some(v) = e.exposure_program {
        meta.exposure_program = map_exposure_program(v).to_string();
    }
    if let Some(v) = e.metering_mode {
        meta.metering_mode = map_metering_mode(v).to_string();
    }
    if let Some(v) = e.white_balance {
        meta.white_balance = map_white_balance(v).to_string();
    }
    if let Some(v) = e.flash {
        meta.flash = map_flash(v).to_string();
    }
    if let Some(v) = e.color_space {
        meta.color_space = map_color_space(v).to_string();
    }

    if let Some(gps) = &e.gps {
        if let Some(dms) = gps.gps_latitude {
            if let (Some(d), Some(m), Some(s)) =
                (rational_to_f64(dms[0]), rational_to_f64(dms[1]), rational_to_f64(dms[2]))
            {
                if let Some(mut deg) = dms_to_decimal(d, m, s) {
                    if gps.gps_latitude_ref.as_deref().is_some_and(|r| r.trim().eq_ignore_ascii_case("S")) {
                        deg = -deg;
                    }
                    meta.gps_lat = Some(deg);
                }
            }
        }
        if let Some(dms) = gps.gps_longitude {
            if let (Some(d), Some(m), Some(s)) =
                (rational_to_f64(dms[0]), rational_to_f64(dms[1]), rational_to_f64(dms[2]))
            {
                if let Some(mut deg) = dms_to_decimal(d, m, s) {
                    if gps.gps_longitude_ref.as_deref().is_some_and(|r| r.trim().eq_ignore_ascii_case("W")) {
                        deg = -deg;
                    }
                    meta.gps_lon = Some(deg);
                }
            }
        }
        if let Some(alt) = gps.gps_altitude.and_then(rational_to_f64).filter(|v| v.is_finite()) {
            let signed = if gps.gps_altitude_ref == Some(1) { -alt } else { alt };
            meta.gps_alt = Some(round_1(signed));
        }
    }

    if let Some(uc) = &e.user_comment {
        let t = uc.trim();
        if !t.is_empty() {
            out.exif_texts.push(t.to_string());
        }
    }
    if !meta.make.is_empty() {
        out.exif_texts.push(format!("EXIF_MAKE:{}", meta.make));
    }
    if meta.has_meaningful_data() {
        out.exif = Some(meta);
    }
}
