//! 内置 EXIF 与 AI 生成参数 Omni-Bar 指令的参数化 SQL 编译与值解析。
//!
//! 覆盖：
//! - AI 文本：`GEN` / `SAMPLER` / `SEED`
//! - AI 数值：`STEPS` / `CFG`
//! - EXIF 文本：`CAMERA` / `LENS`
//! - EXIF 数值：`ISO` / `FOCAL` / `APERTURE` / `SHUTTER`（支持 `1/500` 分数与 `0.5s` 小数）

use crate::db::query_spec::QuerySpec;
use crate::error::{MiaoError, MiaoResult};

use super::sql::parse_ordered_range;
use super::sql_ext::split_list;
use super::token::{Field, Op};

pub fn parse_positive_int(raw: &str, label: &str) -> MiaoResult<i64> {
    let v = raw
        .trim()
        .parse::<i64>()
        .map_err(|_| MiaoError::QuerySyntax(format!("{label} 必须是正整数，实际 {raw:?}")))?;
    if v <= 0 {
        return Err(MiaoError::QuerySyntax(format!("{label} 必须大于 0，实际 {v}")));
    }
    Ok(v)
}

pub fn parse_positive_float(raw: &str, label: &str) -> MiaoResult<f64> {
    let v = raw
        .trim()
        .parse::<f64>()
        .map_err(|_| MiaoError::QuerySyntax(format!("{label} 必须是有效数字，实际 {raw:?}")))?;
    if !v.is_finite() || v <= 0.0 {
        return Err(MiaoError::QuerySyntax(format!("{label} 必须是大于 0 的有限数值，实际 {raw:?}")));
    }
    Ok(v)
}

pub fn parse_focal_mm(raw: &str) -> MiaoResult<f64> {
    let lower = raw.trim().to_ascii_lowercase();
    let stripped = lower.strip_suffix("mm").unwrap_or(&lower).trim();
    parse_positive_float(stripped, "FOCAL")
}

pub fn parse_aperture(raw: &str) -> MiaoResult<f64> {
    let s = raw.trim();
    let stripped = s
        .strip_prefix("f/")
        .or_else(|| s.strip_prefix("F/"))
        .or_else(|| s.strip_prefix('f'))
        .or_else(|| s.strip_prefix('F'))
        .unwrap_or(s)
        .trim();
    parse_positive_float(stripped, "APERTURE")
}

pub fn parse_shutter_secs(raw: &str) -> MiaoResult<f64> {
    let s = raw.trim().trim_end_matches(['s', 'S']).trim();
    if let Some((num, den)) = s.split_once('/') {
        let n = num
            .trim()
            .parse::<f64>()
            .map_err(|_| MiaoError::QuerySyntax(format!("SHUTTER 快门格式无效，实际 {raw:?}")))?;
        let d = den
            .trim()
            .parse::<f64>()
            .map_err(|_| MiaoError::QuerySyntax(format!("SHUTTER 快门格式无效，实际 {raw:?}")))?;
        if !n.is_finite() || !d.is_finite() || n <= 0.0 || d <= 0.0 {
            return Err(MiaoError::QuerySyntax(format!("SHUTTER 分数必须为正数，实际 {raw:?}")));
        }
        return Ok(n / d);
    }
    parse_positive_float(s, "SHUTTER")
}

/// 供 `miaopic-ffi::search_ops::parse_query_sync` 复用：校验新增内置指令的操作符与值语法。
pub fn validate_meta_directive(field: Field, op: Op, raw: &str) -> MiaoResult<()> {
    match field {
        Field::Generator | Field::Sampler | Field::Seed | Field::Camera | Field::Lens => {
            if !matches!(op, Op::Eq | Op::Neq) {
                return Err(MiaoError::QuerySyntax(format!(
                    "{} 仅支持 = 与 ! 操作符",
                    field.as_str()
                )));
            }
            if split_list(raw, false).is_empty() {
                return Err(MiaoError::QuerySyntax(format!("{} 后缺少检索值", field.as_str())));
            }
            Ok(())
        }
        Field::Steps => validate_range_or_val(op, raw, "STEPS=10~40", |s| parse_positive_int(s, "STEPS")),
        Field::Iso => validate_range_or_val(op, raw, "ISO=100~800", |s| parse_positive_int(s, "ISO")),
        Field::Cfg => validate_range_or_val(op, raw, "CFG=4~8", |s| parse_positive_float(s, "CFG")),
        Field::Focal => validate_range_or_val(op, raw, "FOCAL=24~70", parse_focal_mm),
        Field::Aperture => validate_range_or_val(op, raw, "APERTURE=1.4~4", parse_aperture),
        Field::Shutter => validate_range_or_val(op, raw, "SHUTTER=1/1000~1/60", parse_shutter_secs),
        _ => Ok(()),
    }
}

