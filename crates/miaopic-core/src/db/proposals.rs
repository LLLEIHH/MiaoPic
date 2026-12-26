//! E3 持久化层：MCP / AI Diff 变更预览提案（`ai_change_proposals`）与建议新标签池（`ai_suggested_tags`）。

use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{MiaoError, MiaoResult};

use super::ai_audit::{self, ActionSource, NewActionOp};
use super::asset_detail::{self, AssetMetaPatch};
use super::asset_ops::{self, AssignMode};
use super::ids::new_id;
use super::migrate::now_ms;
use super::stacks::{self, StackKind};
use super::taxonomy::{self, BlockedTag, TaxonomyGuard};
use super::{asset_ctx, folders, tags};

// ============================================================================
// 1. 建议新标签池（ai_suggested_tags）
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestedTagRecord {
    pub id: String,
    pub suggested_name: String,
    pub group_hint: String,
    pub asset_ids: Vec<String>,
    pub hit_count: i64,
    pub status: String,
    pub mapped_tag_id: Option<String>,
    pub mapped_tag_name: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestedTagResolveResult {
    pub id: String,
    pub action: String,
    pub status: String,
    pub tag_id: Option<String>,
    pub tag_name: Option<String>,
    pub updated_assets: usize,
    pub batch_id: Option<String>,
}

/// 将被 `TaxonomyGuard` 拦截的新标签写入/合并到 `ai_suggested_tags`。
///
/// - 若同名标签已处于 `ignored` 状态，静默跳过；
/// - 若已存在 `pending` 记录，合并 `asset_ids` 去重并递增 `hit_count`；
/// - 返回本次实际入池/累加的条数。
pub fn record_suggested_tags(
    conn: &Connection,
    asset_id: &str,
    blocked: &[BlockedTag],
) -> MiaoResult<usize> {
    if blocked.is_empty() {
        return Ok(0);
    }
    let now = now_ms();
    let mut queued = 0usize;

    for b in blocked {
        let name = b.name.trim();
        if name.is_empty() {
            continue;
        }
        let existing: Option<(String, String, String, i64, String)> = conn
            .query_row(
                "SELECT id, status, asset_ids_json, hit_count, group_hint
                 FROM ai_suggested_tags
                 WHERE suggested_name = ?1 COLLATE NOCASE
                 ORDER BY updated_at DESC LIMIT 1",
                [name],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;

        match existing {
            Some((_, status, _, _, _)) if status == "ignored" => continue,
            Some((id, status, aids_raw, hit_count, old_hint)) if status == "pending" => {
                let mut aids: Vec<String> = serde_json::from_str(&aids_raw).unwrap_or_default();
                if !asset_id.is_empty() && !aids.iter().any(|x| x == asset_id) {
                    aids.push(asset_id.to_string());
                }
                let next_hint = if old_hint.is_empty() { b.group_hint.as_str() } else { old_hint.as_str() };
                let aids_json = serde_json::to_string(&aids).unwrap_or_else(|_| "[]".into());
                conn.execute(
                    "UPDATE ai_suggested_tags
                     SET asset_ids_json = ?2, hit_count = ?3, group_hint = ?4, updated_at = ?5
                     WHERE id = ?1",
                    params![id, aids_json, hit_count + 1, next_hint, now],
                )?;
                queued += 1;
            }
            _ => {
                let aids: Vec<String> = if asset_id.is_empty() {
                    Vec::new()
                } else {
                    vec![asset_id.to_string()]
                };
                let aids_json = serde_json::to_string(&aids).unwrap_or_else(|_| "[]".into());
                conn.execute(
                    "INSERT INTO ai_suggested_tags
                        (id, suggested_name, group_hint, asset_ids_json, hit_count, status, mapped_tag_id, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, 1, 'pending', NULL, ?5, ?5)",
                    params![new_id(), name, b.group_hint.trim(), aids_json, now],
                )?;
                queued += 1;
            }
        }
    }

    Ok(queued)
}

/// 列出建议标签池记录（默认按状态过滤或全量，按命中次数与更新时间倒序）。
pub fn list_suggested_tags(
    conn: &Connection,
    status_filter: Option<&str>,
    limit: usize,
) -> MiaoResult<Vec<SuggestedTagRecord>> {
    let cap = limit.clamp(1, 500) as i64;
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<SuggestedTagRecord> {
        let aids_raw: String = r.get(3)?;
        let asset_ids: Vec<String> = serde_json::from_str(&aids_raw).unwrap_or_default();
        Ok(SuggestedTagRecord {
            id: r.get(0)?,
            suggested_name: r.get(1)?,
            group_hint: r.get(2)?,
            asset_ids,
            hit_count: r.get(4)?,
            status: r.get(5)?,
            mapped_tag_id: r.get(6)?,
            mapped_tag_name: r.get(7)?,
            created_at: r.get(8)?,
            updated_at: r.get(9)?,
        })
    };

    let mut out = Vec::new();
    if let Some(st) = status_filter.map(str::trim).filter(|s| !s.is_empty() && *s != "all") {
        let mut stmt = conn.prepare(
            "SELECT s.id, s.suggested_name, s.group_hint, s.asset_ids_json, s.hit_count,
                    s.status, s.mapped_tag_id, t.name, s.created_at, s.updated_at
             FROM ai_suggested_tags s
             LEFT JOIN tags t ON t.id = s.mapped_tag_id
             WHERE s.status = ?1
             ORDER BY s.hit_count DESC, s.updated_at DESC
             LIMIT ?2",
        )?;
        for r in stmt.query_map(params![st, cap], map_row)? {
            out.push(r?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT s.id, s.suggested_name, s.group_hint, s.asset_ids_json, s.hit_count,
                    s.status, s.mapped_tag_id, t.name, s.created_at, s.updated_at
             FROM ai_suggested_tags s
             LEFT JOIN tags t ON t.id = s.mapped_tag_id
             ORDER BY CASE s.status WHEN 'pending' THEN 0 ELSE 1 END ASC,
                      s.hit_count DESC, s.updated_at DESC
             LIMIT ?1",
        )?;
        for r in stmt.query_map([cap], map_row)? {
            out.push(r?);
        }
    }
    Ok(out)
}

fn load_suggested_tag_by_id(conn: &Connection, id: &str) -> MiaoResult<SuggestedTagRecord> {
    conn.query_row(
        "SELECT s.id, s.suggested_name, s.group_hint, s.asset_ids_json, s.hit_count,
                s.status, s.mapped_tag_id, t.name, s.created_at, s.updated_at
         FROM ai_suggested_tags s
         LEFT JOIN tags t ON t.id = s.mapped_tag_id
         WHERE s.id = ?1",
        [id],
        |r| {
            let aids_raw: String = r.get(3)?;
            Ok(SuggestedTagRecord {
                id: r.get(0)?,
                suggested_name: r.get(1)?,
                group_hint: r.get(2)?,
                asset_ids: serde_json::from_str(&aids_raw).unwrap_or_default(),
                hit_count: r.get(4)?,
                status: r.get(5)?,
                mapped_tag_id: r.get(6)?,
                mapped_tag_name: r.get(7)?,
                created_at: r.get(8)?,
                updated_at: r.get(9)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| MiaoError::InvalidArgs(format!("建议标签记录 {id} 不存在")))
}

/// 采纳建议标签为正式标签，并为关联素材补打该标签（支持可选自定义标签名与分组）。
pub fn accept_suggested_tag(
    conn: &mut Connection,
    id: &str,
    custom_name: Option<&str>,
    group_name: Option<&str>,
) -> MiaoResult<SuggestedTagResolveResult> {
    super::util::with_savepoint_mut(conn, "sp_accept_suggested_tag", |tx| {
        let rec = load_suggested_tag_by_id(tx, id)?;
        let final_name = custom_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(rec.suggested_name.trim())
            .to_string();

        let tag_id = tags::find_or_create(tx, &final_name)?;
        if let Some(grp) = group_name.map(str::trim).filter(|s| !s.is_empty()) {
            tx.execute(
                "UPDATE tags SET group_name = ?2, updated_at = ?3 WHERE id = ?1",
                params![tag_id, grp, now_ms()],
            )?;
        }

        let (updated, batch_id) = apply_tag_to_assets_with_audit(
            tx,
            &rec.asset_ids,
            &final_name,
            &format!("采纳建议标签「{final_name}」"),
        )?;

        if !final_name.eq_ignore_ascii_case(&rec.suggested_name) {
            taxonomy::upsert_tag_alias(tx, &rec.suggested_name, &final_name)?;
        }

        tx.execute(
            "UPDATE ai_suggested_tags SET status = 'accepted', mapped_tag_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, tag_id, now_ms()],
        )?;

        Ok(SuggestedTagResolveResult {
            id: id.to_string(),
            action: "accept".into(),
            status: "accepted".into(),
            tag_id: Some(tag_id),
            tag_name: Some(final_name),
            updated_assets: updated,
            batch_id,
        })
    })
}

/// 将建议标签映射到已有正式标签：为关联素材打上目标标签，并把该同义词写入单库别名表。
pub fn map_suggested_tag(
    conn: &mut Connection,
    id: &str,
    target_tag_id: &str,
) -> MiaoResult<SuggestedTagResolveResult> {
    super::util::with_savepoint_mut(conn, "sp_map_suggested_tag", |tx| {
        let rec = load_suggested_tag_by_id(tx, id)?;
        let target_name: String = tx
            .query_row("SELECT name FROM tags WHERE id = ?1", [target_tag_id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| MiaoError::InvalidArgs(format!("目标正式标签 {target_tag_id} 不存在")))?;

        let (updated, batch_id) = apply_tag_to_assets_with_audit(
            tx,
            &rec.asset_ids,
            &target_name,
            &format!("将建议标签「{}」映射到「{target_name}」", rec.suggested_name),
        )?;

        taxonomy::upsert_tag_alias(tx, &rec.suggested_name, &target_name)?;

        tx.execute(
            "UPDATE ai_suggested_tags SET status = 'mapped', mapped_tag_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, target_tag_id, now_ms()],
        )?;

        Ok(SuggestedTagResolveResult {
            id: id.to_string(),
            action: "map".into(),
            status: "mapped".into(),
            tag_id: Some(target_tag_id.to_string()),
            tag_name: Some(target_name),
            updated_assets: updated,
            batch_id,
        })
    })
}

/// 忽略建议标签（后续同类未命中将不再重复弹窗骚扰）。
pub fn ignore_suggested_tag(conn: &Connection, id: &str) -> MiaoResult<SuggestedTagResolveResult> {
    let n = conn.execute(
        "UPDATE ai_suggested_tags SET status = 'ignored', updated_at = ?2 WHERE id = ?1",
        params![id, now_ms()],
    )?;
    if n == 0 {
        return Err(MiaoError::InvalidArgs(format!("建议标签记录 {id} 不存在")));
    }
    Ok(SuggestedTagResolveResult {
        id: id.to_string(),
        action: "ignore".into(),
        status: "ignored".into(),
        tag_id: None,
        tag_name: None,
        updated_assets: 0,
        batch_id: None,
    })
}

fn apply_tag_to_assets_with_audit(
    conn: &mut Connection,
    asset_ids: &[String],
    tag_name: &str,
    summary: &str,
) -> MiaoResult<(usize, Option<String>)> {
    if asset_ids.is_empty() {
        return Ok((0, None));
    }
    let before_snaps = asset_detail::load_meta_audit_snapshots(conn, asset_ids)?;
    let mut seen = HashSet::with_capacity(asset_ids.len());
    let valid_ids: Vec<String> = asset_ids
        .iter()
        .filter(|aid| before_snaps.contains_key(*aid) && seen.insert((*aid).clone()))
        .cloned()
        .collect();
    if valid_ids.is_empty() {
        return Ok((0, None));
    }
    let patch = AssetMetaPatch {
        add_tags: vec![tag_name.to_string()],
        ..Default::default()
    };
    let updated = asset_detail::update_meta(conn, &valid_ids, &patch)?;
    let after_snaps = asset_detail::load_meta_audit_snapshots(conn, &valid_ids)?;

    let mut ops = Vec::with_capacity(valid_ids.len());
    for aid in &valid_ids {
        let before_snap = before_snaps.get(aid).cloned().unwrap_or(Value::Null);
        let after_snap = after_snaps.get(aid).cloned().unwrap_or(Value::Null);
        ops.push(NewActionOp {
            op_type: "asset_meta_patch".into(),
            target_id: aid.clone(),
            before_json: before_snap,
            after_json: after_snap,
        });
    }
    let batch_id = if ops.is_empty() {
        None
    } else {
        Some(ai_audit::record_batch(
            conn,
            ActionSource::BuiltinAction,
            "TaxonomyReview",
            summary,
            ops.len(),
            &ops,
        )?)
    };
    Ok((updated, batch_id))
}

// ============================================================================
// 2. MCP / AI Diff 变更预览提案（ai_change_proposals）
// ============================================================================

/// 创建提案时接收的标准化操作输入。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "opType", rename_all = "snake_case")]
pub enum ProposalOpInput {
    #[serde(rename_all = "camelCase")]
    UpdateAssetMeta {
        asset_id: String,
        #[serde(default)]
        add_tags: Vec<String>,
        #[serde(default)]
        remove_tags: Vec<String>,
        #[serde(default)]
        rating: Option<i64>,
        #[serde(default)]
        note: Option<String>,
        #[serde(default = "default_note_mode")]
        note_mode: String,
        #[serde(default)]
        source_url: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    AssignFolders {
        asset_id: String,
        folder_ids: Vec<String>,
        #[serde(default = "default_assign_mode")]
        mode: String,
    },
    #[serde(rename_all = "camelCase")]
    RenameAsset {
        asset_id: String,
        new_file_name: String,
    },
    #[serde(rename_all = "camelCase")]
    CreateFolder {
        name: String,
        #[serde(default)]
        parent_id: Option<String>,
        #[serde(default)]
        color: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    ManageStack {
        action: String,
        #[serde(default)]
        stack_id: Option<String>,
        #[serde(default)]
        asset_ids: Vec<String>,
        #[serde(default)]
        cover_asset_id: Option<String>,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        title: Option<String>,
    },
}

fn default_note_mode() -> String {
    "append".into()
}

fn default_assign_mode() -> String {
    "add".into()
}

/// 持久化在 `ops_json` 中的单条标准化 Diff 条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalOpItem {
    pub index: usize,
    pub op_type: String,
    pub target_id: String,
    pub target_label: String,
    pub summary: String,
    pub before: Value,
    pub after: Value,
    pub payload: Value,
    #[serde(default)]
    pub blocked_tags: Vec<BlockedTag>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default = "default_true")]
    pub selected: bool,
}

fn default_true() -> bool {
    true
}

/// 变更预览提案主结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeProposal {
    pub id: String,
    pub source: ActionSource,
    pub client_name: String,
    pub title: String,
    pub summary: String,
    pub ops: Vec<ProposalOpItem>,
    pub affected_count: usize,
    pub status: String,
    pub batch_id: Option<String>,
    pub created_at: i64,
    pub resolved_at: Option<i64>,
}

/// 审批通过提交后的返回结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApproveProposalResult {
    pub proposal_id: String,
    pub status: String,
    pub applied_ops: usize,
    pub skipped_ops: usize,
    pub suggested_tags_queued: usize,
    pub batch_id: Option<String>,
    pub scopes: Vec<String>,
    pub affected_asset_ids: Vec<String>,
    pub errors: Vec<String>,
}

/// 校验并持久化一条 Diff 审批提案（执行只读库检查、受控词表硬过滤、目录与重名冲突预检）。
pub fn create_proposal(
    conn: &Connection,
    read_only: bool,
    source: ActionSource,
    client_name: &str,
    title: &str,
    summary: &str,
    inputs: &[ProposalOpInput],
) -> MiaoResult<ChangeProposal> {
    if read_only {
        return Err(MiaoError::InvalidArgs(
            "ERR_READ_ONLY: 当前素材库处于只读模式，禁止创建修改提案".into(),
        ));
    }
    if inputs.is_empty() {
        return Err(MiaoError::InvalidArgs("变更提案至少需要包含 1 条操作".into()));
    }

    let guard = TaxonomyGuard::load(conn)?;
    let mut items = Vec::with_capacity(inputs.len());
    let mut planned_folder_names: HashSet<(String, String)> = HashSet::new();
    let mut planned_renames: HashSet<String> = HashSet::new();

    for (idx, op) in inputs.iter().enumerate() {
        match op {
            ProposalOpInput::UpdateAssetMeta {
                asset_id,
                add_tags,
                remove_tags,
                rating,
                note,
                note_mode,
                source_url,
            } => {
                let mut warnings = Vec::new();
                let before_detail = asset_detail::asset_detail(conn, asset_id)?;
                let (label, before_tags, before_rating, before_note, before_src) =
                    if let Some(d) = &before_detail {
                        (
                            d.file_name.clone(),
                            d.tags.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                            d.rating,
                            d.note.clone(),
                            d.source_url.clone(),
                        )
                    } else {
                        warnings.push(format!("素材 {asset_id} 不存在或已移除"));
                        (asset_id.clone(), Vec::new(), 0, String::new(), String::new())
                    };

                let filtered = guard.filter_tags(add_tags);
                if !filtered.blocked.is_empty() {
                    let blocked_names: Vec<&str> =
                        filtered.blocked.iter().map(|b| b.name.as_str()).collect();
                    warnings.push(format!(
                        "受控词表已拦截 {} 个未定义新标签（提交后将转入建议标签池）：{}",
                        blocked_names.len(),
                        blocked_names.join("、")
                    ));
                }

                // 计算预期变更后的标签集与备注
                let remove_set: HashSet<String> =
                    remove_tags.iter().map(|t| t.trim().to_lowercase()).collect();
                let mut after_tags: Vec<String> = before_tags
                    .iter()
                    .filter(|t| !remove_set.contains(&t.to_lowercase()))
                    .cloned()
                    .collect();
                for t in &filtered.allowed {
                    if !after_tags.iter().any(|e| e.eq_ignore_ascii_case(t)) {
                        after_tags.push(t.clone());
                    }
                }
                let after_note = match note {
                    Some(incoming) => {
                        if note_mode.eq_ignore_ascii_case("replace") || before_note.trim().is_empty() {
                            incoming.clone()
                        } else {
                            format!("{}\n{}", before_note.trim_end(), incoming)
                        }
                    }
                    None => before_note.clone(),
                };
                let after_rating = rating.unwrap_or(before_rating);
                let after_src = source_url.clone().unwrap_or_else(|| before_src.clone());

                let mut parts = Vec::new();
                if !filtered.allowed.is_empty() {
                    parts.push(format!("+标签: {}", filtered.allowed.join(", ")));
                }
                if !remove_tags.is_empty() {
                    parts.push(format!("-标签: {}", remove_tags.join(", ")));
                }
                if let Some(r) = rating {
                    parts.push(format!("星标 → {r}"));
                }
                if note.is_some() {
                    parts.push("更新备注".into());
                }
                if source_url.is_some() {
                    parts.push("更新来源链接".into());
                }
                let op_summary = if parts.is_empty() {
                    if filtered.blocked.is_empty() {
                        "无有效字段变更".into()
                    } else {
                        format!("{} 个候选新标签待审核", filtered.blocked.len())
                    }
                } else {
                    parts.join(" · ")
                };

                items.push(ProposalOpItem {
                    index: idx,
                    op_type: "update_asset_meta".into(),
                    target_id: asset_id.clone(),
                    target_label: label,
                    summary: op_summary,
                    before: json!({
                        "tags": before_tags,
                        "rating": before_rating,
                        "note": before_note,
                        "sourceUrl": before_src,
                    }),
                    after: json!({
                        "tags": after_tags,
                        "rating": after_rating,
                        "note": after_note,
                        "sourceUrl": after_src,
                    }),
                    payload: json!({
                        "assetId": asset_id,
                        "addTags": filtered.allowed,
                        "removeTags": remove_tags,
                        "rating": rating,
                        "note": note,
                        "noteMode": note_mode,
                        "sourceUrl": source_url,
                    }),
                    blocked_tags: filtered.blocked,
                    warnings,
                    selected: before_detail.is_some(),
                });
            }
            ProposalOpInput::AssignFolders { asset_id, folder_ids, mode } => {
                let mut warnings = Vec::new();
                let before_detail = asset_detail::asset_detail(conn, asset_id)?;
                let label = before_detail
                    .as_ref()
                    .map(|d| d.file_name.clone())
                    .unwrap_or_else(|| asset_id.clone());
                if before_detail.is_none() {
                    warnings.push(format!("素材 {asset_id} 不存在或已移除"));
                }
                let parsed_mode = AssignMode::parse(mode)?;
                let prev_ids = folders::folders_of_asset(conn, asset_id).unwrap_or_default();
                let prev_names: Vec<String> = prev_ids
                    .iter()
                    .map(|fid| guard.folder_name(fid).unwrap_or(fid).to_string())
                    .collect();

                let mut valid_target_ids = Vec::new();
                for fid in folder_ids {
                    if guard.folder_exists(fid) {
                        valid_target_ids.push(fid.clone());
                    } else {
                        warnings.push(format!("目标目录 {fid} 不存在（严格受控模式不允许隐式建目录）"));
                    }
                }

                let next_ids: Vec<String> = match parsed_mode {
                    AssignMode::Add => {
                        let mut v = prev_ids.clone();
                        for f in &valid_target_ids {
                            if !v.contains(f) {
                                v.push(f.clone());
                            }
                        }
                        v
                    }
                    AssignMode::Replace => valid_target_ids.clone(),
                    AssignMode::Remove => prev_ids
                        .iter()
                        .filter(|f| !valid_target_ids.contains(f))
                        .cloned()
                        .collect(),
                };
                let next_names: Vec<String> = next_ids
                    .iter()
                    .map(|fid| guard.folder_name(fid).unwrap_or(fid).to_string())
                    .collect();

                items.push(ProposalOpItem {
                    index: idx,
                    op_type: "assign_folders".into(),
                    target_id: asset_id.clone(),
                    target_label: label,
                    summary: format!("目录归类 ({mode}) → {}", if next_names.is_empty() { "未分类".into() } else { next_names.join(" / ") }),
                    before: json!({ "folderIds": prev_ids, "folderNames": prev_names }),
                    after: json!({ "folderIds": next_ids, "folderNames": next_names, "mode": mode }),
                    payload: json!({
                        "assetId": asset_id,
                        "folderIds": valid_target_ids,
                        "mode": mode,
                    }),
                    blocked_tags: Vec::new(),
                    warnings,
                    selected: before_detail.is_some(),
                });
            }
            ProposalOpInput::RenameAsset { asset_id, new_file_name } => {
                let mut warnings = Vec::new();
                let trimmed = new_file_name.trim();
                let before_detail = asset_detail::asset_detail(conn, asset_id)?;
                let old_name = before_detail
                    .as_ref()
                    .map(|d| d.file_name.clone())
                    .unwrap_or_else(|| asset_id.clone());
                if before_detail.is_none() {
                    warnings.push(format!("素材 {asset_id} 不存在"));
                }
                if trimmed.is_empty() {
                    warnings.push("新文件名不能为空".into());
                } else {
                    let key = trimmed.to_lowercase();
                    if !planned_renames.insert(key) {
                        warnings.push(format!("提案内存在重名冲突：{trimmed}"));
                    }
                    // 检查同库目录下是否已有同名资产
                    let dup_cnt: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM assets WHERE file_name = ?1 COLLATE NOCASE AND id != ?2 AND is_trashed = 0",
                            params![trimmed, asset_id],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);
                    if dup_cnt > 0 {
                        warnings.push(format!("库中已存在同名文件「{trimmed}」"));
                    }
                }

                items.push(ProposalOpItem {
                    index: idx,
                    op_type: "rename_asset".into(),
                    target_id: asset_id.clone(),
                    target_label: old_name.clone(),
                    summary: format!("重命名：{old_name} → {trimmed}"),
                    before: json!({ "fileName": old_name }),
                    after: json!({ "fileName": trimmed }),
                    payload: json!({ "assetId": asset_id, "newFileName": trimmed }),
                    blocked_tags: Vec::new(),
                    warnings,
                    selected: before_detail.is_some() && !trimmed.is_empty(),
                });
            }
            ProposalOpInput::CreateFolder { name, parent_id, color } => {
                let mut warnings = Vec::new();
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    warnings.push("文件夹名称不能为空".into());
                }
                let parent_key = parent_id.clone().unwrap_or_default();
                if let Some(pid) = parent_id.as_deref().filter(|s| !s.is_empty()) {
                    if !guard.folder_exists(pid) {
                        warnings.push(format!("父目录 {pid} 不存在"));
                    }
                }
                if !planned_folder_names.insert((parent_key.clone(), trimmed.to_lowercase())) {
                    warnings.push(format!("提案内重复创建同级目录「{trimmed}」"));
                }
                let dup_cnt: i64 = match parent_id.as_deref().filter(|s| !s.is_empty()) {
                    Some(pid) => conn
                        .query_row(
                            "SELECT COUNT(*) FROM folders WHERE parent_id = ?1 AND name = ?2 COLLATE NOCASE",
                            params![pid, trimmed],
                            |r| r.get(0),
                        )
                        .unwrap_or(0),
                    None => conn
                        .query_row(
                            "SELECT COUNT(*) FROM folders WHERE parent_id IS NULL AND name = ?1 COLLATE NOCASE",
                            params![trimmed],
                            |r| r.get(0),
                        )
                        .unwrap_or(0),
                };
                if dup_cnt > 0 {
                    warnings.push(format!("同级已存在名为「{trimmed}」的目录"));
                }

                let parent_label = parent_id
                    .as_deref()
                    .and_then(|pid| guard.folder_name(pid))
                    .unwrap_or("根目录");
                items.push(ProposalOpItem {
                    index: idx,
                    op_type: "create_folder".into(),
                    target_id: parent_id.clone().unwrap_or_else(|| "root".into()),
                    target_label: trimmed.to_string(),
                    summary: format!("新建目录「{trimmed}」（父级：{parent_label}）"),
                    before: json!({ "exists": dup_cnt > 0 }),
                    after: json!({ "name": trimmed, "parentId": parent_id, "color": color }),
                    payload: json!({ "name": trimmed, "parentId": parent_id, "color": color }),
                    blocked_tags: Vec::new(),
                    warnings,
                    selected: !trimmed.is_empty() && dup_cnt == 0,
                });
            }
            ProposalOpInput::ManageStack {
                action,
                stack_id,
                asset_ids,
                cover_asset_id,
                kind,
                title: stack_title,
            } => {
                let act = action.trim().to_ascii_lowercase();
                let mut warnings = Vec::new();
                if !matches!(act.as_str(), "create" | "add" | "remove" | "dissolve" | "set_cover") {
                    warnings.push(format!("未知叠放操作: {action}"));
                }
                items.push(ProposalOpItem {
                    index: idx,
                    op_type: "manage_stack".into(),
                    target_id: stack_id
                        .clone()
                        .or_else(|| cover_asset_id.clone())
                        .or_else(|| asset_ids.first().cloned())
                        .unwrap_or_else(|| "stack".into()),
                    target_label: stack_title
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| format!("素材叠 ({act})")),
                    summary: format!("叠放操作 {act}（{} 项素材）", asset_ids.len()),
                    before: json!({ "stackId": stack_id }),
                    after: json!({
                        "action": act,
                        "assetIds": asset_ids,
                        "coverAssetId": cover_asset_id,
                        "title": stack_title,
                        "kind": kind.as_deref().unwrap_or("manual"),
                    }),
                    payload: json!({
                        "action": act,
                        "stackId": stack_id,
                        "assetIds": asset_ids,
                        "coverAssetId": cover_asset_id,
                        "kind": kind,
                        "title": stack_title,
                    }),
                    blocked_tags: Vec::new(),
                    warnings,
                    selected: true,
                });
            }
        }
    }

    let id = new_id();
    let now = now_ms();
    let affected_count = items.len();
    let final_title = if title.trim().is_empty() {
        format!("AI 批量整理提案（{} 项变更）", affected_count)
    } else {
        title.trim().to_string()
    };
    let final_summary = if summary.trim().is_empty() {
        format!("来自 {} 的 {} 条计划变更，等待审批确认", client_name, affected_count)
    } else {
        summary.trim().to_string()
    };

    let ops_json = serde_json::to_string(&items)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化提案操作失败: {e}")))?;

    conn.execute(
        "INSERT INTO ai_change_proposals
            (id, source, client_name, title, summary, ops_json, affected_cnt, status, batch_id, created_at, resolved_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', NULL, ?8, NULL)",
        params![
            id,
            source.as_str(),
            client_name,
            final_title,
            final_summary,
            ops_json,
            affected_count as i64,
            now
        ],
    )?;

    Ok(ChangeProposal {
        id,
        source,
        client_name: client_name.to_string(),
        title: final_title,
        summary: final_summary,
        ops: items,
        affected_count,
        status: "pending".into(),
        batch_id: None,
        created_at: now,
        resolved_at: None,
    })
}

/// 列出变更提案（支持按状态筛选，默认 pending 优先、时间倒序）。
pub fn list_proposals(
    conn: &Connection,
    status_filter: Option<&str>,
    limit: usize,
) -> MiaoResult<Vec<ChangeProposal>> {
    let cap = limit.clamp(1, 200) as i64;
    let mut out = Vec::new();
    if let Some(st) = status_filter.map(str::trim).filter(|s| !s.is_empty() && *s != "all") {
        let mut stmt = conn.prepare(
            "SELECT id, source, client_name, title, summary, ops_json, affected_cnt, status, batch_id, created_at, resolved_at
             FROM ai_change_proposals
             WHERE status = ?1
             ORDER BY created_at DESC, id DESC
             LIMIT ?2",
        )?;
        for r in stmt.query_map(params![st, cap], row_to_proposal)? {
            out.push(r?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT id, source, client_name, title, summary, ops_json, affected_cnt, status, batch_id, created_at, resolved_at
             FROM ai_change_proposals
             ORDER BY CASE status WHEN 'pending' THEN 0 ELSE 1 END ASC, created_at DESC, id DESC
             LIMIT ?1",
        )?;
        for r in stmt.query_map([cap], row_to_proposal)? {
            out.push(r?);
        }
    }
    Ok(out)
}

/// 按 ID 读取单条提案详情。
pub fn get_proposal(conn: &Connection, proposal_id: &str) -> MiaoResult<Option<ChangeProposal>> {
    conn.query_row(
        "SELECT id, source, client_name, title, summary, ops_json, affected_cnt, status, batch_id, created_at, resolved_at
         FROM ai_change_proposals WHERE id = ?1",
        [proposal_id],
        row_to_proposal,
    )
    .optional()
    .map_err(Into::into)
}

/// 审批通过并应用选中的 Diff 条目（全程记录 `ai_action_batches` 支持一键撤销，未命中词表的标签分流进 `ai_suggested_tags`）。
pub fn approve_proposal(
    conn: &mut Connection,
    proposal_id: &str,
    selected_indices: Option<&[usize]>,
    read_only: bool,
) -> MiaoResult<ApproveProposalResult> {
    if read_only {
        return Err(MiaoError::InvalidArgs(
            "ERR_READ_ONLY: 当前素材库处于只读模式，无法提交提案变更".into(),
        ));
    }
    let proposal = get_proposal(conn, proposal_id)?
        .ok_or_else(|| MiaoError::InvalidArgs(format!("提案 {proposal_id} 不存在")))?;
    if proposal.status != "pending" {
        return Err(MiaoError::InvalidArgs(format!(
            "提案 {proposal_id} 当前状态为 {}，无法重复提交",
            proposal.status
        )));
    }

    let selected_set: Option<HashSet<usize>> =
        selected_indices.map(|slice| slice.iter().copied().collect());

    let guard = TaxonomyGuard::load(conn)?;
    let mut audit_ops: Vec<NewActionOp> = Vec::new();
    let mut scopes_set: HashSet<String> = HashSet::new();
    let mut touched_assets: Vec<String> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut applied_ops = 0usize;
    let mut skipped_ops = 0usize;
    let mut suggested_tags_queued = 0usize;
    let mut renamed_disk_files: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
    let mut created_folder_ids: Vec<String> = Vec::new();

    // 提案全量审批包裹在单一 SAVEPOINT 事务中，任一未捕获错误整体回滚，并对已执行的磁盘重命名做逆序补偿
    conn.execute_batch("SAVEPOINT approve_proposal;")?;
    let tx_res: MiaoResult<Option<String>> = (|| {
        for item in &proposal.ops {
        let is_chosen = match &selected_set {
            Some(set) => set.contains(&item.index),
            None => item.selected,
        };
        if !is_chosen {
            skipped_ops += 1;
            continue;
        }

        match item.op_type.as_str() {
            "update_asset_meta" => {
                let aid = item.payload.get("assetId").and_then(Value::as_str).unwrap_or("");
                if aid.is_empty() {
                    skipped_ops += 1;
                    continue;
                }
                // 提交前再次经过 TaxonomyGuard 实时校验，确保词表变更即时生效
                let raw_add: Vec<String> = item
                    .payload
                    .get("addTags")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                    .unwrap_or_default();
                let filtered = guard.filter_tags(&raw_add);

                // 同时把预检与实时拦截到的新标签写入建议池
                let mut to_queue = item.blocked_tags.clone();
                to_queue.extend(filtered.blocked);
                suggested_tags_queued += record_suggested_tags(conn, aid, &to_queue)?;

                let remove_tags: Vec<String> = item
                    .payload
                    .get("removeTags")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                    .unwrap_or_default();
                let rating = item.payload.get("rating").and_then(Value::as_i64);
                let note = item.payload.get("note").and_then(Value::as_str).map(str::to_string);
                let note_mode =
                    item.payload.get("noteMode").and_then(Value::as_str).unwrap_or("append");
                let source_url =
                    item.payload.get("sourceUrl").and_then(Value::as_str).map(str::to_string);

                let Some(before) = asset_detail::asset_detail(conn, aid)? else {
                    errors.push(format!("素材 {aid} 已不存在"));
                    skipped_ops += 1;
                    continue;
                };
                let before_snap = json!({
                    "rating": before.rating,
                    "note": before.note,
                    "sourceUrl": before.source_url,
                    "tags": before.tags.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                });
                let computed_note = note.as_ref().map(|incoming| {
                    if note_mode.eq_ignore_ascii_case("replace") || before.note.trim().is_empty() {
                        incoming.clone()
                    } else {
                        format!("{}\n{}", before.note.trim_end(), incoming)
                    }
                });
                let patch = AssetMetaPatch {
                    rating,
                    note: computed_note,
                    source_url,
                    add_tags: filtered.allowed,
                    remove_tags,
                };
                if !patch.is_empty() {
                    asset_detail::update_meta(conn, &[aid.to_string()], &patch)?;
                    let after = asset_detail::asset_detail(conn, aid)?;
                    let after_snap = after
                        .as_ref()
                        .map(|a| {
                            json!({
                                "rating": a.rating,
                                "note": a.note,
                                "sourceUrl": a.source_url,
                                "tags": a.tags.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                            })
                        })
                        .unwrap_or(Value::Null);
                    audit_ops.push(NewActionOp {
                        op_type: "asset_meta_patch".into(),
                        target_id: aid.to_string(),
                        before_json: before_snap,
                        after_json: after_snap,
                    });
                    scopes_set.insert("assets".into());
                    scopes_set.insert("tags".into());
                    touched_assets.push(aid.to_string());
                }
                applied_ops += 1;
            }
            "assign_folders" => {
                let aid = item.payload.get("assetId").and_then(Value::as_str).unwrap_or("");
                let fids: Vec<String> = item
                    .payload
                    .get("folderIds")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                    .unwrap_or_default();
                let mode_str = item.payload.get("mode").and_then(Value::as_str).unwrap_or("add");
                let mode = AssignMode::parse(mode_str)?;
                let prev = folders::folders_of_asset(conn, aid)?;
                asset_ops::assign_folders(conn, &[aid.to_string()], &fids, mode)?;
                audit_ops.push(NewActionOp {
                    op_type: "asset_folder_assign".into(),
                    target_id: aid.to_string(),
                    before_json: json!({ "folderIds": prev }),
                    after_json: json!({ "mode": mode_str, "folderIds": fids }),
                });
                scopes_set.insert("assets".into());
                scopes_set.insert("folders".into());
                touched_assets.push(aid.to_string());
                applied_ops += 1;
            }
            "rename_asset" => {
                let aid = item.payload.get("assetId").and_then(Value::as_str).unwrap_or("");
                let new_name = item.payload.get("newFileName").and_then(Value::as_str).unwrap_or("");
                let snap_old_name = item.before.get("fileName").and_then(Value::as_str).unwrap_or("");
                let live_row: Option<(String, std::path::PathBuf)> = conn
                    .query_row(
                        "SELECT a.file_name, r.root_path, a.rel_path
                         FROM assets a JOIN library_roots r ON r.id = a.root_id
                         WHERE a.id = ?1",
                        [aid],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                asset_ctx::join_root_rel(
                                    &r.get::<_, String>(1)?,
                                    &r.get::<_, String>(2)?,
                                ),
                            ))
                        },
                    )
                    .optional()?;
                let old_name = live_row
                    .as_ref()
                    .map(|(n, _)| n.as_str())
                    .unwrap_or(snap_old_name);
                let old_abs = live_row.as_ref().map(|(_, p)| p.clone());
                match asset_ctx::rename_assets(conn, &[aid.to_string()], false, new_name, "", 1) {
                    Ok(rep) if rep.renamed > 0 => {
                        let actual_new_name = rep
                            .items
                            .first()
                            .map(|it| it.file_name.clone())
                            .unwrap_or_else(|| new_name.to_string());
                        if let (Some(prev), Some(first)) = (old_abs, rep.items.first()) {
                            let next = std::path::PathBuf::from(&first.abs_path);
                            if prev != next {
                                renamed_disk_files.push((prev, next));
                            }
                        }
                        audit_ops.push(NewActionOp {
                            op_type: "asset_rename".into(),
                            target_id: aid.to_string(),
                            before_json: json!({ "fileName": old_name }),
                            after_json: json!({ "fileName": actual_new_name }),
                        });
                        scopes_set.insert("assets".into());
                        touched_assets.push(aid.to_string());
                        applied_ops += 1;
                    }
                    Ok(rep) => {
                        errors.extend(rep.errors);
                        skipped_ops += 1;
                    }
                    Err(e) => {
                        errors.push(format!("重命名 {aid} 失败: {e}"));
                        skipped_ops += 1;
                    }
                }
            }
            "create_folder" => {
                let name = item.payload.get("name").and_then(Value::as_str).unwrap_or("");
                let parent_id = item.payload.get("parentId").and_then(Value::as_str);
                let color = item.payload.get("color").and_then(Value::as_str);
                match folders::create(conn, parent_id, name) {
                    Ok(mut f) => {
                        if let Some(c) = color.map(str::trim).filter(|s| !s.is_empty()) {
                            let _ = folders::set_color(conn, &f.id, Some(c)).map(|v| f.color = v);
                        }
                        created_folder_ids.push(f.id.clone());
                        audit_ops.push(NewActionOp {
                            op_type: "folder_create".into(),
                            target_id: f.id.clone(),
                            before_json: json!({ "existed": false }),
                            after_json: json!({ "id": f.id, "name": f.name, "parentId": f.parent_id }),
                        });
                        scopes_set.insert("folders".into());
                        applied_ops += 1;
                    }
                    Err(e) => {
                        errors.push(format!("新建目录「{name}」失败: {e}"));
                        skipped_ops += 1;
                    }
                }
            }
            "manage_stack" => {
                let act = item.payload.get("action").and_then(Value::as_str).unwrap_or("create");
                let stack_id = item.payload.get("stackId").and_then(Value::as_str);
                let asset_ids: Vec<String> = item
                    .payload
                    .get("assetIds")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                    .unwrap_or_default();
                let cover = item.payload.get("coverAssetId").and_then(Value::as_str);
                let title = item.payload.get("title").and_then(Value::as_str).unwrap_or("");
                let kind_str = item.payload.get("kind").and_then(Value::as_str).unwrap_or("manual");

                let stack_res: MiaoResult<()> = match act {
                    "create" => {
                        let k = StackKind::parse(kind_str)?;
                        let before_snap =
                            stacks::snapshot_stacks_for_mutation(conn, &[], &asset_ids)?;
                        let info = stacks::create_stack(conn, k, title, &asset_ids, cover)?;
                        audit_ops.push(NewActionOp {
                            op_type: "stack_create".into(),
                            target_id: info.id.clone(),
                            before_json: before_snap,
                            after_json: json!({ "stackId": info.id, "assetIds": asset_ids }),
                        });
                        Ok(())
                    }
                    "add" => {
                        let sid = stack_id
                            .ok_or_else(|| MiaoError::InvalidArgs("manage_stack.add 缺少 stackId".into()))?;
                        let before_snap =
                            stacks::snapshot_stacks_for_mutation(conn, &[sid], &asset_ids)?;
                        stacks::add_assets_to_stack(conn, sid, &asset_ids)?;
                        audit_ops.push(NewActionOp {
                            op_type: "stack_add".into(),
                            target_id: sid.to_string(),
                            before_json: before_snap,
                            after_json: json!({ "assetIds": asset_ids }),
                        });
                        Ok(())
                    }
                    "remove" => {
                        let explicit: Vec<&str> = stack_id.into_iter().collect();
                        let before_snap =
                            stacks::snapshot_stacks_for_mutation(conn, &explicit, &asset_ids)?;
                        let removed = stacks::remove_assets_from_stacks(conn, &asset_ids)?;
                        audit_ops.push(NewActionOp {
                            op_type: "stack_remove".into(),
                            target_id: stack_id.unwrap_or("batch").to_string(),
                            before_json: before_snap,
                            after_json: json!({ "removed": removed }),
                        });
                        Ok(())
                    }
                    "dissolve" => {
                        let sid = stack_id
                            .ok_or_else(|| MiaoError::InvalidArgs("manage_stack.dissolve 缺少 stackId".into()))?;
                        let before_snap =
                            stacks::snapshot_stacks_for_mutation(conn, &[sid], &[])?;
                        let dissolved = stacks::dissolve_stack(conn, sid)?;
                        audit_ops.push(NewActionOp {
                            op_type: "stack_dissolve".into(),
                            target_id: sid.to_string(),
                            before_json: before_snap,
                            after_json: json!({ "dissolved": dissolved }),
                        });
                        Ok(())
                    }
                    "set_cover" => {
                        let sid = stack_id
                            .ok_or_else(|| MiaoError::InvalidArgs("manage_stack.set_cover 缺少 stackId".into()))?;
                        let cid = cover.ok_or_else(|| {
                            MiaoError::InvalidArgs("manage_stack.set_cover 缺少 coverAssetId".into())
                        })?;
                        let before_snap =
                            stacks::snapshot_stacks_for_mutation(conn, &[sid], &[])?;
                        stacks::set_stack_cover(conn, sid, cid)?;
                        audit_ops.push(NewActionOp {
                            op_type: "stack_set_cover".into(),
                            target_id: sid.to_string(),
                            before_json: before_snap,
                            after_json: json!({ "coverAssetId": cid }),
                        });
                        Ok(())
                    }
                    other => Err(MiaoError::InvalidArgs(format!("未知叠放动作: {other}"))),
                };

                match stack_res {
                    Ok(()) => {
                        scopes_set.insert("assets".into());
                        touched_assets.extend(asset_ids);
                        applied_ops += 1;
                    }
                    Err(e) => {
                        errors.push(e.to_string());
                        skipped_ops += 1;
                    }
                }
            }
            other => {
                errors.push(format!("不支持的提案操作类型: {other}"));
                skipped_ops += 1;
            }
        }
    }

        let batch_id = if audit_ops.is_empty() {
            None
        } else {
            Some(ai_audit::record_batch(
                conn,
                proposal.source,
                &proposal.client_name,
                &format!("审批通过：{}", proposal.title),
                audit_ops.len(),
                &audit_ops,
            )?)
        };

        let now = now_ms();
        conn.execute(
            "UPDATE ai_change_proposals
             SET status = 'approved', batch_id = ?2, resolved_at = ?3
             WHERE id = ?1",
            params![proposal_id, batch_id, now],
        )?;
        Ok(batch_id)
    })();

    let batch_id = match tx_res {
        Ok(bid) => {
            conn.execute_batch("RELEASE SAVEPOINT approve_proposal;")?;
            if !created_folder_ids.is_empty() {
                if let Some(db_path) = conn
                    .path()
                    .map(str::trim)
                    .filter(|p| !p.is_empty() && *p != ":memory:")
                    .map(std::path::PathBuf::from)
                {
                    for fid in &created_folder_ids {
                        let _ = super::indexed_fs::sync_folder_create_disk(conn, &db_path, fid);
                    }
                }
            }
            bid
        }
        Err(e) => {
            let _ = conn.execute_batch(
                "ROLLBACK TO SAVEPOINT approve_proposal; RELEASE SAVEPOINT approve_proposal;",
            );
            for (old_abs, new_abs) in renamed_disk_files.into_iter().rev() {
                crate::watcher::suppress_path(&new_abs);
                crate::watcher::suppress_path(&old_abs);
                let same_ci = old_abs
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&new_abs.to_string_lossy());
                if new_abs.is_file() && (!old_abs.exists() || same_ci) {
                    let _ = std::fs::rename(&new_abs, &old_abs);
                }
            }
            return Err(e);
        }
    };

    // 去重资产 ID
    let mut seen_a = HashSet::new();
    touched_assets.retain(|a| seen_a.insert(a.clone()));
    let scopes: Vec<String> = scopes_set.into_iter().collect();

    Ok(ApproveProposalResult {
        proposal_id: proposal_id.to_string(),
        status: "approved".into(),
        applied_ops,
        skipped_ops,
        suggested_tags_queued,
        batch_id,
        scopes,
        affected_asset_ids: touched_assets,
        errors,
    })
}

