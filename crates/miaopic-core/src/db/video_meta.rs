//! 视频媒体元数据表（`asset_video_metadata`，Schema v19）持久化与查询。

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::MiaoResult;
use crate::media::video::VideoProbeInfo;

use super::migrate::now_ms;

/// 单条视频素材的结构化流元信息（详情检查器与灯箱视频播控栏使用）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetVideoMetadata {
    pub asset_id: String,
    pub duration_ms: i64,
    pub fps_num: i32,
    pub fps_den: i32,
    pub fps: f64,
    pub frame_count: i64,
    pub video_codec: String,
    pub audio_codec: String,
    pub audio_channels: i32,
    pub audio_sample_rate: i32,
    pub bitrate_bps: i64,
    pub rotation_deg: i32,
    pub has_audio: bool,
    pub has_alpha: bool,
    pub pix_fmt: String,
    pub color_primaries: String,
    pub color_trc: String,
    pub parsed_hash: String,
    pub updated_at: i64,
}

impl AssetVideoMetadata {
    pub fn from_probe(asset_id: &str, file_hash: &str, p: &VideoProbeInfo) -> Self {
        let fps_num = if p.fps_num > 0 { p.fps_num } else { 30 };
        let fps_den = if p.fps_den > 0 { p.fps_den } else { 1 };
        let fps = f64::from(fps_num) / f64::from(fps_den);
        Self {
            asset_id: asset_id.to_string(),
            duration_ms: p.duration_ms.max(0),
            fps_num,
            fps_den,
            fps,
            frame_count: p.frame_count.max(0),
            video_codec: p.video_codec.clone(),
            audio_codec: p.audio_codec.clone(),
            audio_channels: p.audio_channels.max(0),
            audio_sample_rate: p.audio_sample_rate.max(0),
            bitrate_bps: p.bitrate_bps.max(0),
            rotation_deg: p.rotation_deg,
            has_audio: p.has_audio,
            has_alpha: p.has_alpha,
            pix_fmt: p.pix_fmt.clone(),
            color_primaries: p.color_primaries.clone(),
            color_trc: p.color_trc.clone(),
            parsed_hash: file_hash.to_string(),
            updated_at: now_ms(),
        }
    }

    pub fn has_meaningful_data(&self) -> bool {
        self.duration_ms > 0 || !self.video_codec.is_empty() || self.frame_count > 0
    }
}

/// 幂等写入或更新单条视频元数据，并同步主表 `assets.media_kind` 与 `assets.duration_ms`。
pub fn upsert_video_metadata(conn: &Connection, m: &AssetVideoMetadata) -> MiaoResult<()> {
    let ts = if m.updated_at > 0 { m.updated_at } else { now_ms() };
    conn.prepare_cached(
        "INSERT INTO asset_video_metadata
            (asset_id, duration_ms, fps_num, fps_den, frame_count,
             video_codec, audio_codec, audio_channels, audio_sample_rate,
             bitrate_bps, rotation_deg, has_audio, has_alpha,
             pix_fmt, color_primaries, color_trc, parsed_hash, updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)
         ON CONFLICT(asset_id) DO UPDATE SET
            duration_ms       = excluded.duration_ms,
            fps_num           = excluded.fps_num,
            fps_den           = excluded.fps_den,
            frame_count       = excluded.frame_count,
            video_codec       = excluded.video_codec,
            audio_codec       = excluded.audio_codec,
            audio_channels    = excluded.audio_channels,
            audio_sample_rate = excluded.audio_sample_rate,
            bitrate_bps       = excluded.bitrate_bps,
            rotation_deg      = excluded.rotation_deg,
            has_audio         = excluded.has_audio,
            has_alpha         = excluded.has_alpha,
            pix_fmt           = excluded.pix_fmt,
            color_primaries   = excluded.color_primaries,
            color_trc         = excluded.color_trc,
            parsed_hash       = excluded.parsed_hash,
            updated_at        = excluded.updated_at",
    )?
    .execute(params![
        m.asset_id,
        m.duration_ms,
        m.fps_num,
        m.fps_den,
        m.frame_count,
        m.video_codec,
        m.audio_codec,
        m.audio_channels,
        m.audio_sample_rate,
        m.bitrate_bps,
        m.rotation_deg,
        if m.has_audio { 1i64 } else { 0i64 },
        if m.has_alpha { 1i64 } else { 0i64 },
        m.pix_fmt,
        m.color_primaries,
        m.color_trc,
        m.parsed_hash,
        ts,
    ])?;

    let hdr_type = crate::media::video::infer_video_hdr_type(&m.color_trc);
    let is_hdr = hdr_type != "none";
    let bit_depth = i64::from(crate::media::video::infer_video_bit_depth(&m.pix_fmt, is_hdr));
    conn.prepare_cached(
        "UPDATE assets
         SET media_kind = 'video',
             duration_ms = ?2,
             hdr_type = CASE WHEN hdr_type = 'none' AND ?3 != 'none' THEN ?3 ELSE hdr_type END,
             color_mode = CASE WHEN color_mode = 'RGB' AND ?3 != 'none' THEN 'HDR' ELSE color_mode END,
             bit_depth = CASE WHEN bit_depth < ?4 THEN ?4 ELSE bit_depth END
         WHERE id = ?1",
    )?
    .execute(params![m.asset_id, m.duration_ms, hdr_type, bit_depth])?;
    Ok(())
}