fn validate_range_or_val<T: PartialOrd>(
    op: Op,
    raw: &str,
    hint: &str,
    parse: impl Fn(&str) -> MiaoResult<T>,
) -> MiaoResult<()> {
    if op == Op::Range {
        let _ = parse_ordered_range(raw, hint, parse)?;
    } else {
        let _ = parse(raw)?;
    }
    Ok(())
}

pub(crate) fn apply_meta_text(
    spec: &mut QuerySpec,
    table: &str,
    alias: &str,
    expr: &str,
    field_name: &str,
    op: Op,
    raw: &str,
) -> MiaoResult<()> {
    if !matches!(op, Op::Eq | Op::Neq) {
        return Err(MiaoError::QuerySyntax(format!("{field_name} 只支持 = 与 !")));
    }
    let items = split_list(raw, false);
    if items.is_empty() {
        return Err(MiaoError::QuerySyntax(format!("{field_name} 后缺少检索值")));
    }
    let mut ors = Vec::with_capacity(items.len());
    for item in items {
        let p = spec.bind(Box::new(crate::db::util::escape_like_contains(&item)));
        ors.push(format!("{expr} LIKE ?{p} ESCAPE '\\'"));
    }
    if op == Op::Eq {
        spec.push_condition(format!(
            "a.id IN (SELECT {alias}.asset_id FROM {table} {alias} WHERE {})",
            ors.join(" OR ")
        ));
    } else {
        spec.push_condition(format!(
            "NOT EXISTS (SELECT 1 FROM {table} {alias} WHERE {alias}.asset_id = a.id AND ({}))",
            ors.join(" OR ")
        ));
    }
    Ok(())
}