/// 拒绝指定变更提案（不修改任何素材/目录数据）。
pub fn reject_proposal(conn: &Connection, proposal_id: &str) -> MiaoResult<ChangeProposal> {
    let now = now_ms();
    let n = conn.execute(
        "UPDATE ai_change_proposals
         SET status = 'rejected', resolved_at = ?2
         WHERE id = ?1 AND status = 'pending'",
        params![proposal_id, now],
    )?;
    if n == 0 {
        return Err(MiaoError::InvalidArgs(format!(
            "提案 {proposal_id} 不存在或已处理"
        )));
    }
    get_proposal(conn, proposal_id)?
        .ok_or_else(|| MiaoError::InvalidArgs(format!("提案 {proposal_id} 读取失败")))
}

/// 辅助统计：当前待审提案数与待审建议标签数（供侧边栏角标展示）。
pub fn pending_review_counts(conn: &Connection) -> MiaoResult<HashMap<&'static str, usize>> {
    let proposals: i64 = conn.query_row(
        "SELECT COUNT(*) FROM ai_change_proposals WHERE status = 'pending'",
        [],
        |r| r.get(0),
    )?;
    let suggested: i64 = conn.query_row(
        "SELECT COUNT(*) FROM ai_suggested_tags WHERE status = 'pending'",
        [],
        |r| r.get(0),
    )?;
    let mut map = HashMap::new();
    map.insert("pendingProposals", proposals.max(0) as usize);
    map.insert("pendingSuggestedTags", suggested.max(0) as usize);
    Ok(map)
}

