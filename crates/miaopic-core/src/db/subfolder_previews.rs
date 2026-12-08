//! 画廊子文件夹预览卡片查询（直接子文件夹 + 递归统计 + 封面/叠纸样例素材）。

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use super::query::prefix_upper_bound;

/// 子文件夹预览卡片上的单个样例素材（用于文件夹底板封面与内部堆叠缩略图页）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderSampleAsset {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    pub file_hash: String,
    pub abs_path: String,
    pub is_offline: bool,
}

/// 预览图画廊中展示的子文件夹卡片数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubfolderCard {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    /// 该子文件夹直接包含的未进回收站素材数
    pub asset_count: i64,
    /// 该子文件夹及其全部子孙的未进回收站素材数（去重）
    pub total_count: i64,
    /// 该子文件夹下的直接子文件夹数
    pub child_folder_count: i64,
    /// 最多 4 张最新素材（按导入时间倒序），供玻璃文件夹封面与堆叠预览页渲染
    pub samples: Vec<FolderSampleAsset>,
}

const MAX_SAMPLES_PER_FOLDER: i64 = 4;

/// 查询某父文件夹下的全部**直接**子文件夹卡片信息。
pub fn list_subfolder_cards(
    conn: &Connection,
    parent_folder_id: &str,
) -> MiaoResult<Vec<SubfolderCard>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, name, path, color
             FROM folders
             WHERE parent_id = ?1
             ORDER BY sort_order ASC",
        )
        .map_err(db_err)?;

    let children: Vec<(String, String, String, Option<String>)> = stmt
        .query_map([parent_folder_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .map_err(db_err)?
        .map(|r| r.map_err(db_err))
        .collect::<MiaoResult<Vec<_>>>()?;

    if children.is_empty() {
        return Ok(Vec::new());
    }

    // 1) 一次性批量统计所有直接子文件夹的直属素材数与子目录数（分片 500 规避参数上限，避免 2*N 次往返）
    let mut direct_counts: std::collections::HashMap<String, i64> =
        std::collections::HashMap::with_capacity(children.len());
    let mut child_dir_counts: std::collections::HashMap<String, i64> =
        std::collections::HashMap::with_capacity(children.len());
    for chunk in children.chunks(500) {
        let placeholders = (1..=chunk.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let id_refs: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|(id, _, _, _)| id as &dyn rusqlite::ToSql).collect();

        let direct_sql = format!(
            "SELECT af.folder_id, COUNT(*)
             FROM asset_folders af
             JOIN assets a ON a.id = af.asset_id
             WHERE af.folder_id IN ({placeholders}) AND a.is_trashed = 0
             GROUP BY af.folder_id"
        );
        let mut dstmt = conn.prepare(&direct_sql).map_err(db_err)?;
        let drows = dstmt
            .query_map(id_refs.as_slice(), |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(db_err)?;
        for row in drows {
            let (fid, cnt) = row.map_err(db_err)?;
            direct_counts.insert(fid, cnt);
        }

        let dir_sql = format!(
            "SELECT parent_id, COUNT(*)
             FROM folders
             WHERE parent_id IN ({placeholders})
             GROUP BY parent_id"
        );
        let mut cstmt = conn.prepare(&dir_sql).map_err(db_err)?;
        let crows = cstmt
            .query_map(id_refs.as_slice(), |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(db_err)?;
        for row in crows {
            let (pid, cnt) = row.map_err(db_err)?;
            child_dir_counts.insert(pid, cnt);
        }
    }

    // 2) 批量查询父目录物化路径，使用单次范围扫描 + 窗口函数一次性获取所有直接子文件夹的递归计数与 Top-4 样例，
    //    彻底消除此前 2*N 次子目录循环查询。
    let parent_path: String = conn
        .query_row(
            "SELECT path FROM folders WHERE id = ?1",
            [parent_folder_id],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let parent_upper = prefix_upper_bound(&parent_path);
    // SQLite SUBSTR 索引从 1 开始且按 Unicode 字符计数
    let child_id_start = parent_path.chars().count() as i64 + 1;

    let any_has_subfolders = children
        .iter()
        .any(|(id, _, _, _)| child_dir_counts.get(id).copied().unwrap_or(0) > 0);

    let mut recursive_counts: std::collections::HashMap<String, i64> = if any_has_subfolders {
        let mut rec_map = std::collections::HashMap::with_capacity(children.len());
        let mut rstmt = conn
            .prepare(
                "WITH sub AS (
                     SELECT id,
                            SUBSTR(path, ?3, INSTR(SUBSTR(path, ?3), '/') - 1) AS direct_child_id
                     FROM folders
                     WHERE path > ?1 AND path < ?2
                 )
                 SELECT sub.direct_child_id, COUNT(DISTINCT af.asset_id)
                 FROM sub
                 JOIN asset_folders af ON af.folder_id = sub.id
                 JOIN assets a ON a.id = af.asset_id
                 WHERE a.is_trashed = 0
                 GROUP BY sub.direct_child_id",
            )
            .map_err(db_err)?;
        let rows = rstmt
            .query_map(params![&parent_path, &parent_upper, child_id_start], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(db_err)?;
        for row in rows {
            let (cid, cnt) = row.map_err(db_err)?;
            rec_map.insert(cid, cnt);
        }
        rec_map
    } else {
        direct_counts.clone()
    };

    let any_has_assets = children.iter().any(|(id, _, _, _)| {
        let cnt = if child_dir_counts.get(id).copied().unwrap_or(0) == 0 {
            direct_counts.get(id).copied().unwrap_or(0)
        } else {
            recursive_counts.get(id).copied().unwrap_or(0)
        };
        cnt > 0
    });

    let mut samples_by_child: std::collections::HashMap<String, Vec<FolderSampleAsset>> =
        std::collections::HashMap::new();
    if any_has_assets {
        let mut sstmt = conn
            .prepare(
                "WITH sub AS (
                     SELECT id,
                            SUBSTR(path, ?3, INSTR(SUBSTR(path, ?3), '/') - 1) AS direct_child_id
                     FROM folders
                     WHERE path > ?1 AND path < ?2
                 ),
                 distinct_assets AS (
                     SELECT DISTINCT sub.direct_child_id, af.asset_id
                     FROM sub
                     JOIN asset_folders af ON af.folder_id = sub.id
                 ),
                 ranked AS (
                     SELECT da.direct_child_id,
                            a.id, a.file_name, a.ext, a.file_hash, r.root_path, a.rel_path,
                            CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END AS is_offline,
                            ROW_NUMBER() OVER (
                                PARTITION BY da.direct_child_id
                                ORDER BY a.imported_at DESC, a.id ASC
                            ) AS rn
                     FROM distinct_assets da
                     JOIN assets a ON a.id = da.asset_id
                     JOIN library_roots r ON r.id = a.root_id
                     WHERE a.is_trashed = 0
                 )
                 SELECT direct_child_id, id, file_name, ext, file_hash, root_path, rel_path, is_offline
                 FROM ranked
                 WHERE rn <= ?4
                 ORDER BY direct_child_id ASC, rn ASC",
            )
            .map_err(db_err)?;
        let rows = sstmt
            .query_map(
                params![
                    &parent_path,
                    &parent_upper,
                    child_id_start,
                    MAX_SAMPLES_PER_FOLDER
                ],
                |r| {
                    let cid: String = r.get(0)?;
                    let root_path: String = r.get(5)?;
                    let rel_path: String = r.get(6)?;
                    let abs_path = if rel_path.is_empty() {
                        root_path
                    } else {
                        format!("{}/{}", root_path.trim_end_matches(['/', '\\']), rel_path)
                    };
                    Ok((
                        cid,
                        FolderSampleAsset {
                            id: r.get(1)?,
                            file_name: r.get(2)?,
                            ext: r.get(3)?,
                            file_hash: r.get(4)?,
                            abs_path,
                            is_offline: r.get::<_, i64>(7)? == 1,
                        },
                    ))
                },
            )
            .map_err(db_err)?;
        for row in rows {
            let (cid, sample) = row.map_err(db_err)?;
            samples_by_child.entry(cid).or_default().push(sample);
        }
    }

    let mut out = Vec::with_capacity(children.len());
    for (id, name, _path, color) in children {
        let asset_count = direct_counts.get(&id).copied().unwrap_or(0);
        let child_folder_count = child_dir_counts.get(&id).copied().unwrap_or(0);
        let total_count = if child_folder_count == 0 {
            asset_count
        } else {
            recursive_counts.remove(&id).unwrap_or(0)
        };
        let samples = samples_by_child.remove(&id).unwrap_or_default();

        out.push(SubfolderCard {
            id,
            name,
            color,
            asset_count,
            total_count,
            child_folder_count,
            samples,
        });
    }

    Ok(out)
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::conn::{Db, OpenMode};
    use crate::db::{folders, migrate, roots};
    use tempfile::TempDir;

    fn seed_asset(conn: &Connection, root_id: &str, id: &str, name: &str, ts: i64, trashed: i64) {
        conn.execute(
            "INSERT INTO assets (
                id, root_id, rel_path, file_name, ext, file_size, file_hash,
                natural_width, natural_height, aspect_ratio, mtime_ms,
                imported_at, updated_at, is_trashed
             ) VALUES (?1, ?2, ?3, ?4, 'png', 1024, ?5, 800, 600, 1.33, ?6, ?6, ?6, ?7)",
            params![id, root_id, name, name, format!("h_{id}"), ts, trashed],
        )
        .unwrap();
    }

    #[test]
    fn lists_direct_subfolders_with_recursive_counts_and_samples() {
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

        let parent = folders::create(db.conn(), None, "项目").unwrap();
        let sub_a = folders::create(db.conn(), Some(&parent.id), "角色").unwrap();
        let sub_b = folders::create(db.conn(), Some(&parent.id), "空目录").unwrap();
        let grand = folders::create(db.conn(), Some(&sub_a.id), "草图").unwrap();

        seed_asset(db.conn(), &root.id, "a1", "p1.png", 100, 0);
        seed_asset(db.conn(), &root.id, "a2", "p2.png", 200, 0);
        seed_asset(db.conn(), &root.id, "a3", "p3.png", 300, 1); // trashed, must be excluded
        folders::assign_assets(db.conn(), &sub_a.id, &["a1".into(), "a3".into()]).unwrap();
        folders::assign_assets(db.conn(), &grand.id, &["a2".into()]).unwrap();

        let cards = list_subfolder_cards(db.conn(), &parent.id).unwrap();
        assert_eq!(cards.len(), 2);

        assert_eq!(cards[0].id, sub_a.id);
        assert_eq!(cards[0].asset_count, 1);
        assert_eq!(cards[0].total_count, 2);
        assert_eq!(cards[0].child_folder_count, 1);
        assert_eq!(cards[0].samples.len(), 2);
        assert_eq!(cards[0].samples[0].id, "a2"); // newest first
        assert_eq!(cards[0].samples[1].id, "a1");
        assert_eq!(cards[0].samples[0].abs_path, "C:/pics/p2.png");

        assert_eq!(cards[1].id, sub_b.id);
        assert_eq!(cards[1].asset_count, 0);
        assert_eq!(cards[1].total_count, 0);
        assert_eq!(cards[1].child_folder_count, 0);
        assert!(cards[1].samples.is_empty());

        // Leaf folder has no subfolders
        assert!(list_subfolder_cards(db.conn(), &grand.id).unwrap().is_empty());
    }

    #[test]
    fn batched_subfolder_cards_dedup_across_depth_and_cap_top4_per_child() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("batch_sub.db");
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

        let parent = folders::create(db.conn(), None, "项目").unwrap();
        let sub1 = folders::create(db.conn(), Some(&parent.id), "子一").unwrap();
        let sub2 = folders::create(db.conn(), Some(&parent.id), "子二").unwrap();
        let grand1 = folders::create(db.conn(), Some(&sub1.id), "孙一").unwrap();

        for i in 1..=6i64 {
            seed_asset(
                db.conn(),
                &root.id,
                &format!("a{i}"),
                &format!("p{i}.png"),
                i * 100,
                0,
            );
        }
        // a1 同时位于 sub1 与 grand1（递归去重应计 1 次，且样例中不能出现两次）
        // a2 位于 sub1 与 sub2（两个兄弟子目录各自可见）
        folders::assign_assets(
            db.conn(),
            &sub1.id,
            &["a1".into(), "a2".into(), "a3".into(), "a4".into()],
        )
        .unwrap();
        folders::assign_assets(db.conn(), &grand1.id, &["a1".into(), "a5".into(), "a6".into()])
            .unwrap();
        folders::assign_assets(db.conn(), &sub2.id, &["a2".into()]).unwrap();

        let cards = list_subfolder_cards(db.conn(), &parent.id).unwrap();
        assert_eq!(cards.len(), 2);

        assert_eq!(cards[0].id, sub1.id);
        assert_eq!(cards[0].asset_count, 4);
        assert_eq!(cards[0].total_count, 6);
        assert_eq!(cards[0].samples.len(), 4, "每子文件夹最多返回 4 张最新样例");
        let sample_ids: Vec<&str> = cards[0].samples.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(sample_ids, vec!["a6", "a5", "a4", "a3"]);

        assert_eq!(cards[1].id, sub2.id);
        assert_eq!(cards[1].asset_count, 1);
        assert_eq!(cards[1].total_count, 1);
        assert_eq!(cards[1].samples.len(), 1);
        assert_eq!(cards[1].samples[0].id, "a2");
    }
}