pub(crate) fn apply_meta_int(
    spec: &mut QuerySpec,
    table: &str,
    alias: &str,
    col: &str,
    label: &str,
    op: Op,
    raw: &str,
) -> MiaoResult<()> {
    let pred = if op == Op::Neq {
        let v = parse_positive_int(raw, label)?;
        let p = spec.bind(Box::new(v));
        format!("{alias}.{col} != ?{p}")
    } else if op == Op::Range {
        let (lo, hi) = parse_ordered_range(raw, &format!("{label} 区间格式无效"), |s| {
            parse_positive_int(s, label)
        })?;
        let p1 = spec.bind(Box::new(lo));
        let p2 = spec.bind(Box::new(hi));
        format!("{alias}.{col} BETWEEN ?{p1} AND ?{p2}")
    } else {
        let v = parse_positive_int(raw, label)?;
        let p = spec.bind(Box::new(v));
        let sql_op = match op {
            Op::Eq => "=",
            Op::Gt => ">=",
            Op::Lt => "<=",
            Op::Neq | Op::Range => unreachable!(),
        };
        format!("{alias}.{col} {sql_op} ?{p}")
    };
    spec.push_condition(format!(
        "a.id IN (SELECT {alias}.asset_id FROM {table} {alias} WHERE {alias}.{col} IS NOT NULL AND {pred})"
    ));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_meta_float(
    spec: &mut QuerySpec,
    table: &str,
    alias: &str,
    col: &str,
    label: &str,
    eq_tol: f64,
    rel_tol: f64,
    op: Op,
    raw: &str,
    parse: fn(&str) -> MiaoResult<f64>,
) -> MiaoResult<()> {
    let pred = if op == Op::Range {
        let (lo, hi) = parse_ordered_range(raw, &format!("{label} 区间格式无效"), parse)?;
        let p1 = spec.bind(Box::new(lo));
        let p2 = spec.bind(Box::new(hi));
        format!("{alias}.{col} BETWEEN ?{p1} AND ?{p2}")
    } else {
        let v = parse(raw)?;
        let tol = eq_tol.max(v.abs() * rel_tol);
        match op {
            Op::Eq => {
                let p1 = spec.bind(Box::new(v - tol));
                let p2 = spec.bind(Box::new(v + tol));
                format!("{alias}.{col} BETWEEN ?{p1} AND ?{p2}")
            }
            Op::Neq => {
                let p1 = spec.bind(Box::new(v - tol));
                let p2 = spec.bind(Box::new(v + tol));
                format!("({alias}.{col} < ?{p1} OR {alias}.{col} > ?{p2})")
            }
            Op::Gt => {
                let p = spec.bind(Box::new(v));
                format!("{alias}.{col} >= ?{p}")
            }
            Op::Lt => {
                let p = spec.bind(Box::new(v));
                format!("{alias}.{col} <= ?{p}")
            }
            Op::Range => unreachable!(),
        }
    };
    spec.push_condition(format!(
        "a.id IN (SELECT {alias}.asset_id FROM {table} {alias} WHERE {alias}.{col} IS NOT NULL AND {pred})"
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use crate::db::{ai_meta, exif_meta, LibrarySession, OpenOptions};
    use crate::search::{self, SearchRequest};

    fn query_ids(conn: &rusqlite::Connection, q: &str) -> Vec<String> {
        let res = search::search(
            conn,
            &SearchRequest { query_text: q.into(), ..Default::default() },
        )
        .unwrap();
        let mut ids: Vec<String> = res.cards.into_iter().map(|c| c.id).collect();
        ids.sort();
        ids
    }

    #[test]
    fn builtin_exif_and_ai_search_directives() {
        let tmp = TempDir::new().unwrap();
        let session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
        let conn = session.db().conn();
        conn.execute(
            "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
             VALUES ('r1','root','C:/tmp','managed',0,1,1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO assets (id,root_id,rel_path,file_name,ext,file_size,file_hash,imported_at,updated_at)
             VALUES ('a1','r1','1.png','1.png','png',100,'h1',1,1),
                    ('a2','r1','2.jpg','2.jpg','jpg',100,'h2',1,1)",
            [],
        )
        .unwrap();
        ai_meta::upsert_ai_metadata(
            conn,
            &ai_meta::AssetAiMetadata {
                asset_id: "a1".into(),
                generator: "comfyui".into(),
                base_model: "flux1-dev".into(),
                sampler: "euler".into(),
                steps: Some(28),
                cfg_scale: Some(3.5),
                seed: "998877".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        exif_meta::upsert_exif_metadata(
            conn,
            &exif_meta::AssetExifMetadata {
                asset_id: "a2".into(),
                make: "SONY".into(),
                model: "ILCE-7M4".into(),
                lens_make: "SONY".into(),
                lens_model: "FE 50mm F1.4 GM".into(),
                iso: Some(800),
                f_number: Some(2.8),
                focal_length_mm: Some(50.0),
                exposure_time_s: Some(1.0 / 500.0),
                exposure_label: "1/500s".into(),
                ..Default::default()
            },
        )
        .unwrap();

        // AI 指令
        assert_eq!(query_ids(conn, "A/GEN=comfyui"), vec!["a1"]);
        assert_eq!(query_ids(conn, "A/MODEL=flux"), vec!["a1"]);
        assert_eq!(query_ids(conn, "A/SAMPLER=euler"), vec!["a1"]);
        assert_eq!(query_ids(conn, "A/SEED=998877"), vec!["a1"]);
        assert_eq!(query_ids(conn, "A/STEPS+20 STEPS=10~30"), vec!["a1"]);
        assert_eq!(query_ids(conn, "A/CFG=3.5"), vec!["a1"]);
        assert_eq!(query_ids(conn, "A/CFG=2~4"), vec!["a1"]);

        // EXIF 指令
        assert_eq!(query_ids(conn, "A/CAMERA=ILCE-7M4"), vec!["a2"]);
        assert_eq!(query_ids(conn, "A/LENS=50mm"), vec!["a2"]);
        assert_eq!(query_ids(conn, "A/ISO=800"), vec!["a2"]);
        assert_eq!(query_ids(conn, "A/ISO=400~1600"), vec!["a2"]);
        assert_eq!(query_ids(conn, "A/APERTURE=f/2.8"), vec!["a2"]);
        assert_eq!(query_ids(conn, "A/FOCAL=50mm"), vec!["a2"]);
        assert_eq!(query_ids(conn, "A/SHUTTER=1/500"), vec!["a2"]);
        assert_eq!(query_ids(conn, "A/SHUTTER=1/1000~1/250"), vec!["a2"]);
        assert_eq!(query_ids(conn, "A/SHUTTER-1/250"), vec!["a2"]);
        assert!(query_ids(conn, "A/ISO+1600").is_empty());
        // Neq 排除 NULL / 无元数据行语义保持一致
        assert!(query_ids(conn, "A/ISO!800").is_empty());
        assert_eq!(query_ids(conn, "A/ISO!400"), vec!["a2"]);
        assert!(query_ids(conn, "A/CFG!3.5").is_empty());
        assert_eq!(query_ids(conn, "A/CFG!7.0"), vec!["a1"]);
        assert_eq!(query_ids(conn, "A/CAMERA!canon"), vec!["a1", "a2"]);
        assert_eq!(query_ids(conn, "A/CAMERA!ILCE-7M4"), vec!["a1"]);

        // 确认数值指令命中二级部分索引而非全表扫描
        for (query_sql, expected_idx) in [
            ("SELECT id FROM assets a WHERE a.id IN (SELECT ex.asset_id FROM asset_exif_metadata ex WHERE ex.iso IS NOT NULL AND ex.iso >= 800)", "idx_exif_iso"),
            ("SELECT id FROM assets a WHERE a.id IN (SELECT ex.asset_id FROM asset_exif_metadata ex WHERE ex.f_number IS NOT NULL AND ex.f_number BETWEEN 2.75 AND 2.85)", "idx_exif_f_number"),
            ("SELECT id FROM assets a WHERE a.id IN (SELECT m.asset_id FROM asset_ai_metadata m WHERE m.steps IS NOT NULL AND m.steps >= 20)", "idx_ai_meta_steps"),
            ("SELECT id FROM assets a WHERE a.id IN (SELECT m.asset_id FROM asset_ai_metadata m WHERE m.cfg_scale IS NOT NULL AND m.cfg_scale BETWEEN 3.45 AND 3.55)", "idx_ai_meta_cfg"),
        ] {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {query_sql}")).unwrap();
            let details: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .flatten()
                .collect();
            assert!(
                details.iter().any(|d| d.contains(expected_idx)),
                "期望命中索引 {expected_idx}，实际计划: {details:?}"
            );
        }

        // 非法操作与非有限数值应报错
        let err_op = search::search(conn, &SearchRequest { query_text: "A/CAMERA+sony".into(), ..Default::default() }).unwrap_err();
        assert_eq!(err_op.code(), crate::error::ERR_QUERY_SYNTAX);
        let err_num = search::search(conn, &SearchRequest { query_text: "A/STEPS+NaN".into(), ..Default::default() }).unwrap_err();
        assert_eq!(err_num.code(), crate::error::ERR_QUERY_SYNTAX);
        let err_shutter = search::search(conn, &SearchRequest { query_text: "A/SHUTTER=1/0".into(), ..Default::default() }).unwrap_err();
        assert_eq!(err_shutter.code(), crate::error::ERR_QUERY_SYNTAX);
    }

    #[test]
    fn unicode_case_insensitive_search_across_lora_model_camera_and_meta() {
        use crate::db::plugin_store::{self, PluginMetaUpsert};
        use crate::search::ext_meta::{set_registered_search_fields, RegisteredSearchField};

        let tmp = TempDir::new().unwrap();
        let mut session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
        session
            .db()
            .conn()
            .execute(
                "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
                 VALUES ('r1','root','C:/tmp','managed',0,1,1)",
                [],
            )
            .unwrap();
        session
            .db()
            .conn()
            .execute(
                "INSERT INTO assets (id,root_id,rel_path,file_name,ext,file_size,file_hash,imported_at,updated_at)
                 VALUES ('u1','r1','1.png','1.png','png',100,'hu1',1,1),
                        ('u2','r1','2.jpg','2.jpg','jpg',100,'hu2',1,1)",
                [],
            )
            .unwrap();

        ai_meta::upsert_ai_metadata(
            session.db().conn(),
            &ai_meta::AssetAiMetadata {
                asset_id: "u1".into(),
                generator: "ComfyUI-Édition".into(),
                base_model: "Flux-Москва-v1".into(),
                ocr_text: "ＳＯＮＹ Москва".into(),
                loras: vec![ai_meta::LoraRef {
                    name: "ÉclairStyle".into(),
                    weight: 0.8,
                }],
                ..Default::default()
            },
            false,
        )
        .unwrap();
        exif_meta::upsert_exif_metadata(
            session.db().conn(),
            &exif_meta::AssetExifMetadata {
                asset_id: "u2".into(),
                make: "ＳＯＮＹ".into(),
                model: "ILCE-7RM5".into(),
                lens_make: "ZEISS".into(),
                lens_model: "MÜLLER 50mm".into(),
                ..Default::default()
            },
        )
        .unwrap();
        plugin_store::meta_set_batch(
            session.db_mut().conn_mut(),
            "third.unicode-test",
            "u1",
            &[PluginMetaUpsert {
                meta_key: "ext.author".into(),
                meta_value: "Müller".into(),
                num_value: None,
            }],
        )
        .unwrap();
        plugin_store::meta_set_batch(
            session.db_mut().conn_mut(),
            "third.unicode-test",
            "u2",
            &[PluginMetaUpsert {
                meta_key: "ext.author".into(),
                meta_value: "Москва".into(),
                num_value: None,
            }],
        )
        .unwrap();

        let conn = session.db().conn();

        // 1. LORA= 含重音拉丁大写 ÉclairStyle（原样、全小写、全大写 + 排除 !）
        assert_eq!(query_ids(conn, "A/LORA=ÉclairStyle"), vec!["u1"]);
        assert_eq!(query_ids(conn, "A/LORA=éclairstyle"), vec!["u1"]);
        assert_eq!(query_ids(conn, "A/LORA=ÉCLAIRSTYLE"), vec!["u1"]);
        assert_eq!(query_ids(conn, "A/LORA!ÉCLAIRSTYLE"), vec!["u2"]);

        // 2. MODEL= 含西里尔字母 Москва（原样、全小写、全大写）
        assert_eq!(query_ids(conn, "A/MODEL=Москва"), vec!["u1"]);
        assert_eq!(query_ids(conn, "A/MODEL=москва"), vec!["u1"]);
        assert_eq!(query_ids(conn, "A/MODEL=МОСКВА"), vec!["u1"]);

        // 3. CAMERA= / LENS= / OCR= 含全角拉丁大写 ＳＯＮＹ 与德语变音 MÜLLER
        assert_eq!(query_ids(conn, "A/CAMERA=ＳＯＮＹ"), vec!["u2"]);
        assert_eq!(query_ids(conn, "A/CAMERA=ｓｏｎｙ"), vec!["u2"]);
        assert_eq!(query_ids(conn, "A/LENS=müller"), vec!["u2"]);
        assert_eq!(query_ids(conn, "A/LENS=MÜLLER"), vec!["u2"]);
        assert_eq!(query_ids(conn, "A/OCR=ＳＯＮＹ"), vec!["u1"]);
        assert_eq!(query_ids(conn, "A/OCR=МОСКВА"), vec!["u1"]);

        // 4. META: 与已注册插件字段含 Müller / MÜLLER / Москва
        assert_eq!(query_ids(conn, "A/META:ext.author=MÜLLER"), vec!["u1"]);
        assert_eq!(query_ids(conn, "A/META:ext.author=Müller"), vec!["u1"]);
        assert_eq!(query_ids(conn, "A/META:ext.author=müller"), vec!["u1"]);
        assert_eq!(query_ids(conn, "A/META:ext.author=МОСКВА"), vec!["u2"]);

        set_registered_search_fields(vec![RegisteredSearchField {
            plugin_id: "third.unicode-test".into(),
            field_key: "AUTHOR".into(),
            label: "作者".into(),
            meta_key: "ext.author".into(),
            value_type: "string".into(),
            supported_ops: vec!["=".into(), "!".into()],
            hint: None,
        }]);
        assert_eq!(query_ids(conn, "A/AUTHOR=MÜLLER"), vec!["u1"]);
        assert_eq!(query_ids(conn, "A/AUTHOR!MÜLLER"), vec!["u2"]);
        set_registered_search_fields(Vec::new());
        session.close().unwrap();
    }
}
