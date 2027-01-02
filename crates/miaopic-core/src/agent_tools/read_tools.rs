//! 统一工具层：只读查询类工具实现（L1 元信息、实时 UI 上下文、白板与批注读取）。

use serde::Deserialize;
use serde_json::{json, Value};

use crate::board;
use crate::db::{
    annotations, asset_detail, embeddings, lineage, plugin_store, pool, query, smart_folders, tags,
};
use crate::error::{MiaoError, MiaoResult};
use crate::search::{self, SearchRequest};

use super::{AgentPermissionTier, ToolContext, ToolOutput};

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct OverviewArgs {
    include_folders: Option<bool>,
    top_tags_limit: Option<usize>,
}

pub fn get_library_overview(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: OverviewArgs = serde_json::from_value(args).unwrap_or_default();
    let include_folders = p.include_folders.unwrap_or(true);
    let top_tags_limit = p.top_tags_limit.unwrap_or(30).clamp(1, 200);

    let data = pool::with_ro(db_path, |db| {
        let conn = db.conn();
        let info = query::library_info(conn)?;
        let counts = query::library_counts(conn)?;
        let mut all_tags = tags::list_tags(conn)?;
        all_tags.sort_by(|a, b| b.asset_count.cmp(&a.asset_count).then_with(|| a.name.cmp(&b.name)));
        all_tags.truncate(top_tags_limit);
        let boards = board::list_boards(conn, None)?;
        let smarts = smart_folders::list(conn)?;
        let folders = if include_folders { Some(query::folder_tree(conn)?) } else { None };
        Ok(json!({
            "readOnly": ctx.read_only,
            "library": info,
            "counts": {
                "all": counts.all,
                "orphans": counts.orphans,
                "untagged": counts.untagged,
                "trashed": counts.trashed,
                "boards": boards.len(),
                "smartFolders": smarts.len(),
            },
            "topTags": all_tags,
            "folders": folders,
        }))
    })?;
    Ok(ToolOutput::json(data))
}

pub fn get_ui_context(ctx: &ToolContext<'_>) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    Ok(ToolOutput::json(serde_json::to_value(ctx.ui_context).unwrap_or_else(|_| json!({}))))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct SearchArgs {
    query_text: Option<String>,
    similar_to_asset_id: Option<String>,
    folder_id: Option<String>,
    tag_ids: Vec<String>,
    min_rating: Option<i64>,
    color_hex: Option<String>,
    color_tolerance: Option<f64>,
    only_orphans: Option<bool>,
    untagged: Option<bool>,
    limit: Option<i64>,
    offset: Option<i64>,
}

pub fn search_assets(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: SearchArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("search_assets 参数错误: {e}")))?;

    let limit = p.limit.unwrap_or(40).clamp(1, 100);
    let offset = p.offset.unwrap_or(0).max(0);
    let folder_id = p.folder_id.filter(|s| !s.trim().is_empty());

    // 若提供 colorHex，自动拼入 Omni-Bar 的 C= 指令统一走 CIELAB 检索
    let mut query_parts = Vec::new();
    if let Some(qt) = p.query_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        query_parts.push(qt.to_string());
    }
    if let Some(hex) = p.color_hex.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let clean = hex.trim_start_matches('#');
        if let Some(tol) = p.color_tolerance {
            query_parts.push(format!("C=#{clean}~{}", tol.clamp(1.0, 100.0).round() as i64));
        } else {
            query_parts.push(format!("C=#{clean}"));
        }
    }

    let combined_query = query_parts.join(" ");

    let data = pool::with_ro(db_path, |db| {
        let conn = db.conn();
        // 若指定 similarToAssetId 且已有语义向量，优先执行语义余弦 KNN（支持叠加 Omni-Bar 过滤）
        if let Some(sim_id) = p.similar_to_asset_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if let Some((mk, vec)) = embeddings::get_embedding(conn, sim_id)? {
                let cand: Option<std::collections::HashSet<String>> = if !combined_query.is_empty() {
                    let sr = search::search(
                        conn,
                        &SearchRequest {
                            query_text: combined_query.clone(),
                            current_folder_id: folder_id.clone(),
                            limit: Some(500),
                            offset: Some(0),
                            ..Default::default()
                        },
                    )?;
                    Some(sr.cards.into_iter().map(|c| c.id).collect())
                } else {
                    None
                };
                let hits = embeddings::search_knn_cosine(
                    conn,
                    &vec,
                    Some(&mk),
                    cand.as_ref(),
                    Some(sim_id),
                    limit as usize,
                )?;
                let ids: Vec<String> = hits.iter().map(|h| h.asset_id.clone()).collect();
                let cards = query::query_assets_by_ids(conn, &ids)?;
                return Ok(json!({
                    "total": cards.len(),
                    "limit": limit,
                    "offset": 0,
                    "semanticMode": true,
                    "items": cards,
                }));
            }
        }

        let (total, items) = if !combined_query.is_empty() {
            let sr = search::search(
                conn,
                &SearchRequest {
                    query_text: combined_query.clone(),
                    current_folder_id: folder_id.clone(),
                    limit: Some(limit),
                    offset: Some(offset),
                    ..Default::default()
                },
            )?;
            (sr.total, sr.cards)
        } else {
            let q = query::AssetQuery {
                folder_id: folder_id.clone(),
                tag_ids: p.tag_ids.clone(),
                min_rating: p.min_rating.unwrap_or(0),
                only_orphans: p.only_orphans.unwrap_or(false),
                untagged: p.untagged.unwrap_or(false),
                limit: Some(limit),
                offset: Some(offset),
                ..Default::default()
            };
            let total = query::count_assets(conn, &q)?;
            let cards = query::query_assets(conn, &q)?;
            (total, cards)
        };

        Ok(json!({
            "total": total,
            "limit": limit,
            "offset": offset,
            "items": items,
        }))
    })?;
    Ok(ToolOutput::json(data))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssetIdsArgs {
    asset_ids: Vec<String>,
}

