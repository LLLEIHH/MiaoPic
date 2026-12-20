//! 结构化 AI 元数据、LoRA 反向索引与 C2PA 版权溯源存储（Schema v12）。

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;
use super::util::with_savepoint;

/// 单条 LoRA 引用与权重。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoraRef {
    pub name: String,
    pub weight: f64,
}

/// 资产版权/来源溯源枚举。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceType {
    OriginalCommercial,
    AiGenerated,
    ReferenceOnly,
    #[default]
    Unknown,
}

impl ProvenanceType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OriginalCommercial => "original_commercial",
            Self::AiGenerated => "ai_generated",
            Self::ReferenceOnly => "reference_only",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "original_commercial" | "commercial" | "original" | "camera" | "photo" => {
                Ok(Self::OriginalCommercial)
            }
            "ai_generated" | "ai" | "aigc" | "generated" => Ok(Self::AiGenerated),
            "reference_only" | "ref" | "reference" => Ok(Self::ReferenceOnly),
            "unknown" | "" => Ok(Self::Unknown),
            other => Err(MiaoError::InvalidArgs(format!(
                "无法识别的版权来源类型 {other:?}（支持 original_commercial / ai_generated / reference_only / unknown）"
            ))),
        }
    }
}

/// 单个素材的结构化 AI 参数、C2PA 与 OCR 记录。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetAiMetadata {
    pub asset_id: String,
    pub generator: String,
    pub positive_prompt: String,
    pub negative_prompt: String,
    pub seed: String,
    pub sampler: String,
    pub steps: Option<i64>,
    pub cfg_scale: Option<f64>,
    pub base_model: String,
    pub loras: Vec<LoraRef>,
    pub raw_workflow_json: String,
    pub provenance_type: ProvenanceType,
    pub c2pa_json: String,
    pub ocr_text: String,
    pub sharpness_score: Option<f64>,
    #[serde(default)]
    pub scheduler: String,
    #[serde(default)]
    pub clip_skip: Option<i64>,
    #[serde(default)]
    pub vae: String,
    #[serde(default)]
    pub model_hash: String,
    #[serde(default)]
    pub extra_params_json: String,
    pub parsed_hash: String,
    #[serde(default)]
    pub parser_version: i64,
    pub updated_at: i64,
}

impl AssetAiMetadata {
    /// 是否包含有意义的 AI 参数、C2PA 或 OCR 数据。
    pub fn has_meaningful_data(&self) -> bool {
        !self.generator.is_empty()
            || !self.positive_prompt.is_empty()
            || !self.negative_prompt.is_empty()
            || !self.base_model.is_empty()
            || !self.scheduler.is_empty()
            || !self.vae.is_empty()
            || !self.extra_params_json.is_empty()
            || !self.loras.is_empty()
            || !self.raw_workflow_json.is_empty()
            || !self.c2pa_json.is_empty()
            || !self.ocr_text.is_empty()
            || self.provenance_type != ProvenanceType::Unknown
    }
}

