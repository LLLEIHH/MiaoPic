//! 素材库生命周期、快照查询与离线卷保护 FFI 核心实现（Step 1.2）。

use std::path::Path;

use miaopic_core::board;
use miaopic_core::db::pool;
use miaopic_core::db::query::{self, AssetQuery, SortField, SortOrder, TagMatchMode};
use miaopic_core::db::roots;
use miaopic_core::db::subfolder_previews;
use miaopic_core::db::sync_safety::{self, WalCheckpointStats};
use miaopic_core::db::tags;
use miaopic_core::error::MiaoError;

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
pub(crate) use crate::ffi_util::{json_ok, opt_cstr, req_cstr};
use crate::ffi_util::{core_result_json, parse_opt_req, ro_json_op, rw_json_op};
use crate::library_dto::*;
use crate::runtime::MiaoEngineHandle;
use crate::search_ops;

/// 打开素材库：锁校验 → 必要时初始化基线 Schema → 托管根自适配（支持会话代次栅栏）。
#[cfg(test)]
pub(crate) fn open_library_sync(
    db_path: &Path,
    read_only: bool,
    force_takeover: bool,
) -> MiaoFfiResult {
    open_library_sync_for_gen(db_path, read_only, force_takeover, None)
}

pub(crate) fn open_library_sync_for_gen(
    db_path: &Path,
    read_only: bool,
    force_takeover: bool,
    expected_gen: Option<u64>,
) -> MiaoFfiResult {
    match sync_safety::open_library_with_gen(
        db_path,
        read_only,
        force_takeover,
        expected_gen,
        true,
    ) {
        Ok(outcome) => {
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
    let _ = crate::ai_m2_ops::cancel_bg_task();
    crate::plugin_ops::cancel_all_plugin_actions();
    crate::ai_mcp_ops::notify_library_closing(db_path);
    crate::e4_ops::shutdown_watch_inboxes();
    crate::board_ops::prune_board_patch_seq_for_db(db_path);
    search_ops::evict_smart_folder_cache(db_path);
    let was_ro = sync_safety::is_current_read_only();
    match sync_safety::close_library(db_path) {
        Ok(stats) => json_ok(&CheckpointDto::from_stats(stats, was_ro)),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

/// 执行 `PRAGMA wal_checkpoint(TRUNCATE)`（只读模式安全跳过）。
pub(crate) fn checkpoint_library_sync(db_path: &Path) -> MiaoFfiResult {
    if sync_safety::is_read_only_for(db_path) {
        return json_ok(&CheckpointDto::from_stats(WalCheckpointStats::default(), true));
    }
    match sync_safety::checkpoint_truncate(db_path) {
        Ok(stats) => json_ok(&CheckpointDto::from_stats(stats, false)),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

/// RAII 只读快照事务守卫：保证即便闭包发生错误或 panic 展开，也始终结束 DEFERRED 事务不毒化池连接。
struct DeferredTxGuard<'a> {
    db: &'a miaopic_core::db::Db,
    finished: bool,
}

impl<'a> DeferredTxGuard<'a> {
    fn begin(db: &'a miaopic_core::db::Db) -> miaopic_core::MiaoResult<Self> {
        db.conn()
            .execute_batch("BEGIN DEFERRED;")
            .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
        Ok(Self {
            db,
            finished: false,
        })
    }

    fn commit(mut self) {
        let _ = self.db.conn().execute_batch("COMMIT;");
        self.finished = true;
    }
}

impl Drop for DeferredTxGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.db.conn().execute_batch("ROLLBACK;");
            self.finished = true;
        }
    }
}

/// 查询库快照（库信息、根目录、文件夹树、全局计数、当前筛选卡片）。
pub(crate) fn library_snapshot_sync(db_path: &Path, query_json: &str) -> MiaoFfiResult {
    if !db_path.exists() {
        return json_ok(&LibrarySnapshotDto {
            meta_included: true,
            library_info: None,
            roots: Vec::new(),
            folder_tree: Vec::new(),
            subfolders: Vec::new(),
            tags: Vec::new(),
            smart_folders: Vec::new(),
            boards: Vec::new(),
            counts: LibraryCountsDto { all: 0, orphans: 0, untagged: 0, trashed: 0 },
            assets: Vec::new(),
            truncated: false,
            matched_total: Some(0),
            search_total: None,
            search_scope: None,
            search_scope_label: None,
            search_issues: Vec::new(),
            search_error: None,
            read_only: sync_safety::is_read_only_for(db_path),
        });
    }

    let req: SnapshotQueryReq = match parse_opt_req(query_json, "query_json") {
        Ok(v) => v,
        Err(e) => return e,
    };

    ro_json_op(db_path, |db| {
        let conn = db.conn();
        let gen_before = pool::db_write_gen(db.path());
        // 使用 RAII DEFERRED 只读事务守卫保证 MVCC 一致性且 panic/早退绝不遗留未闭合事务
        let tx_guard = DeferredTxGuard::begin(db)?;
        let snap = (|| -> miaopic_core::MiaoResult<LibrarySnapshotDto> {
            let include_meta = req.include_meta;
            let (info, root_list, tree, tag_list, smart_folders, boards, counts) = if include_meta {
                let info = query::library_info(conn)?;
                // 首个 SELECT 后 SQLite MVCC 读快照已锁定：若写代数未变，则该快照严格对应 gen_before
                let gen_after = pool::db_write_gen(db.path());
                let snapshot_write_gen = if gen_before == gen_after { gen_before } else { 0 };
                let root_list = roots::list(conn)?.iter().map(RootDto::from).collect();
                let tree = query::folder_tree(conn)?;
                let tag_list = tags::list_tags(conn)?;
                let smart_folders =
                    search_ops::list_smart_folders_with_counts_at(db, Some(snapshot_write_gen))?;
                let boards =
                    board::list_boards(conn, None)?.into_iter().map(BoardSummaryDto::from).collect();
                let c = query::library_counts(conn)?;
                let counts = LibraryCountsDto {
                    all: c.all,
                    orphans: c.orphans,
                    untagged: c.untagged,
                    trashed: c.trashed,
                };
                (info, root_list, tree, tag_list, smart_folders, boards, counts)
            } else {
                (None, Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), LibraryCountsDto::default())
            };

            let smart_id = req.smart_folder_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let search_q = req.search_query.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let cur_folder = req.folder_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let limit = req.limit.or(Some(AssetQuery::DEFAULT_LIMIT));
            let offset = req.offset.unwrap_or(0).max(0);

            // 当前处于普通文件夹视图首页（offset == 0）时返回直接子文件夹预览卡片
            let subfolders = if offset == 0
                && req.asset_ids.is_empty()
                && smart_id.is_none()
                && search_q.is_none()
                && !req.only_trashed
                && !req.only_orphans
                && !req.untagged
            {
                if let Some(fid) = cur_folder {
                    subfolder_previews::list_subfolder_cards(conn, fid)?
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };

            let (
                mut assets,
                matched_total,
                search_total,
                search_scope,
                search_scope_label,
                search_issues,
                search_error,
            ) =
                if !req.asset_ids.is_empty() {
                    let ordered =
                        query::query_assets_by_ids_filtered(conn, &req.asset_ids, req.only_trashed)?;
                    let n = ordered.len() as i64;
                    (ordered, Some(n), Some(n), Some("similar".to_string()), Some("视觉/相似结果".to_string()), Vec::new(), None)
                } else if let Some(sf_id) = smart_id {
                    let (a, st, sc, sl, si, se) = search_ops::run_snapshot_smart_folder(
                        db,
                        sf_id,
                        req.collapse_stacks,
                        &req.expanded_stack_ids,
                        &req.collapsed_stack_ids,
                        limit,
                        req.offset,
                    )?;
                    (a, st, st, sc, sl, si, se)
                } else if let Some(q_text) = search_q {
                    let (a, st, sc, sl, si, se) = search_ops::run_snapshot_search(
                        db,
                        q_text,
                        cur_folder,
                        req.collapse_stacks,
                        &req.expanded_stack_ids,
                        &req.collapsed_stack_ids,
                        limit,
                        req.offset,
                    )?;
                    (a, st, st, sc, sl, si, se)
                } else {
                    let tag_mode = TagMatchMode::parse(&req.tag_mode)?;
                    let folder_opt = req.folder_id.filter(|s| !s.is_empty());
                    let (folder_id, folder_exact_id) = if req.include_subfolders {
                        (folder_opt, None)
                    } else {
                        (None, folder_opt)
                    };
                    let q = AssetQuery {
                        folder_id,
                        folder_exact_id,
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
                        collapse_stacks: req.collapse_stacks,
                        expanded_stack_ids: req.expanded_stack_ids,
                        collapsed_stack_ids: req.collapsed_stack_ids,
                        sort_field: SortField::parse(&req.sort_field),
                        sort_order: SortOrder::parse(&req.sort_order),
                        random_seed: req.random_seed,
                        limit,
                        offset: req.offset,
                    };
                    let fetched = query::query_assets(conn, &q)?;
                    // 仅当触达分页上限时才补查精确总数，零额外常规查询开销且支持增量分页
                    let total = if limit.is_some_and(|lim| lim > 0 && fetched.len() as i64 >= lim) {
                        Some(query::count_assets(conn, &q)?)
                    } else {
                        Some(offset + fetched.len() as i64)
                    };
                    (fetched, total, None, None, None, Vec::new(), None)
                };

            let effective_offset = if !req.asset_ids.is_empty() { 0 } else { offset };
            let truncated = matched_total.is_some_and(|t| t > effective_offset + assets.len() as i64);

            // 批量附加当前返回卡片的 Top 3 主色调
            if !assets.is_empty() {
                let id_refs: Vec<&str> = assets.iter().map(|c| c.id.as_str()).collect();
                let mut color_map =
                    miaopic_core::media::palette::load_top_colors_for_assets(conn, &id_refs, 3);
                for card in &mut assets {
                    if let Some(cols) = color_map.remove(&card.id) {
                        card.top_colors = cols;
                    }
                }
            }

            Ok(LibrarySnapshotDto {
                meta_included: include_meta,
                library_info: info,
                roots: root_list,
                folder_tree: tree,
                subfolders,
                tags: tag_list,
                smart_folders,
                boards,
                counts,
                assets,
                truncated,
                matched_total,
                search_total,
                search_scope,
                search_scope_label,
                search_issues,
                search_error,
                read_only: sync_safety::is_read_only_for(db_path),
            })
        })();
        if snap.is_ok() {
            tx_guard.commit();
        }
        snap
    })
}

/// 探测全部根目录可达性并写回 `is_offline`（绝不删除元数据；SMB/磁盘探测全程在 DB 锁外执行）。
pub(crate) fn refresh_offline_sync(db_path: &Path) -> MiaoFfiResult {
    if !db_path.exists() {
        return json_ok(&OfflineScanDto::default());
    }
    if sync_safety::is_read_only_for(db_path) {
        let (all, nas_info) = match pool::with_ro(db_path, |db| {
            let nas = miaopic_core::db::indexed_fs::nas_shared_root(db.conn())?
                .map(|(r, lid)| (r.id, lid));
            Ok((roots::list(db.conn())?, nas))
        }) {
            Ok(v) => v,
            Err(err) => return MiaoFfiResult::from_core_error(&err),
        };
        let nas_ref = nas_info.as_ref().map(|(rid, lid)| (rid.as_str(), lid.as_str()));
        let (scan, _) = roots::probe_roots_reachability_with_nas(all, nas_ref);
        return json_ok(&OfflineScanDto {
            online: scan.online,
            offline: scan.offline,
            newly_offline: 0,
            recovered: 0,
            offline_roots: scan.offline_roots.iter().map(RootDto::from).collect(),
        });
    }
    core_result_json(roots::refresh_offline_pooled(db_path).map(|scan| OfflineScanDto {
        online: scan.online,
        offline: scan.offline,
        newly_offline: scan.newly_offline,
        recovered: scan.recovered,
        offline_roots: scan.offline_roots.iter().map(RootDto::from).collect(),
    }))
}

/// 一键重定位根目录并立即复检可达性。
pub(crate) fn relocate_root_sync(db_path: &Path, root_id: &str, new_root_path: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        let affected_assets = roots::relocate(db.conn_mut(), root_id, new_root_path)?;
        let reachable = roots::refresh_one(db.conn(), root_id)?;
        Ok(RelocateDto {
            root_id: root_id.to_string(),
            new_root_path: new_root_path.to_string(),
            affected_assets,
            reachable,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;
    use crate::miaopic_ffi_result_free;
    use miaopic_core::db::{folders, migrate, Db, OpenMode};
    use tempfile::TempDir;

    fn extract_json(res: MiaoFfiResult) -> serde_json::Value {
        unsafe {
            assert_eq!(res.code, MiaoFfiErrorCode::Ok);
            let s = CStr::from_ptr(res.payload_json).to_str().unwrap().to_string();
            miaopic_ffi_result_free(res);
            serde_json::from_str(&s).unwrap()
        }
    }

    #[test]
    fn snapshot_respects_include_subfolders_and_returns_subfolder_cards() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("lib.db");
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate::migrate(db.conn_mut()).unwrap();
        let root = roots::create(
            db.conn(),
            roots::NewLibraryRoot {
                name: "r",
                root_path: "C:/pics",
                volume_id: None,
                mode: roots::RootMode::Managed,
            },
        )
        .unwrap();

        let parent = folders::create(db.conn(), None, "父目录").unwrap();
        let child = folders::create(db.conn(), Some(&parent.id), "子目录").unwrap();

        for (id, name, ts) in [("a1", "top.png", "100"), ("a2", "nested.png", "200")] {
            let hash = format!("h_{id}");
            db.conn()
                .execute(
                    "INSERT INTO assets (
                        id, root_id, rel_path, file_name, ext, file_size, file_hash,
                        natural_width, natural_height, aspect_ratio, mtime_ms,
                        imported_at, updated_at, is_trashed
                     ) VALUES (?1, ?2, ?3, ?4, 'png', 100, ?5, 400, 300, 1.33, CAST(?6 AS INTEGER), CAST(?6 AS INTEGER), CAST(?6 AS INTEGER), 0)",
                    [id, root.id.as_str(), name, name, hash.as_str(), ts],
                )
                .unwrap();
        }
        folders::assign_assets(db.conn(), &parent.id, &["a1".into()]).unwrap();
        folders::assign_assets(db.conn(), &child.id, &["a2".into()]).unwrap();
        db.close().unwrap();

        // 1) includeSubfolders = true（默认）：返回父目录 + 子目录共 2 张，且带 1 个子文件夹卡片
        let q_all = serde_json::json!({ "folderId": parent.id, "includeSubfolders": true }).to_string();
        let snap_all = extract_json(library_snapshot_sync(&db_path, &q_all));
        assert_eq!(snap_all["assets"].as_array().unwrap().len(), 2);
        let subs = snap_all["subfolders"].as_array().unwrap();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0]["id"], child.id);
        assert_eq!(subs[0]["totalCount"], 1);
        assert_eq!(subs[0]["samples"].as_array().unwrap().len(), 1);

        // 2) includeSubfolders = false：仅返回父目录直属 1 张，子文件夹卡片仍正常展示
        let q_exact = serde_json::json!({ "folderId": parent.id, "includeSubfolders": false }).to_string();
        let snap_exact = extract_json(library_snapshot_sync(&db_path, &q_exact));
        let exact_assets = snap_exact["assets"].as_array().unwrap();
        assert_eq!(exact_assets.len(), 1);
        assert_eq!(exact_assets[0]["id"], "a1");
        assert_eq!(snap_exact["subfolders"].as_array().unwrap().len(), 1);

        // 3) includeMeta = false：轻量切换目录快照跳过全局树/计数，保留当前目录素材与子文件夹卡片
        let q_light = serde_json::json!({
            "folderId": parent.id,
            "includeSubfolders": true,
            "includeMeta": false
        })
        .to_string();
        let snap_light = extract_json(library_snapshot_sync(&db_path, &q_light));
        assert_eq!(snap_light["metaIncluded"], false);
        assert!(snap_light["folderTree"].as_array().unwrap().is_empty());
        assert_eq!(snap_light["assets"].as_array().unwrap().len(), 2);
        assert_eq!(snap_light["subfolders"].as_array().unwrap().len(), 1);
    }
}
