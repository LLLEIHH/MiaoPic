//! SQLite 存储层（连接池、迁移、互斥锁、根目录/文件夹/素材/标签/查询/Studio）。

pub mod ai_audit;
pub mod ai_chat;
pub mod ai_meta;
pub mod annotations;
pub mod asset_ctx;
pub mod asset_detail;
pub mod asset_ops;
pub mod asset_similar;
pub mod cache;
pub mod comfy_templates;
pub mod conn;
pub mod embeddings;
pub mod exif_meta;
pub mod folder_export;
pub mod folders;
pub mod fractional;
pub mod fts;
pub mod ids;
pub mod indexed_fs;
pub mod lineage;
pub mod lock;
pub mod migrate;
pub mod plugin_store;
pub mod pool;
pub mod proposals;
pub mod query;
pub mod query_spec;
pub mod reference_packs;
pub mod roots;
pub mod smart_folders;
pub mod stacks;
pub mod studio;
pub mod subfolder_previews;
pub mod sync_safety;
pub mod tags;
pub mod taxonomy;
pub mod util;
pub mod video_meta;
pub mod watch_inboxes;

pub use asset_detail::{
    asset_detail, update_meta, AssetDetail, AssetMetaPatch, FolderRef, PaletteSwatch,
};
pub use asset_ops::{
    assign_folders, remove_assets, AssignMode, AssetRemoveMode, AssetRemoveResult,
};
pub use conn::{Db, OpenMode};
pub use lock::{LibraryLock, LockOwner};
pub use migrate::{migrate, MigrationReport, CURRENT_SCHEMA_VERSION};
pub use query::{
    count_assets, folder_tree, library_info, query_assets, query_assets_by_ids,
    query_assets_by_ids_filtered, AssetCard, AssetQuery, FolderNode, LibraryInfo, SortField,
    SortOrder, TagMatchMode,
};
pub use smart_folders::SmartFolder;
pub use tags::{
    delete_tag, find_or_create, list_tags, prune_orphan_tags, rename_tag, tagged_asset_count,
    tags_of_asset, untagged_asset_count, TagInfo, TagRef,
};

use std::path::{Path, PathBuf};

use crate::error::MiaoResult;

/// 打开素材库的配置项。
pub struct OpenOptions<'a> {
    pub library_dir: &'a Path,
    pub db_file_name: &'a str,
    pub read_only: bool,
    pub force_takeover: bool,
}

impl<'a> OpenOptions<'a> {
    pub fn new(library_dir: &'a Path) -> Self {
        Self {
            library_dir,
            db_file_name: "miaopic.db",
            read_only: false,
            force_takeover: false,
        }
    }
}

/// 已打开的库会话（取锁 → 开库 → 迁移），`Drop` 时自动释放锁文件。
#[derive(Debug)]
pub struct LibrarySession {
    db: Option<Db>,
    lock: Option<LibraryLock>,
    db_path: PathBuf,
}