/// 原子写入 `asset_ai_metadata` 与 `asset_loras`，并按需同步刷新 `assets_fts`。
pub fn upsert_ai_metadata(
    conn: &Connection,
    meta: &AssetAiMetadata,
    refresh_fts: bool,
) -> MiaoResult<()> {
    let loras_json = serde_json::to_string(&meta.loras)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化 loras 失败: {e}")))?;
    let ts = if meta.updated_at > 0 { meta.updated_at } else { now_ms() };

    with_savepoint(conn, "upsert_ai_meta", || {
        // 若已有人工设定的 provenance_type 且本次解析结果为 unknown，保留人工设定
        let existing_prov: Option<String> = conn
            .prepare_cached("SELECT provenance_type FROM asset_ai_metadata WHERE asset_id = ?1")?
            .query_row([&meta.asset_id], |r| r.get(0))
            .optional()?;
        let effective_prov = if meta.provenance_type == ProvenanceType::Unknown {
            existing_prov
                .as_deref()
                .and_then(|s| ProvenanceType::parse(s).ok())
                .unwrap_or(ProvenanceType::Unknown)
        } else {
            meta.provenance_type
        };

        // 若已有非空 ocr_text 且本次入库解析未带 OCR，保留已有 OCR 文本
        let existing_ocr: String = conn
            .prepare_cached("SELECT ocr_text FROM asset_ai_metadata WHERE asset_id = ?1")?
            .query_row([&meta.asset_id], |r| r.get(0))
            .optional()?
            .unwrap_or_default();
        let effective_ocr = if meta.ocr_text.trim().is_empty() {
            existing_ocr
        } else {
            meta.ocr_text.clone()
        };

        conn.prepare_cached(
            "INSERT INTO asset_ai_metadata
             (asset_id, generator, positive_prompt, negative_prompt, seed, sampler, steps,
              cfg_scale, base_model, loras_json, raw_workflow_json, provenance_type,
              c2pa_json, ocr_text, sharpness_score, scheduler, clip_skip, vae, model_hash,
              extra_params_json, parsed_hash, parser_version, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)
             ON CONFLICT(asset_id) DO UPDATE SET
               generator         = excluded.generator,
               positive_prompt   = excluded.positive_prompt,
               negative_prompt   = excluded.negative_prompt,
               seed              = excluded.seed,
               sampler           = excluded.sampler,
               steps             = excluded.steps,
               cfg_scale         = excluded.cfg_scale,
               base_model        = excluded.base_model,
               loras_json        = excluded.loras_json,
               raw_workflow_json = excluded.raw_workflow_json,
               provenance_type   = excluded.provenance_type,
               c2pa_json         = excluded.c2pa_json,
               ocr_text          = excluded.ocr_text,
               sharpness_score   = COALESCE(excluded.sharpness_score, asset_ai_metadata.sharpness_score),
               scheduler         = excluded.scheduler,
               clip_skip         = excluded.clip_skip,
               vae               = excluded.vae,
               model_hash        = excluded.model_hash,
               extra_params_json = excluded.extra_params_json,
               parsed_hash       = excluded.parsed_hash,
               parser_version    = excluded.parser_version,
               updated_at        = excluded.updated_at",
        )?
        .execute(params![
            meta.asset_id,
            meta.generator,
            meta.positive_prompt,
            meta.negative_prompt,
            meta.seed,
            meta.sampler,
            meta.steps,
            meta.cfg_scale,
            meta.base_model,
            loras_json,
            meta.raw_workflow_json,
            effective_prov.as_str(),
            meta.c2pa_json,
            effective_ocr,
            meta.sharpness_score,
            meta.scheduler,
            meta.clip_skip,
            meta.vae,
            meta.model_hash,
            meta.extra_params_json,
            meta.parsed_hash,
            meta.parser_version,
            ts,
        ])?;

        conn.prepare_cached("DELETE FROM asset_loras WHERE asset_id = ?1")?
            .execute([&meta.asset_id])?;
        if !meta.loras.is_empty() {
            let mut stmt = conn.prepare_cached(
                "INSERT OR REPLACE INTO asset_loras (asset_id, lora_name, weight) VALUES (?1, ?2, ?3)",
            )?;
            for lora in &meta.loras {
                let name = lora.name.trim();
                if !name.is_empty() {
                    stmt.execute(params![meta.asset_id, name, lora.weight])?;
                }
            }
        }

        if refresh_fts {
            super::fts::refresh_for_assets(conn, std::slice::from_ref(&meta.asset_id))?;
        }
        Ok(())
    })
}

/// 读取单个素材的结构化 AI 元数据。
pub fn get_ai_metadata(conn: &Connection, asset_id: &str) -> MiaoResult<Option<AssetAiMetadata>> {
    conn.prepare_cached(
        "SELECT asset_id, generator, positive_prompt, negative_prompt, seed, sampler, steps,
                cfg_scale, base_model, loras_json, raw_workflow_json, provenance_type,
                c2pa_json, ocr_text, sharpness_score, scheduler, clip_skip, vae, model_hash,
                extra_params_json, parsed_hash, parser_version, updated_at
         FROM asset_ai_metadata
         WHERE asset_id = ?1",
    )?
    .query_row([asset_id], |r| {
        let loras_raw: String = r.get(9)?;
        let prov_raw: String = r.get(11)?;
        Ok(AssetAiMetadata {
            asset_id: r.get(0)?,
            generator: r.get(1)?,
            positive_prompt: r.get(2)?,
            negative_prompt: r.get(3)?,
            seed: r.get(4)?,
            sampler: r.get(5)?,
            steps: r.get(6)?,
            cfg_scale: r.get(7)?,
            base_model: r.get(8)?,
            loras: serde_json::from_str(&loras_raw).unwrap_or_default(),
            raw_workflow_json: r.get(10)?,
            provenance_type: ProvenanceType::parse(&prov_raw).unwrap_or(ProvenanceType::Unknown),
            c2pa_json: r.get(12)?,
            ocr_text: r.get(13)?,
            sharpness_score: r.get(14)?,
            scheduler: r.get(15)?,
            clip_skip: r.get(16)?,
            vae: r.get(17)?,
            model_hash: r.get(18)?,
            extra_params_json: r.get(19)?,
            parsed_hash: r.get(20)?,
            parser_version: r.get(21)?,
            updated_at: r.get(22)?,
        })
    })
    .optional()
    .map_err(Into::into)
}

