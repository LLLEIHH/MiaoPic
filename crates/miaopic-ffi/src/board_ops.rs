//! Step 1.6 自由白板（Moodboard）FFI 核心逻辑：CRUD、单事务 Patch、导出与反向引用。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use miaopic_core::board::{
    self, BoardBgStyle, BoardMeta, BoardNode, BoardNodeType, BoardNodeUpsert, BoardPatch, Viewport,
};
use miaopic_core::db::indexed_fs::normalize_path_key;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::MiaoFfiResult;
use crate::ffi_util::{core_result_json, parse_req, ro_json_op, rw_json_op};
#[cfg(test)]
use crate::ffi_util::json_ok;
#[cfg(test)]
use crate::library_dto::BoardSummaryDto;

static LAST_BOARD_PATCH_SEQ: LazyLock<Mutex<HashMap<(String, String), u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn prune_board_patch_seq_for_db(db_path: Option<&Path>) {
    let mut map = LAST_BOARD_PATCH_SEQ.lock().unwrap_or_else(|e| e.into_inner());
    match db_path {
        Some(p) => {
            let key = normalize_path_key(p);
            map.retain(|(k, _), _| k != &key);
        }
        None => map.clear(),
    }
}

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

fn node_to_camel_json(n: BoardNode) -> serde_json::Value {
    let asset = n.asset.map(|a| {
        json!({
            "fileName": a.file_name,
            "ext": a.ext,
            "fileHash": a.file_hash,
            "naturalWidth": a.natural_width,
            "naturalHeight": a.natural_height,
            "absPath": a.abs_path,
            "isOffline": a.is_offline,
            "isTrashed": a.is_trashed,
        })
    });
    json!({
        "id": n.id,
        "boardId": n.board_id,
        "parentId": n.parent_id,
        "nodeType": n.node_type.as_str(),
        "assetId": n.asset_id,
        "x": n.x,
        "y": n.y,
        "width": n.width,
        "height": n.height,
        "rotation": n.rotation,
        "zIndex": n.z_index,
        "propsJson": n.props_json,
        "updatedAt": n.updated_at,
        "asset": asset,
    })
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
    patch_seq: Option<u64>,
    #[serde(default)]
    viewport: Option<ViewportDto>,
    #[serde(default)]
    bg_style: Option<String>,
    #[serde(default)]
    upserts: Vec<UpsertReqDto>,
    #[serde(default)]
    delete_ids: Vec<String>,
}

#[cfg(test)]
pub(crate) fn board_list_sync(db_path: &Path) -> MiaoFfiResult {
    if !db_path.exists() {
        return json_ok(&Vec::<BoardSummaryDto>::new());
    }
    ro_json_op(db_path, |db| {
        Ok(board::list_boards(db.conn(), None)?
            .into_iter()
            .map(BoardSummaryDto::from)
            .collect::<Vec<_>>())
    })
}

pub(crate) fn board_create_sync(
    db_path: &Path,
    name: &str,
    folder_id: Option<&str>,
    bg_style: Option<&str>,
) -> MiaoFfiResult {
    let bg = match bg_style.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => match BoardBgStyle::parse(s) {
            Ok(v) => Some(v),
            Err(e) => return MiaoFfiResult::from_core_error(&e),
        },
        None => None,
    };
    rw_json_op(db_path, |db| Ok(BoardMetaDto::from(board::create_board(db.conn(), name, folder_id, bg)?)))
}

pub(crate) fn board_rename_sync(db_path: &Path, board_id: &str, new_name: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        board::rename_board(db.conn(), board_id, new_name)?;
        Ok(json!({ "id": board_id, "name": new_name.trim() }))
    })
}

pub(crate) fn board_delete_sync(db_path: &Path, board_id: &str) -> MiaoFfiResult {
    let db_key = normalize_path_key(db_path);
    rw_json_op(db_path, |db| {
        board::delete_board(db.conn_mut(), board_id)?;
        LAST_BOARD_PATCH_SEQ
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(db_key, board_id.to_string()));
        Ok(json!({ "deleted": board_id }))
    })
}

pub(crate) fn board_load_sync(db_path: &Path, board_id: &str) -> MiaoFfiResult {
    ro_json_op(db_path, |db| {
        let (meta, nodes) = board::load_board(db.conn(), board_id)?;
        Ok(json!({
            "board": BoardMetaDto::from(meta),
            "nodes": nodes.into_iter().map(node_to_camel_json).collect::<Vec<_>>(),
        }))
    })
}

pub(crate) fn board_commit_patch_sync(db_path: &Path, board_id: &str, patch_json: &str) -> MiaoFfiResult {
    let req: PatchReqDto = match parse_req(patch_json, "patch_json") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let bg_style = match req.bg_style.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => match BoardBgStyle::parse(s) {
            Ok(v) => Some(v),
            Err(e) => return MiaoFfiResult::from_core_error(&e),
        },
        None => None,
    };
    let mut upserts = Vec::with_capacity(req.upserts.len());
    for u in req.upserts {
        let nt = match u.node_type.as_deref().filter(|s| !s.is_empty()) {
            Some(s) => match BoardNodeType::parse(s) {
                Ok(v) => Some(v),
                Err(e) => return MiaoFfiResult::from_core_error(&e),
            },
            None => None,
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
    let patch_seq = req.patch_seq;
    let db_key = normalize_path_key(db_path);
    rw_json_op(db_path, |db| {
        let stale_skipped = if let Some(seq) = patch_seq {
            let key = (db_key.clone(), board_id.to_string());
            let last_seq = LAST_BOARD_PATCH_SEQ.lock().unwrap_or_else(|e| e.into_inner()).get(&key).copied().unwrap_or(0);
            if seq <= last_seq {
                true
            } else {
                board::commit_patch(db.conn_mut(), board_id, &patch)?;
                let mut map = LAST_BOARD_PATCH_SEQ.lock().unwrap_or_else(|e| e.into_inner());
                let entry = map.entry(key).or_insert(0);
                if seq > *entry { *entry = seq; }
                false
            }
        } else {
            board::commit_patch(db.conn_mut(), board_id, &patch)?;
            false
        };
        Ok(json!({ "ok": true, "boardId": board_id, "staleSkipped": stale_skipped }))
    })
}

pub(crate) fn board_export_mboard_sync(
    db_path: &Path,
    board_id: &str,
    output_path: &Path,
    include_originals: bool,
) -> MiaoFfiResult {
    core_result_json(
        board::export_mboard_pooled(db_path, board_id, output_path, include_originals).map(|out| {
            json!({
                "outputPath": out.output_path,
                "nodeCount": out.node_count,
                "bundledAssets": out.bundled_assets,
                "missingAssets": out.missing_assets,
                "totalBytes": out.total_bytes,
            })
        }),
    )
}

pub(crate) fn board_referenced_for_assets_sync(db_path: &Path, ids_json: &str) -> MiaoFfiResult {
    let asset_ids: Vec<String> = match parse_req(ids_json, "assetIds") {
        Ok(v) => v,
        Err(e) => return e,
    };
    ro_json_op(db_path, |db| {
        let board_ids = board::referenced_boards_for_assets(db.conn(), &asset_ids)?;
        let boards: Vec<_> = board::list_boards(db.conn(), None)?
            .into_iter()
            .filter(|b| board_ids.contains(&b.id))
            .map(|b| json!({ "id": b.id, "name": b.name }))
            .collect();
        Ok(json!({ "boardIds": board_ids, "boards": boards }))
    })
}