impl LibrarySession {
    pub fn open(opts: OpenOptions<'_>) -> MiaoResult<Self> {
        let db_path = opts.library_dir.join(opts.db_file_name);
        if opts.read_only {
            let db = Db::open(&db_path, OpenMode::ReadOnly)?;
            return Ok(Self { db: Some(db), lock: Some(LibraryLock::borrowed()), db_path });
        }

        // 先取锁再开库，避免两进程同时写
        let lock = LibraryLock::acquire(opts.library_dir, opts.force_takeover)?;
        let mut db = Db::open(&db_path, OpenMode::ReadWrite)?;
        migrate::migrate(db.conn_mut())?;
        Ok(Self { db: Some(db), lock: Some(lock), db_path })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn db(&self) -> &Db {
        self.db.as_ref().expect("LibrarySession 已关闭，db 不可用")
    }

    pub fn db_mut(&mut self) -> &mut Db {
        self.db.as_mut().expect("LibrarySession 已关闭，db 不可用")
    }

    /// 关闭库：先 WAL `checkpoint(TRUNCATE)`，再关闭连接，最后释放锁。
    pub fn close(mut self) -> MiaoResult<()> {
        if let Some(db) = self.db.take() {
            if db.mode() == OpenMode::ReadWrite {
                db.wal_checkpoint_truncate()?;
            }
            db.close()?;
        }
        if let Some(lock) = self.lock.take() {
            lock.release()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use tempfile::TempDir;

    #[test]
    fn open_session_creates_db_lock_and_schema() {
        let tmp = TempDir::new().unwrap();
        let session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();

        assert!(session.db_path().exists(), "库文件应被创建");
        assert!(
            tmp.path().join(lock::LOCK_FILE_NAME).exists(),
            "应持有 .lock"
        );
        assert!(session.db().is_wal().unwrap());

        let tables: i64 = session
            .db()
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN
                 ('assets','folders','asset_folders','boards','board_nodes')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 5, "迁移后核心表应齐全");
    }

    #[test]
    fn concurrent_open_is_blocked_by_lock() {
        let tmp = TempDir::new().unwrap();
        let _first = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();

        let err = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_DB_LOCKED);
    }

    #[test]
    fn force_takeover_allows_second_open() {
        let tmp = TempDir::new().unwrap();
        let first = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();

        let mut opts = OpenOptions::new(tmp.path());
        opts.force_takeover = true;
        let second = LibrarySession::open(opts).unwrap();
        assert!(second.db_path().exists());

        // 先关闭后一个，再确认前一个仍可用（同进程场景下仅验证不 panic）
        drop(first);
        second.close().unwrap();
    }

    #[test]
    fn readonly_open_does_not_create_lock() {
        let tmp = TempDir::new().unwrap();
        {
            let s = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
            s.close().unwrap();
        }
        assert!(!tmp.path().join(lock::LOCK_FILE_NAME).exists());

        let mut opts = OpenOptions::new(tmp.path());
        opts.read_only = true;
        let ro = LibrarySession::open(opts).unwrap();
        assert_eq!(ro.db().mode(), OpenMode::ReadOnly);
        assert!(
            !tmp.path().join(lock::LOCK_FILE_NAME).exists(),
            "只读打开不得创建锁文件"
        );
    }

    #[test]
    fn close_runs_checkpoint_and_releases_lock() {
        let tmp = TempDir::new().unwrap();
        let mut session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();

        // 制造一些 WAL 内容
        session
            .db_mut()
            .conn_mut()
            .execute(
                "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
                 VALUES ('r','n','D:/x','managed',0,1,1)",
                params![],
            )
            .unwrap();

        session.close().unwrap();

        assert!(
            !tmp.path().join(lock::LOCK_FILE_NAME).exists(),
            "close 应释放锁"
        );

        // 再次打开应成功（说明锁已清）
        let again = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
        again.close().unwrap();
    }

    #[test]
    fn data_survives_reopen() {
        let tmp = TempDir::new().unwrap();
        {
            let mut s = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
            roots::create(
                s.db_mut().conn(),
                roots::NewLibraryRoot {
                    name: "持久化测试",
                    root_path: "D:/persist",
                    volume_id: None,
                    mode: roots::RootMode::Managed,
                },
            )
            .unwrap();
            s.close().unwrap();
        }

        let s = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
        let all = roots::list(s.db().conn()).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "持久化测试");
        s.close().unwrap();
    }

    #[test]
    fn reopen_is_idempotent_for_migrations() {
        let tmp = TempDir::new().unwrap();
        for _ in 0..3 {
            let s = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
            assert_eq!(
                migrate::current_version(s.db().conn()).unwrap(),
                CURRENT_SCHEMA_VERSION
            );
            s.close().unwrap();
        }
    }

    #[test]
    fn custom_db_file_name_is_respected() {
        let tmp = TempDir::new().unwrap();
        let mut opts = OpenOptions::new(tmp.path());
        opts.db_file_name = "custom.db";
        let s = LibrarySession::open(opts).unwrap();
        assert_eq!(s.db_path().file_name().unwrap(), "custom.db");
        s.close().unwrap();
    }
}