/// 手动覆盖或设置素材版权来源类型（`original_commercial` / `ai_generated` / `reference_only` / `unknown`）。
pub fn set_provenance_type(
    conn: &Connection,
    asset_id: &str,
    provenance_type: ProvenanceType,
) -> MiaoResult<()> {
    let ts = now_ms();
    conn.execute(
        "INSERT INTO asset_ai_metadata (asset_id, provenance_type, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(asset_id) DO UPDATE SET
           provenance_type = excluded.provenance_type,
           updated_at      = excluded.updated_at",
        params![asset_id, provenance_type.as_str(), ts],
    )?;
    Ok(())
}

/// 更新素材 OCR 文本并刷新 FTS 索引。
pub fn set_ocr_text(conn: &Connection, asset_id: &str, ocr_text: &str) -> MiaoResult<()> {
    let ts = now_ms();
    let trimmed = ocr_text.trim();
    with_savepoint(conn, "set_ocr_text", || {
        conn.execute(
            "INSERT INTO asset_ai_metadata (asset_id, ocr_text, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(asset_id) DO UPDATE SET
               ocr_text   = excluded.ocr_text,
               updated_at = excluded.updated_at",
            params![asset_id, trimmed, ts],
        )?;
        super::fts::refresh_for_assets(conn, &[asset_id.to_string()])?;
        Ok(())
    })
}

/// 列出尚未完成 EXIF/AI 元数据解析、解析器版本过旧或文件哈希已变更的素材（用于后台补扫）。
pub fn list_unparsed_assets(
    conn: &Connection,
    limit: usize,
) -> MiaoResult<Vec<(String, String, String, String)>> {
    let cap = limit.clamp(1, 50_000) as i64;
    let parser_ver = crate::ingest_meta::CURRENT_PARSER_VERSION;
    let ext_list = crate::ingest_meta::SUPPORTED_META_EXTS
        .iter()
        .map(|e| format!("'{e}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT a.id, r.root_path, a.rel_path, a.ext, a.file_hash
         FROM assets a
         JOIN library_roots r ON r.id = a.root_id
         LEFT JOIN asset_ai_metadata m ON m.asset_id = a.id
         LEFT JOIN asset_exif_metadata e ON e.asset_id = a.id
         WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
           AND LOWER(a.ext) IN ({ext_list})
           AND (m.asset_id IS NULL OR m.parsed_hash != a.file_hash OR m.parser_version < ?2
                OR e.asset_id IS NULL OR e.parsed_hash != a.file_hash OR e.parser_version < ?2)
         ORDER BY a.imported_at DESC
         LIMIT ?1"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(params![cap, parser_ver], |r| {
            let id: String = r.get(0)?;
            let root_path: String = r.get(1)?;
            let rel_path: String = r.get(2)?;
            let ext: String = r.get(3)?;
            let file_hash: String = r.get(4)?;
            Ok((id, super::util::join_root_rel(&root_path, &rel_path), ext, file_hash))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 统计库内高频 AI 模型名（用于筛选/自动补全）。
pub fn list_distinct_models(conn: &Connection, limit: usize) -> MiaoResult<Vec<(String, i64)>> {
    let cap = limit.clamp(1, 200) as i64;
    let mut stmt = conn.prepare(
        "SELECT m.base_model, COUNT(*) as c
         FROM asset_ai_metadata m
         JOIN assets a ON a.id = m.asset_id
         WHERE a.is_trashed = 0 AND m.base_model != ''
         GROUP BY m.base_model
         ORDER BY c DESC, m.base_model ASC
         LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([cap], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 统计库内高频 LoRA 名称（用于筛选/自动补全）。
pub fn list_distinct_loras(conn: &Connection, limit: usize) -> MiaoResult<Vec<(String, i64)>> {
    let cap = limit.clamp(1, 200) as i64;
    let mut stmt = conn.prepare(
        "SELECT l.lora_name, COUNT(*) as c
         FROM asset_loras l
         JOIN assets a ON a.id = l.asset_id
         WHERE a.is_trashed = 0
         GROUP BY l.lora_name COLLATE NOCASE
         ORDER BY c DESC, l.lora_name ASC
         LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([cap], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}