pub fn get_asset_details(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: AssetIdsArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("get_asset_details 参数错误: {e}")))?;
    if p.asset_ids.is_empty() || p.asset_ids.len() > 50 {
        return Err(MiaoError::InvalidArgs("assetIds 数量需在 1..=50 之间".into()));
    }

    let data = pool::with_ro(db_path, |db| {
        let conn = db.conn();
        let mut results = Vec::with_capacity(p.asset_ids.len());
        for id in &p.asset_ids {
            if let Some(detail) = asset_detail::asset_detail(conn, id)? {
                let custom_meta: Vec<Value> = plugin_store::meta_list_for_asset(conn, id, None)?
                    .into_iter()
                    .map(|e| {
                        json!({
                            "pluginId": e.plugin_id,
                            "metaKey": e.meta_key,
                            "metaValue": e.meta_value,
                            "numValue": e.num_value,
                            "updatedAt": e.updated_at,
                        })
                    })
                    .collect();
                let pins = annotations::list_annotations(conn, id)?;
                let parents = lineage::list_parents(conn, id)?;
                let children = lineage::list_children(conn, id)?;
                results.push(json!({
                    "detail": detail,
                    "customMeta": custom_meta,
                    "annotations": pins,
                    "lineage": {
                        "parents": parents,
                        "children": children,
                    }
                }));
            }
        }
        Ok(json!({ "assets": results }))
    })?;
    Ok(ToolOutput::json(data))
}

pub fn list_folders(ctx: &ToolContext<'_>) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let tree = pool::with_ro(db_path, |db| query::folder_tree(db.conn()))?;
    Ok(ToolOutput::json(json!({ "folders": tree })))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ListTagsArgs {
    group_name: Option<String>,
    keyword: Option<String>,
}

pub fn list_tags(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: ListTagsArgs = serde_json::from_value(args).unwrap_or_default();
    let mut items = pool::with_ro(db_path, |db| tags::list_tags(db.conn()))?;
    if let Some(group) = p.group_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        items.retain(|t| t.group_name.eq_ignore_ascii_case(group));
    }
    if let Some(kw) = p.keyword.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let kw_lower = kw.to_lowercase();
        items.retain(|t| t.name.to_lowercase().contains(&kw_lower));
    }
    Ok(ToolOutput::json(json!({ "tags": items })))
}