fn row_to_proposal(r: &rusqlite::Row<'_>) -> rusqlite::Result<ChangeProposal> {
    let src_raw: String = r.get(1)?;
    let ops_raw: String = r.get(5)?;
    let ops: Vec<ProposalOpItem> = serde_json::from_str(&ops_raw).unwrap_or_default();
    Ok(ChangeProposal {
        id: r.get(0)?,
        source: ActionSource::parse(&src_raw).unwrap_or(ActionSource::BuiltinAction),
        client_name: r.get(2)?,
        title: r.get(3)?,
        summary: r.get(4)?,
        ops,
        affected_count: r.get::<_, i64>(6).unwrap_or(0).max(0) as usize,
        status: r.get(7)?,
        batch_id: r.get(8)?,
        created_at: r.get(9)?,
        resolved_at: r.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{migrate, Db, OpenMode};
    use tempfile::TempDir;

    fn setup_db() -> (TempDir, Db) {
        let tmp = TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("prop.db"), OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        db.conn()
            .execute(
                "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
                 VALUES ('r1', 'main', ?1, 'managed', 0, 1, 1)",
                [tmp.path().to_string_lossy().as_ref()],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash, natural_width, natural_height, aspect_ratio, rating, mtime_ms, imported_at, updated_at)
                 VALUES ('a1', 'r1', 'hero.png', 'hero.png', 'png', 1024, 'h1', 800, 600, 1.33, 0, 1, 1, 1)",
                [],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash, natural_width, natural_height, aspect_ratio, rating, mtime_ms, imported_at, updated_at)
                 VALUES ('a2', 'r1', 'bg.png', 'bg.png', 'png', 1024, 'h2', 800, 600, 1.33, 0, 1, 1, 1)",
                [],
            )
            .unwrap();
        tags::find_or_create(db.conn(), "赛博朋克").unwrap();
        (tmp, db)
    }

    #[test]
    fn proposal_filters_taxonomy_and_applies_selected_subset_with_undo_batch() {
        let (_tmp, mut db) = setup_db();

        let prop = create_proposal(
            db.conn(),
            false,
            ActionSource::McpHttp,
            "Cursor",
            "整理赛博素材",
            "打标并建目录",
            &[
                ProposalOpInput::UpdateAssetMeta {
                    asset_id: "a1".into(),
                    add_tags: vec!["赛博朋克".into(), "霓虹幻觉新标".into()],
                    remove_tags: Vec::new(),
                    rating: Some(5),
                    note: Some("精选主图".into()),
                    note_mode: "append".into(),
                    source_url: None,
                },
                ProposalOpInput::CreateFolder {
                    name: "AI精选".into(),
                    parent_id: None,
                    color: Some("#FF5A1F".into()),
                },
            ],
        )
        .unwrap();

        assert_eq!(prop.status, "pending");
        assert_eq!(prop.ops.len(), 2);
        assert_eq!(prop.ops[0].blocked_tags.len(), 1);
        assert_eq!(prop.ops[0].blocked_tags[0].name, "霓虹幻觉新标");

        // 仅勾选第 0 项提交（跳过第 1 项建目录）
        let res = approve_proposal(db.conn_mut(), &prop.id, Some(&[0]), false).unwrap();
        assert_eq!(res.applied_ops, 1);
        assert_eq!(res.skipped_ops, 1);
        assert_eq!(res.suggested_tags_queued, 1);
        assert!(res.batch_id.is_some());

        // a1 应当只有受控词表中的「赛博朋克」，未命中标签绝不写入 tags 表
        let d1 = asset_detail::asset_detail(db.conn(), "a1").unwrap().unwrap();
        assert_eq!(d1.rating, 5);
        assert_eq!(d1.tags.len(), 1);
        assert_eq!(d1.tags[0].name, "赛博朋克");

        // 新建目录因未勾选未被创建
        assert!(crate::db::query::folder_tree(db.conn()).unwrap().is_empty());

        // 未命中标签进入了建议标签池，并可一键采纳为正式标签
        let suggested = list_suggested_tags(db.conn(), Some("pending"), 20).unwrap();
        assert_eq!(suggested.len(), 1);
        assert_eq!(suggested[0].suggested_name, "霓虹幻觉新标");

        let acc = accept_suggested_tag(db.conn_mut(), &suggested[0].id, None, Some("风格")).unwrap();
        assert_eq!(acc.status, "accepted");
        assert_eq!(acc.updated_assets, 1);

        let d1_after = asset_detail::asset_detail(db.conn(), "a1").unwrap().unwrap();
        assert_eq!(d1_after.tags.len(), 2);
    }

    #[test]
    fn map_suggested_tag_persists_alias_and_reject_proposal_leaves_db_clean() {
        let (_tmp, mut db) = setup_db();
        let cyber_id = tags::find_or_create(db.conn(), "赛博朋克").unwrap();

        record_suggested_tags(
            db.conn(),
            "a2",
            &[BlockedTag { name: "CyberStyle".into(), group_hint: "风格".into() }],
        )
        .unwrap();
        let pending = list_suggested_tags(db.conn(), Some("pending"), 10).unwrap();
        let mapped = map_suggested_tag(db.conn_mut(), &pending[0].id, &cyber_id).unwrap();
        assert_eq!(mapped.status, "mapped");
        assert_eq!(mapped.updated_assets, 1);

        // 映射后再次经过 TaxonomyGuard 应自动命中「赛博朋克」
        let guard = TaxonomyGuard::load(db.conn()).unwrap();
        let check = guard.filter_tags(&["CyberStyle".into()]);
        assert_eq!(check.allowed, vec!["赛博朋克"]);
        assert!(check.blocked.is_empty());

        // 拒绝提案不改变资产
        let prop = create_proposal(
            db.conn(),
            false,
            ActionSource::McpHttp,
            "Claude",
            "测试拒绝",
            "",
            &[ProposalOpInput::UpdateAssetMeta {
                asset_id: "a2".into(),
                add_tags: Vec::new(),
                remove_tags: Vec::new(),
                rating: Some(1),
                note: None,
                note_mode: "append".into(),
                source_url: None,
            }],
        )
        .unwrap();
        let rej = reject_proposal(db.conn(), &prop.id).unwrap();
        assert_eq!(rej.status, "rejected");
        assert_eq!(asset_detail::asset_detail(db.conn(), "a2").unwrap().unwrap().rating, 0);
    }

    #[test]
    fn approve_proposal_rolls_back_disk_rename_on_error_and_syncs_indexed_folder_create() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("prop_idx.db");
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        let root_str = tmp.path().to_string_lossy().replace('\\', "/");
        db.conn()
            .execute(
                "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
                 VALUES ('r1', 'indexed', ?1, 'indexed', 0, 1, 1)",
                [root_str.as_str()],
            )
            .unwrap();
        let orig_file = tmp.path().join("hero.png");
        std::fs::write(&orig_file, b"png-bytes").unwrap();
        db.conn()
            .execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash, natural_width, natural_height, aspect_ratio, rating, mtime_ms, imported_at, updated_at)
                 VALUES ('a1', 'r1', 'hero.png', 'hero.png', 'png', 9, 'h1', 8, 8, 1.0, 0, 1, 1, 1)",
                [],
            )
            .unwrap();

        // 1) 提案中第 0 步磁盘重命名成功，第 1 步指向不存在的 folderId 导致 SAVEPOINT 回滚：磁盘文件必须逆序补偿回原名
        let bad_prop = create_proposal(
            db.conn(),
            false,
            ActionSource::McpHttp,
            "Test",
            "原子回滚测试",
            "",
            &[
                ProposalOpInput::RenameAsset {
                    asset_id: "a1".into(),
                    new_file_name: "hero_renamed.png".into(),
                },
                ProposalOpInput::AssignFolders {
                    asset_id: "a1".into(),
                    folder_ids: vec!["non_existent_folder_id".into()],
                    mode: "add".into(),
                },
            ],
        )
        .unwrap();
        assert!(approve_proposal(db.conn_mut(), &bad_prop.id, None, false).is_err());
        assert!(orig_file.is_file(), "SAVEPOINT 回滚后原磁盘文件必须补偿恢复");
        assert!(
            !tmp.path().join("hero_renamed.png").exists(),
            "SAVEPOINT 回滚后不得残留重命名后的孤儿文件"
        );

        // 2) 索引库审批 CreateFolder 后应同步在磁盘创建真实目录
        let folder_prop = create_proposal(
            db.conn(),
            false,
            ActionSource::McpHttp,
            "Test",
            "索引建目录",
            "",
            &[ProposalOpInput::CreateFolder {
                name: "新参考目录".into(),
                parent_id: None,
                color: None,
            }],
        )
        .unwrap();
        let ok = approve_proposal(db.conn_mut(), &folder_prop.id, None, false).unwrap();
        assert_eq!(ok.applied_ops, 1);
        assert!(
            tmp.path().join("新参考目录").is_dir(),
            "索引库审批 CreateFolder 后必须在磁盘创建对应目录"
        );

        // 3) 审批无后缀 rename_asset 与 manage_stack(dissolve) 均必须记录精确落盘文件名与可撤销审计日志
        db.conn()
            .execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash, natural_width, natural_height, aspect_ratio, rating, mtime_ms, imported_at, updated_at)
                 VALUES ('a2', 'r1', 'sub.png', 'sub.png', 'png', 9, 'h2', 8, 8, 1.0, 0, 1, 1, 1)",
                [],
            )
            .unwrap();
        let st = stacks::create_stack(
            db.conn(),
            StackKind::Manual,
            "提案叠",
            &["a1".into(), "a2".into()],
            Some("a1"),
        )
        .unwrap();
        let stack_prop = create_proposal(
            db.conn(),
            false,
            ActionSource::McpHttp,
            "Test",
            "改名与解叠审计",
            "",
            &[
                ProposalOpInput::RenameAsset {
                    asset_id: "a1".into(),
                    new_file_name: "主视觉 v2.0".into(),
                },
                ProposalOpInput::ManageStack {
                    action: "dissolve".into(),
                    stack_id: Some(st.id.clone()),
                    asset_ids: Vec::new(),
                    cover_asset_id: None,
                    kind: None,
                    title: None,
                },
            ],
        )
        .unwrap();
        let approved = approve_proposal(db.conn_mut(), &stack_prop.id, None, false).unwrap();
        let bid = approved.batch_id.expect("manage_stack 与 rename 必须生成可撤销 batch_id");
        let (_, recorded_ops) = ai_audit::load_batch_with_ops(db.conn(), &bid).unwrap().unwrap();
        assert_eq!(recorded_ops.len(), 2);
        // load_batch_with_ops 按 seq DESC 返回：seq=1 为 stack_dissolve，seq=0 为 asset_rename
        assert_eq!(recorded_ops[0].op_type, "stack_dissolve");
        assert!(recorded_ops[0].before_json["stacks"].is_array());
        assert_eq!(recorded_ops[1].op_type, "asset_rename");
        assert_eq!(
            recorded_ops[1].after_json["fileName"].as_str(),
            Some("主视觉 v2.0.png"),
            "after_json 必须记录补齐扩展名后的真实落盘文件名"
        );
    }
}
