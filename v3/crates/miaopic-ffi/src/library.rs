//! 素材库生命周期、快照查询与离线卷保护 FFI 核心实现（Step 1.2）。

use std::ffi::{c_char, CStr};
use std::path::Path;

use miaopic_core::board;
use miaopic_core::db::conn::{Db, OpenMode};
use miaopic_core::db::migrate;
use miaopic_core::db::query::{self, AssetQuery, SortField, SortOrder, TagMatchMode};
use miaopic_core::db::roots;
use miaopic_core::db::sync_safety::{self, WalCheckpointStats};
use miaopic_core::db::tags;
use miaopic_core::error::MiaoError;
use serde::Serialize;

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library_dto::*;
use crate::runtime::MiaoEngineHandle;
use crate::search_ops;

/// 打开素材库：锁校验 → 必要时初始化基线 Schema → 托管根自适配。
pub(crate) fn open_library_sync(
    db_path: &Path,
    read_only: bool,
    force_takeover: bool,
) -> MiaoFfiResult {
    match sync_safety::open_library(db_path, read_only, force_takeover) {
        Ok(mut outcome) => {
            if !read_only && !db_path.exists() {
                match Db::open(db_path, OpenMode::ReadWrite).and_then(|mut db| {
                    let report = migrate::migrate(db.conn_mut())?;
                    db.wal_checkpoint_truncate()?;
                    db.close()?;
                    Ok(report.applied)
                }) {
                    Ok(applied) => outcome.migrated_versions = applied,
                    Err(err) => {
                        let _ = sync_safety::close_library(Some(db_path));
                        return MiaoFfiResult::from_core_error(&err);
                    }
                }
            }

            let dto = OpenLibraryDto {
                db_path: outcome.db_path,
                read_only: outcome.read_only,
                migrated_versions: outcome.migrated_versions,
                rebound_managed_roots: outcome.rebound_managed_roots,
                lock_owner: outcome.lock_owner.as_ref().map(LockOwnerDto::from),
            };
            json_ok(&dto)
        }
        Err(MiaoError::DbLocked(msg)) => {
            let holder = sync_safety::inspect_library_lock(db_path);
            let payload = serde_json::json!({
                "dbPath": db_path.to_string_lossy(),
                "lockOwner": holder.as_ref().map(LockOwnerDto::from),
            })
            .to_string();
            MiaoFfiResult::err_with_payload(MiaoFfiErrorCode::DbLocked, msg, payload)
        }
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

/// 关闭库：先取消在途导入并停全部监听器，再执行 `wal_checkpoint(TRUNCATE)` 并释放锁。
pub(crate) fn close_library_sync(
    handle: Option<&MiaoEngineHandle>,
    db_path: Option<&Path>,
) -> MiaoFfiResult {
    if let Some(eng) = handle {
        let _ = eng.import_tasks().cancel_all();
        let _ = eng.stop_all_watchers();
    }
    let was_ro = sync_safety::is_current_read_only();
    match sync_safety::close_library(db_path) {
        Ok(stats) => json_ok(&CheckpointDto::from_stats(stats, was_ro)),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

/// 执行 `PRAGMA wal_checkpoint(TRUNCATE)`（只读模式安全跳过）。
pub(crate) fn checkpoint_library_sync(db_path: &Path) -> MiaoFfiResult {
    if sync_safety::is_current_read_only() {
        return json_ok(&CheckpointDto::from_stats(WalCheckpointStats::default(), true));
    }
    match sync_safety::checkpoint_truncate(db_path) {
        Ok(stats) => json_ok(&CheckpointDto::from_stats(stats, false)),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

/// 查询库快照（库信息、根目录、文件夹树、全局计数、当前筛选卡片）。
pub(crate) fn library_snapshot_sync(db_path: &Path, query_json: &str) -> MiaoFfiResult {
    if !db_path.exists() {
        return json_ok(&LibrarySnapshotDto {
            library_info: None,
            roots: Vec::new(),
            folder_tree: Vec::new(),
            tags: Vec::new(),
            smart_folders: Vec::new(),
            boards: Vec::new(),
            counts: LibraryCountsDto { all: 0, orphans: 0, untagged: 0, trashed: 0 },
            assets: Vec::new(),
            search_total: None,
            search_scope: None,
            search_scope_label: None,
            search_issues: Vec::new(),
            search_error: None,
            read_only: sync_safety::is_current_read_only(),
        });
    }

    let req: SnapshotQueryReq = if query_json.trim().is_empty() {
        SnapshotQueryReq::default()
    } else {
        match serde_json::from_str(query_json) {
            Ok(v) => v,
            Err(e) => {
                return MiaoFfiResult::err(
                    MiaoFfiErrorCode::InvalidArgs,
                    format!("query_json 解析失败: {e}"),
                );
            }
        }
    };

    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let conn = db.conn();

    let res = (|| -> miaopic_core::MiaoResult<LibrarySnapshotDto> {
        let info = query::library_info(conn)?.map(LibraryInfoDto::from);
        let root_list = roots::list(conn)?.iter().map(RootDto::from).collect();
        let tree = query::folder_tree(conn)?.into_iter().map(FolderNodeDto::from).collect();
        let tag_list = tags::list_tags(conn)?.into_iter().map(TagInfoDto::from).collect();
        let smart_folders = search_ops::list_smart_folders_with_counts(&db)?;
        let boards = board::list_boards(conn, None)?.into_iter().map(BoardSummaryDto::from).collect();

        let counts = LibraryCountsDto {
            all: query::count_assets(conn, &AssetQuery::default())?,
            orphans: query::count_assets(conn, &AssetQuery { only_orphans: true, ..Default::default() })?,
            untagged: query::count_assets(conn, &AssetQuery { untagged: true, ..Default::default() })?,
            trashed: query::count_assets(conn, &AssetQuery { only_trashed: true, ..Default::default() })?,
        };

        let smart_id = req.smart_folder_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let search_q = req.search_query.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let cur_folder = req.folder_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let limit = req.limit.or(Some(AssetQuery::DEFAULT_LIMIT));

        let (mut assets, search_total, search_scope, search_scope_label, search_issues, search_error) =
            if !req.asset_ids.is_empty() {
                let all_cards = query::query_assets(conn, &AssetQuery::default())?;
                let mut by_id: std::collections::HashMap<String, AssetCardDto> = all_cards
                    .into_iter()
                    .map(|c| (c.id.clone(), AssetCardDto::from(c)))
                    .collect();
                let ordered: Vec<AssetCardDto> = req
                    .asset_ids
                    .iter()
                    .filter_map(|id| by_id.remove(id))
                    .collect();
                let n = ordered.len() as i64;
                (ordered, Some(n), Some("similar".to_string()), Some("pHash 相似图".to_string()), Vec::new(), None)
            } else if let Some(sf_id) = smart_id {
                search_ops::run_snapshot_smart_folder(&db, sf_id, limit, req.offset)?
            } else if let Some(q_text) = search_q {
                search_ops::run_snapshot_search(&db, q_text, cur_folder, limit, req.offset)?
            } else {
                let tag_mode = TagMatchMode::parse(&req.tag_mode)?;
                let q = AssetQuery {
                    folder_id: req.folder_id.filter(|s| !s.is_empty()),
                    folder_exact_id: None,
                    only_orphans: req.only_orphans,
                    tag_ids: req.tag_ids.into_iter().filter(|s| !s.is_empty()).collect(),
                    tag_mode,
                    untagged: req.untagged,
                    min_rating: req.min_rating,
                    only_trashed: req.only_trashed,
                    extensions: req.extensions.into_iter().filter(|s| !s.is_empty()).collect(),
                    orientation: req.orientation.filter(|s| !s.is_empty()),
                    min_width: req.min_width,
                    only_hdr: req.only_hdr,
                    color_mode: req.color_mode.filter(|s| !s.is_empty()),
                    sort_field: SortField::parse(&req.sort_field),
                    sort_order: SortOrder::parse(&req.sort_order),
                    random_seed: req.random_seed,
                    limit,
                    offset: req.offset,
                };
                let cards = query::query_assets(conn, &q)?.into_iter().map(AssetCardDto::from).collect();
                (cards, None, None, None, Vec::new(), None)
            };

        // 批量附加每张卡片的 Top 3 主色调（单次 SQL，无 N+1）
        if !assets.is_empty() {
            if let Ok(mut cstmt) = conn.prepare(
                "SELECT asset_id, hex FROM asset_colors WHERE rank < 3 ORDER BY asset_id, rank ASC",
            ) {
                let mut color_map: std::collections::HashMap<String, Vec<String>> = Default::default();
                if let Ok(rows) = cstmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
                    for row in rows.flatten() {
                        let entry = color_map.entry(row.0).or_default();
                        if entry.len() < 3 {
                            entry.push(row.1);
                        }
                    }
                }
                for card in &mut assets {
                    if let Some(cols) = color_map.remove(&card.id) {
                        card.top_colors = cols;
                    }
                }
            }
        }

        Ok(LibrarySnapshotDto {
            library_info: info,
            roots: root_list,
            folder_tree: tree,
            tags: tag_list,
            smart_folders,
            boards,
            counts,
            assets,
            search_total,
            search_scope,
            search_scope_label,
            search_issues,
            search_error,
            read_only: sync_safety::is_current_read_only(),
        })
    })();

    let _ = db.close();
    match res {
        Ok(dto) => json_ok(&dto),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

/// 探测全部根目录可达性并写回 `is_offline`（绝不删除元数据；只读模式仅内存探测）。
pub(crate) fn refresh_offline_sync(db_path: &Path) -> MiaoFfiResult {
    if !db_path.exists() {
        return json_ok(&OfflineScanDto {
            online: 0, offline: 0, newly_offline: 0, recovered: 0, offline_roots: Vec::new(),
        });
    }

    if sync_safety::is_current_read_only() {
        let db = match Db::open(db_path, OpenMode::ReadOnly) {
            Ok(d) => d,
            Err(err) => return MiaoFfiResult::from_core_error(&err),
        };
        let all = match roots::list(db.conn()) {
            Ok(v) => v,
            Err(err) => { let _ = db.close(); return MiaoFfiResult::from_core_error(&err); }
        };
        let _ = db.close();
        let mut dto = OfflineScanDto {
            online: 0, offline: 0, newly_offline: 0, recovered: 0, offline_roots: Vec::new(),
        };
        for mut r in all {
            if roots::path_reachable(&r.root_path) {
                dto.online += 1;
            } else {
                r.is_offline = true;
                dto.offline += 1;
                dto.offline_roots.push(RootDto::from(&r));
            }
        }
        return json_ok(&dto);
    }

    let mut db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let scan_res = roots::refresh_offline(db.conn_mut());
    let _ = db.close();

    match scan_res {
        Ok(scan) => json_ok(&OfflineScanDto {
            online: scan.online,
            offline: scan.offline,
            newly_offline: scan.newly_offline,
            recovered: scan.recovered,
            offline_roots: scan.offline_roots.iter().map(RootDto::from).collect(),
        }),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

/// 一键重定位根目录并立即复检可达性。
pub(crate) fn relocate_root_sync(db_path: &Path, root_id: &str, new_root_path: &str) -> MiaoFfiResult {
    if sync_safety::is_current_read_only() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::DbLocked, "当前素材库处于只读模式，禁止重定位根目录");
    }
    let mut db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = (|| -> miaopic_core::MiaoResult<RelocateDto> {
        let affected = roots::relocate(db.conn_mut(), root_id, new_root_path)?;
        let reachable = roots::refresh_one(db.conn(), root_id)?;
        Ok(RelocateDto {
            root_id: root_id.to_string(),
            new_root_path: new_root_path.to_string(),
            affected_assets: affected,
            reachable,
        })
    })();
    let _ = db.close();

    match res {
        Ok(dto) => json_ok(&dto),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) unsafe fn req_cstr(ptr: *const c_char, name: &str) -> Result<String, MiaoFfiResult> {
    if ptr.is_null() {
        return Err(MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{name} 不能为空")));
    }
    let s = CStr::from_ptr(ptr).to_str().map_err(|_| {
        MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{name} 不是合法 UTF-8"))
    })?;
    if s.trim().is_empty() {
        return Err(MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{name} 不能为空字符串")));
    }
    Ok(s.to_string())
}

pub(crate) unsafe fn opt_cstr(ptr: *const c_char, name: &str) -> Result<Option<String>, MiaoFfiResult> {
    if ptr.is_null() {
        return Ok(None);
    }
    let s = CStr::from_ptr(ptr).to_str().map_err(|_| {
        MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{name} 不是合法 UTF-8"))
    })?;
    if s.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(s.to_string()))
}

pub(crate) fn json_ok<T: Serialize>(value: &T) -> MiaoFfiResult {
    match serde_json::to_string(value) {
        Ok(json) => MiaoFfiResult::ok_json(json),
        Err(e) => MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, format!("JSON 序列化失败: {e}")),
    }
}