pub fn list_smart_folders(ctx: &ToolContext<'_>) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let list = pool::with_ro(db_path, |db| smart_folders::list(db.conn()))?;
    let items: Vec<Value> = list
        .into_iter()
        .map(|sf| {
            json!({
                "id": sf.id,
                "name": sf.name,
                "queryText": sf.query_text,
                "sortOrder": sf.sort_order,
                "createdAt": sf.created_at,
                "updatedAt": sf.updated_at,
            })
        })
        .collect();
    Ok(ToolOutput::json(json!({ "smartFolders": items })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AssetIdArg {
    asset_id: String,
}

pub fn list_annotations(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: AssetIdArg = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("list_annotations 参数错误: {e}")))?;
    let pins = pool::with_ro(db_path, |db| annotations::list_annotations(db.conn(), &p.asset_id))?;
    Ok(ToolOutput::json(json!({ "assetId": p.asset_id, "annotations": pins })))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ListBoardsArgs {
    folder_id: Option<String>,
    keyword: Option<String>,
}

pub fn list_boards(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: ListBoardsArgs = serde_json::from_value(args).unwrap_or_default();
    let folder_filter = p.folder_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let mut boards = pool::with_ro(db_path, |db| board::list_boards(db.conn(), folder_filter))?;
    if let Some(kw) = p.keyword.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let kw_lower = kw.to_lowercase();
        boards.retain(|b| b.name.to_lowercase().contains(&kw_lower));
    }
    Ok(ToolOutput::json(json!({ "boards": boards })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoardIdArg {
    board_id: String,
}

pub fn get_board_contents(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: BoardIdArg = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("get_board_contents 参数错误: {e}")))?;
    let (meta, nodes) = pool::with_ro(db_path, |db| board::load_board(db.conn(), &p.board_id))?;
    Ok(ToolOutput::json(json!({
        "board": meta,
        "nodes": nodes,
    })))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ListStacksArgs {
    limit: Option<usize>,
}

pub fn list_stacks(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: ListStacksArgs = serde_json::from_value(args).unwrap_or_default();
    let list = pool::with_ro(db_path, |db| crate::db::stacks::list_stacks(db.conn(), p.limit.unwrap_or(100)))?;
    Ok(ToolOutput::json(json!({ "stacks": list })))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct StackDetailArgs {
    stack_id: Option<String>,
    asset_id: Option<String>,
}

pub fn get_stack_detail(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: StackDetailArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("get_stack_detail 参数错误: {e}")))?;
    let detail = pool::with_ro(db_path, |db| {
        if let Some(sid) = p.stack_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            crate::db::stacks::get_stack_detail(db.conn(), sid)
        } else if let Some(aid) = p.asset_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            crate::db::stacks::get_stack_detail_for_asset(db.conn(), aid)
        } else {
            Err(MiaoError::InvalidArgs("需要提供 stackId 或 assetId".into()))
        }
    })?;
    Ok(ToolOutput::json(json!({ "stackDetail": detail })))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ListProposalsArgs {
    status: Option<String>,
    limit: Option<usize>,
}

pub fn list_change_proposals(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: ListProposalsArgs = serde_json::from_value(args).unwrap_or_default();
    let status = p.status.as_deref().unwrap_or("pending");
    let list = pool::with_ro(db_path, |db| {
        crate::db::proposals::list_proposals(db.conn(), Some(status), p.limit.unwrap_or(30))
    })?;
    Ok(ToolOutput::json(json!({ "proposals": list, "count": list.len() })))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ListSuggestedTagsArgs {
    status: Option<String>,
    limit: Option<usize>,
}

pub fn list_suggested_tags(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: ListSuggestedTagsArgs = serde_json::from_value(args).unwrap_or_default();
    let status = p.status.as_deref().unwrap_or("pending");
    let list = pool::with_ro(db_path, |db| {
        crate::db::proposals::list_suggested_tags(db.conn(), Some(status), p.limit.unwrap_or(100))
    })?;
    Ok(ToolOutput::json(json!({ "suggestedTags": list, "count": list.len() })))
}

pub fn find_near_duplicate_clusters(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let opts: crate::culling::CullingScanOptions =
        serde_json::from_value(args).unwrap_or_default();
    let cache_root = db_path
        .parent()
        .map(|p| p.join("cache"))
        .unwrap_or_else(|| std::path::PathBuf::from("cache"));
    let report = pool::with_ro(db_path, |db| {
        crate::culling::scan_near_duplicate_clusters(db.conn(), &cache_root, &opts)
    })?;
    Ok(ToolOutput::json(serde_json::to_value(report).unwrap_or_else(|_| json!({}))))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ListRefPacksArgs {
    limit: Option<usize>,
}

pub fn list_reference_packs(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: ListRefPacksArgs = serde_json::from_value(args).unwrap_or_default();
    let packs = pool::with_ro(db_path, |db| {
        crate::db::reference_packs::list_packs(db.conn(), p.limit.unwrap_or(50))
    })?;
    Ok(ToolOutput::json(json!({ "packs": packs, "count": packs.len() })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetRefPackArgs {
    pack_id: String,
}

pub fn get_reference_pack(ctx: &ToolContext<'_>, args: Value) -> MiaoResult<ToolOutput> {
    ctx.require_tier(AgentPermissionTier::Read)?;
    let db_path = ctx.require_db()?;
    let p: GetRefPackArgs = serde_json::from_value(args)
        .map_err(|e| MiaoError::InvalidArgs(format!("get_reference_pack 参数错误: {e}")))?;
    let detail = pool::with_ro(db_path, |db| {
        crate::db::reference_packs::get_pack_detail(db.conn(), &p.pack_id)
    })?
    .ok_or_else(|| MiaoError::AssetNotFound(format!("参考包 {} 不存在", p.pack_id)))?;
    Ok(ToolOutput::json(serde_json::to_value(detail).unwrap_or_else(|_| json!({}))))
}