/// 查询指定素材的视频元数据。
pub fn get_video_metadata(
    conn: &Connection,
    asset_id: &str,
) -> MiaoResult<Option<AssetVideoMetadata>> {
    let row = conn
        .prepare_cached(
            "SELECT asset_id, duration_ms, fps_num, fps_den, frame_count,
                    video_codec, audio_codec, audio_channels, audio_sample_rate,
                    bitrate_bps, rotation_deg, has_audio, has_alpha,
                    pix_fmt, color_primaries, color_trc, parsed_hash, updated_at
             FROM asset_video_metadata
             WHERE asset_id = ?1",
        )?
        .query_row([asset_id], |r| {
            let fps_num: i32 = r.get(2)?;
            let fps_den: i32 = r.get(3)?;
            let fps = if fps_num > 0 && fps_den > 0 {
                f64::from(fps_num) / f64::from(fps_den)
            } else {
                30.0
            };
            Ok(AssetVideoMetadata {
                asset_id: r.get(0)?,
                duration_ms: r.get(1)?,
                fps_num,
                fps_den,
                fps,
                frame_count: r.get(4)?,
                video_codec: r.get(5)?,
                audio_codec: r.get(6)?,
                audio_channels: r.get(7)?,
                audio_sample_rate: r.get(8)?,
                bitrate_bps: r.get(9)?,
                rotation_deg: r.get(10)?,
                has_audio: r.get::<_, i64>(11)? != 0,
                has_alpha: r.get::<_, i64>(12)? != 0,
                pix_fmt: r.get(13)?,
                color_primaries: r.get(14)?,
                color_trc: r.get(15)?,
                parsed_hash: r.get(16)?,
                updated_at: r.get(17)?,
            })
        })
        .optional()?;
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::asset_detail::asset_detail;
    use crate::db::query::{query_assets, AssetQuery};
    use crate::db::roots::{self, NewLibraryRoot, RootMode};
    use crate::db::{Db, OpenMode};

    fn insert_video_row(conn: &Connection, id: &str, root_id: &str, name: &str) {
        conn.execute(
            "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                 natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                                 hdr_type, media_kind, duration_ms, rating, note, source_url,
                                 is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
             VALUES (?1,?2,?3,?4,'mp4',1024,?1,1920,1080,1.777,'RGB',8,'none','video',0,0,'','',0,0,1,1,1,'')",
            params![id, root_id, format!("videos/{name}"), name],
        )
        .unwrap();
    }

    #[test]
    fn upsert_video_metadata_syncs_hdr_type_bit_depth_and_surfaces_in_detail_and_hdr_filter() {
        let tmp = tempfile::TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("hdr_vid.db"), OpenMode::ReadWrite).unwrap();
        crate::db::migrate::migrate(db.conn_mut()).unwrap();
        let root = roots::create(
            db.conn(),
            NewLibraryRoot {
                name: "视频库",
                root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();

        insert_video_row(db.conn(), "v_pq", &root.id, "pq.mp4");
        insert_video_row(db.conn(), "v_hlg", &root.id, "hlg.mp4");
        insert_video_row(db.conn(), "v_sdr10", &root.id, "sdr10.mp4");

        let pq_probe = VideoProbeInfo {
            width: 3840,
            height: 2160,
            duration_ms: 5000,
            video_codec: "hevc".into(),
            pix_fmt: "yuv420p10le".into(),
            color_primaries: "bt2020".into(),
            color_trc: "smpte2084".into(),
            ..Default::default()
        };
        let hlg_probe = VideoProbeInfo {
            width: 3840,
            height: 2160,
            duration_ms: 3000,
            video_codec: "hevc".into(),
            pix_fmt: "p010le".into(),
            color_primaries: "bt2020".into(),
            color_trc: "arib-std-b67".into(),
            ..Default::default()
        };
        let sdr10_probe = VideoProbeInfo {
            width: 1920,
            height: 1080,
            duration_ms: 2000,
            video_codec: "hevc".into(),
            pix_fmt: "yuv420p10le".into(),
            color_primaries: "bt709".into(),
            color_trc: "bt709".into(),
            ..Default::default()
        };

        upsert_video_metadata(db.conn(), &AssetVideoMetadata::from_probe("v_pq", "h1", &pq_probe)).unwrap();
        upsert_video_metadata(db.conn(), &AssetVideoMetadata::from_probe("v_hlg", "h2", &hlg_probe)).unwrap();
        upsert_video_metadata(db.conn(), &AssetVideoMetadata::from_probe("v_sdr10", "h3", &sdr10_probe)).unwrap();

        let d_pq = asset_detail(db.conn(), "v_pq").unwrap().unwrap();
        assert_eq!(d_pq.hdr_type, "pq");
        assert!(d_pq.is_hdr);
        assert_eq!(d_pq.bit_depth, 10);
        assert_eq!(d_pq.color_mode, "HDR");

        let d_hlg = asset_detail(db.conn(), "v_hlg").unwrap().unwrap();
        assert_eq!(d_hlg.hdr_type, "hlg");
        assert!(d_hlg.is_hdr);
        assert_eq!(d_hlg.bit_depth, 10);

        let d_sdr10 = asset_detail(db.conn(), "v_sdr10").unwrap().unwrap();
        assert_eq!(d_sdr10.hdr_type, "none");
        assert!(!d_sdr10.is_hdr);
        assert_eq!(d_sdr10.bit_depth, 10);
        assert_eq!(d_sdr10.color_mode, "RGB");

        let hdr_cards = query_assets(
            db.conn(),
            &AssetQuery { only_hdr: true, ..Default::default() },
        )
        .unwrap();
        let hdr_ids: Vec<&str> = hdr_cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(hdr_ids.len(), 2);
        assert!(hdr_ids.contains(&"v_pq"));
        assert!(hdr_ids.contains(&"v_hlg"));
        assert!(hdr_cards.iter().all(|c| c.is_hdr));
    }
}
