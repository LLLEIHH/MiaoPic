//! 内置相机 EXIF 元数据存储（Schema v16）。

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::MiaoResult;

use super::migrate::now_ms;

/// 单个素材的结构化相机 EXIF 参数。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetExifMetadata {
    pub asset_id: String,
    pub make: String,
    pub model: String,
    pub lens_make: String,
    pub lens_model: String,
    pub software: String,
    pub date_time_original: String,
    pub exposure_time_s: Option<f64>,
    pub exposure_label: String,
    pub f_number: Option<f64>,
    pub iso: Option<i64>,
    pub focal_length_mm: Option<f64>,
    pub focal_length_35mm: Option<i64>,
    pub exposure_bias_ev: Option<f64>,
    pub metering_mode: String,
    pub exposure_program: String,
    pub white_balance: String,
    pub flash: String,
    pub color_space: String,
    pub orientation: Option<i64>,
    pub artist: String,
    pub copyright: String,
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
    pub gps_alt: Option<f64>,
    pub raw_exif_json: String,
    pub parsed_hash: String,
    #[serde(default)]
    pub parser_version: i64,
    pub updated_at: i64,
}

impl AssetExifMetadata {
    /// 是否包含有意义的拍摄/作者/版权/GPS EXIF 信息。
    pub fn has_meaningful_data(&self) -> bool {
        !self.make.is_empty()
            || !self.model.is_empty()
            || !self.lens_model.is_empty()
            || !self.software.is_empty()
            || !self.date_time_original.is_empty()
            || self.exposure_time_s.is_some()
            || self.f_number.is_some()
            || self.iso.is_some()
            || self.focal_length_mm.is_some()
            || self.focal_length_35mm.is_some()
            || self.exposure_bias_ev.is_some()
            || !self.metering_mode.is_empty()
            || !self.exposure_program.is_empty()
            || !self.white_balance.is_empty()
            || !self.flash.is_empty()
            || !self.artist.is_empty()
            || !self.copyright.is_empty()
            || self.gps_lat.is_some()
            || self.gps_lon.is_some()
    }
}

/// 幂等写入或更新 `asset_exif_metadata`。
pub fn upsert_exif_metadata(conn: &Connection, meta: &AssetExifMetadata) -> MiaoResult<()> {
    let ts = if meta.updated_at > 0 { meta.updated_at } else { now_ms() };
    conn.prepare_cached(
        "INSERT INTO asset_exif_metadata
         (asset_id, make, model, lens_make, lens_model, software, date_time_original,
          exposure_time_s, exposure_label, f_number, iso, focal_length_mm, focal_length_35mm,
          exposure_bias_ev, metering_mode, exposure_program, white_balance, flash,
          color_space, orientation, artist, copyright, gps_lat, gps_lon, gps_alt,
          raw_exif_json, parsed_hash, parser_version, updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29)
         ON CONFLICT(asset_id) DO UPDATE SET
           make               = excluded.make,
           model              = excluded.model,
           lens_make          = excluded.lens_make,
           lens_model         = excluded.lens_model,
           software           = excluded.software,
           date_time_original = excluded.date_time_original,
           exposure_time_s    = excluded.exposure_time_s,
           exposure_label     = excluded.exposure_label,
           f_number           = excluded.f_number,
           iso                = excluded.iso,
           focal_length_mm    = excluded.focal_length_mm,
           focal_length_35mm  = excluded.focal_length_35mm,
           exposure_bias_ev   = excluded.exposure_bias_ev,
           metering_mode      = excluded.metering_mode,
           exposure_program   = excluded.exposure_program,
           white_balance      = excluded.white_balance,
           flash              = excluded.flash,
           color_space        = excluded.color_space,
           orientation        = excluded.orientation,
           artist             = excluded.artist,
           copyright          = excluded.copyright,
           gps_lat            = excluded.gps_lat,
           gps_lon            = excluded.gps_lon,
           gps_alt            = excluded.gps_alt,
           raw_exif_json      = excluded.raw_exif_json,
           parsed_hash        = excluded.parsed_hash,
           parser_version     = excluded.parser_version,
           updated_at         = excluded.updated_at",
    )?
    .execute(params![
        meta.asset_id,
        meta.make,
        meta.model,
        meta.lens_make,
        meta.lens_model,
        meta.software,
        meta.date_time_original,
        meta.exposure_time_s,
        meta.exposure_label,
        meta.f_number,
        meta.iso,
        meta.focal_length_mm,
        meta.focal_length_35mm,
        meta.exposure_bias_ev,
        meta.metering_mode,
        meta.exposure_program,
        meta.white_balance,
        meta.flash,
        meta.color_space,
        meta.orientation,
        meta.artist,
        meta.copyright,
        meta.gps_lat,
        meta.gps_lon,
        meta.gps_alt,
        meta.raw_exif_json,
        meta.parsed_hash,
        meta.parser_version,
        ts,
    ])?;
    Ok(())
}

/// 读取单个素材的结构化 EXIF 元数据。
pub fn get_exif_metadata(conn: &Connection, asset_id: &str) -> MiaoResult<Option<AssetExifMetadata>> {
    conn.prepare_cached(
        "SELECT asset_id, make, model, lens_make, lens_model, software, date_time_original,
                exposure_time_s, exposure_label, f_number, iso, focal_length_mm, focal_length_35mm,
                exposure_bias_ev, metering_mode, exposure_program, white_balance, flash,
                color_space, orientation, artist, copyright, gps_lat, gps_lon, gps_alt,
                raw_exif_json, parsed_hash, parser_version, updated_at
         FROM asset_exif_metadata
         WHERE asset_id = ?1",
    )?
    .query_row([asset_id], |r| {
        Ok(AssetExifMetadata {
            asset_id: r.get(0)?,
            make: r.get(1)?,
            model: r.get(2)?,
            lens_make: r.get(3)?,
            lens_model: r.get(4)?,
            software: r.get(5)?,
            date_time_original: r.get(6)?,
            exposure_time_s: r.get(7)?,
            exposure_label: r.get(8)?,
            f_number: r.get(9)?,
            iso: r.get(10)?,
            focal_length_mm: r.get(11)?,
            focal_length_35mm: r.get(12)?,
            exposure_bias_ev: r.get(13)?,
            metering_mode: r.get(14)?,
            exposure_program: r.get(15)?,
            white_balance: r.get(16)?,
            flash: r.get(17)?,
            color_space: r.get(18)?,
            orientation: r.get(19)?,
            artist: r.get(20)?,
            copyright: r.get(21)?,
            gps_lat: r.get(22)?,
            gps_lon: r.get(23)?,
            gps_alt: r.get(24)?,
            raw_exif_json: r.get(25)?,
            parsed_hash: r.get(26)?,
            parser_version: r.get(27)?,
            updated_at: r.get(28)?,
        })
    })
    .optional()
    .map_err(Into::into)
}
