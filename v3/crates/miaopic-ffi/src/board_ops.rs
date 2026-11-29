//! Step 1.6 自由白板（Moodboard）FFI 核心逻辑：CRUD、单事务 Patch、几何/图层纯函数、导出与反向引用。

use std::path::Path;

use miaopic_core::board::{
    self, BoardAssetRef, BoardBgStyle, BoardMeta, BoardNode, BoardNodeType, BoardNodeUpsert,
    BoardPatch, Viewport,
};
use miaopic_core::db::conn::{Db, OpenMode};
use serde::{Deserialize, Serialize};

use crate::clipboard_import::guard_writable;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::json_ok;
use crate::library_dto::BoardSummaryDto;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ViewportDto {
    x: f64,
    y: f64,
    zoom: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BoardMetaDto {
    id: String,
    name: String,
    folder_id: Option<String>,
    viewport: ViewportDto,
    bg_style: String,
    created_at: i64,
    updated_at: i64,
}

impl From<BoardMeta> for BoardMetaDto {
    fn from(b: BoardMeta) -> Self {
        Self {
            id: b.id,
            name: b.name,
            folder_id: b.folder_id,
            viewport: ViewportDto { x: b.viewport.x, y: b.viewport.y, zoom: b.viewport.zoom },
            bg_style: b.bg_style.as_str().to_string(),
            created_at: b.created_at,
            updated_at: b.updated_at,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BoardAssetRefDto {
    file_name: String,
    ext: String,
    file_hash: String,
    natural_width: i64,
    natural_height: i64,
    abs_path: String,
    is_offline: bool,
    is_trashed: bool,
}

impl From<BoardAssetRef> for BoardAssetRefDto {
    fn from(a: BoardAssetRef) -> Self {
        Self {
            file_name: a.file_name,
            ext: a.ext,
            file_hash: a.file_hash,
            natural_width: a.natural_width,
            natural_height: a.natural_height,
            abs_path: a.abs_path,
            is_offline: a.is_offline,
            is_trashed: a.is_trashed,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BoardNodeDto {
    id: String,
    board_id: String,
    parent_id: Option<String>,
    node_type: String,
    asset_id: Option<String>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    rotation: f64,
    z_index: String,
    props_json: String,
    updated_at: i64,
    asset: Option<BoardAssetRefDto>,
}

impl From<BoardNode> for BoardNodeDto {
    fn from(n: BoardNode) -> Self {
        Self {
            id: n.id,
            board_id: n.board_id,
            parent_id: n.parent_id,
            node_type: n.node_type.as_str().to_string(),
            asset_id: n.asset_id,
            x: n.x,
            y: n.y,
            width: n.width,
            height: n.height,
            rotation: n.rotation,
            z_index: n.z_index,
            props_json: n.props_json,
            updated_at: n.updated_at,
            asset: n.asset.map(BoardAssetRefDto::from),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpsertReqDto {
    id: String,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    parent_id: Option<Option<String>>,
    #[serde(default)]
    node_type: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    asset_id: Option<Option<String>>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default)]
    rotation: Option<f64>,
    #[serde(default)]
    z_index: Option<String>,
    #[serde(default)]
    props_json: Option<String>,
}

fn deserialize_double_option<'de, D>(d: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(d)?))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PatchReqDto {
    #[serde(default)]
    viewport: Option<ViewportDto>,
    #[serde(default)]
    bg_style: Option<String>,
    #[serde(default)]
    upserts: Vec<UpsertReqDto>,
    #[serde(default)]
    delete_ids: Vec<String>,
}

pub(crate) fn board_list_sync(db_path: &Path) -> MiaoFfiResult {
    if !db_path.exists() {
        return json_ok(&Vec::<BoardSummaryDto>::new());
    }
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = board::list_boards(db.conn(), None);
    let _ = db.close();
    match res {
        Ok(list) => json_ok(&list.into_iter().map(BoardSummaryDto::from).collect::<Vec<_>>()),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn board_create_sync(
    db_path: &Path,
    name: &str,
    folder_id: Option<&str>,
    bg_style: Option<&str>,
) -> MiaoFfiResult {
    if let Some(r) = guard_writable() {
        return r;
    }
    let bg = match bg_style {
        Some(s) if !s.trim().is_empty() => match BoardBgStyle::parse(s.trim()) {
            Ok(v) => Some(v),
            Err(e) => return MiaoFfiResult::from_core_error(&e),
        },
        _ => None,
    };
    let db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = board::create_board(db.conn(), name, folder_id, bg);
    let _ = db.close();
    match res {
        Ok(meta) => json_ok(&BoardMetaDto::from(meta)),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn board_rename_sync(db_path: &Path, board_id: &str, new_name: &str) -> MiaoFfiResult {
    if let Some(r) = guard_writable() {
        return r;
    }
    let db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = board::rename_board(db.conn(), board_id, new_name);
    let _ = db.close();
    match res {
        Ok(()) => json_ok(&serde_json::json!({ "id": board_id, "name": new_name.trim() })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn board_delete_sync(db_path: &Path, board_id: &str) -> MiaoFfiResult {
    if let Some(r) = guard_writable() {
        return r;
    }
    let mut db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = board::delete_board(db.conn_mut(), board_id);
    let _ = db.close();
    match res {
        Ok(()) => json_ok(&serde_json::json!({ "deleted": board_id })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn board_load_sync(db_path: &Path, board_id: &str) -> MiaoFfiResult {
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = board::load_board(db.conn(), board_id);
    let _ = db.close();
    match res {
        Ok((meta, nodes)) => json_ok(&serde_json::json!({
            "board": BoardMetaDto::from(meta),
            "nodes": nodes.into_iter().map(BoardNodeDto::from).collect::<Vec<_>>(),
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn board_commit_patch_sync(
    db_path: &Path,
    board_id: &str,
    patch_json: &str,
) -> MiaoFfiResult {
    if let Some(r) = guard_writable() {
        return r;
    }
    let req: PatchReqDto = match serde_json::from_str(patch_json) {
        Ok(v) => v,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("patch_json 解析失败: {e}")),
    };
    let bg_style = match req.bg_style.as_deref() {
        Some(s) if !s.is_empty() => match BoardBgStyle::parse(s) {
            Ok(v) => Some(v),
            Err(e) => return MiaoFfiResult::from_core_error(&e),
        },
        _ => None,
    };
    let mut upserts = Vec::with_capacity(req.upserts.len());
    for u in req.upserts {
        let nt = match u.node_type.as_deref() {
            Some(s) if !s.is_empty() => match BoardNodeType::parse(s) {
                Ok(v) => Some(v),
                Err(e) => return MiaoFfiResult::from_core_error(&e),
            },
            _ => None,
        };
        upserts.push(BoardNodeUpsert {
            id: u.id,
            parent_id: u.parent_id.map(|o| o.filter(|s| !s.is_empty())),
            node_type: nt,
            asset_id: u.asset_id.map(|o| o.filter(|s| !s.is_empty())),
            x: u.x,
            y: u.y,
            width: u.width,
            height: u.height,
            rotation: u.rotation,
            z_index: u.z_index,
            props_json: u.props_json,
        });
    }
    let patch = BoardPatch {
        viewport: req.viewport.map(|v| Viewport { x: v.x, y: v.y, zoom: v.zoom }),
        bg_style,
        upserts,
        delete_ids: req.delete_ids,
    };
    let mut db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = board::commit_patch(db.conn_mut(), board_id, &patch);
    let _ = db.close();
    match res {
        Ok(()) => json_ok(&serde_json::json!({ "ok": true, "boardId": board_id })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn board_export_mboard_sync(
    db_path: &Path,
    board_id: &str,
    output_path: &Path,
    include_originals: bool,
) -> MiaoFfiResult {
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = board::export_mboard(db.conn(), board_id, output_path, include_originals);
    let _ = db.close();
    match res {
        Ok(out) => json_ok(&serde_json::json!({
            "outputPath": out.output_path,
            "nodeCount": out.node_count,
            "bundledAssets": out.bundled_assets,
            "missingAssets": out.missing_assets,
            "totalBytes": out.total_bytes,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn board_referenced_for_assets_sync(db_path: &Path, ids_json: &str) -> MiaoFfiResult {
    let asset_ids: Vec<String> = match serde_json::from_str(ids_json) {
        Ok(v) => v,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("assetIds 解析失败: {e}")),
    };
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = (|| -> miaopic_core::MiaoResult<_> {
        let board_ids = board::referenced_boards_for_assets(db.conn(), &asset_ids)?;
        let all = board::list_boards(db.conn(), None)?;
        let boards: Vec<_> = all
            .into_iter()
            .filter(|b| board_ids.contains(&b.id))
            .map(|b| serde_json::json!({ "id": b.id, "name": b.name }))
            .collect();
        Ok(serde_json::json!({ "boardIds": board_ids, "boards": boards }))
    })();
    let _ = db.close();
    match res {
        Ok(v) => json_ok(&v),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}
