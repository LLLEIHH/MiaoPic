//! 画廊子文件夹预览卡片查询（直接子文件夹 + 递归统计 + 封面/叠纸样例素材）。

use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection};

use crate::error::MiaoResult;

use super::query::prefix_upper_bound;
use super::util::{in_placeholders, join_root_rel, SQL_IN_CHUNK};

/// 子文件夹预览卡片上的单个样例素材（用于文件夹底板封面与内部堆叠缩略图页）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderSampleAsset {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    pub file_hash: String,
    pub abs_path: String,
    pub is_offline: bool,
}

/// 预览图画廊中展示的子文件夹卡片数据。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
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

const MAX_SAMPLES_PER_FOLDER: usize = 4;

/// 维护单个子文件夹按 `(imported_at DESC, id ASC)` 排序的 Top-4 轻量候选槽，
/// 取代 SQLite 宽行 `ROW_NUMBER() OVER (PARTITION BY ...)` 临时 B-Tree 排序。
fn push_top_sample(top: &mut Vec<(i64, String)>, imported_at: i64, asset_id: String) {
    let cmp_key = |a: &(i64, String), b: &(i64, String)| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1));
    let cand = (imported_at, asset_id);
    if top.len() >= MAX_SAMPLES_PER_FOLDER && top.last().is_some_and(|l| cmp_key(&cand, l).is_ge()) {
        return;
    }
    let pos = top.partition_point(|x| cmp_key(x, &cand).is_lt());
    if pos < MAX_SAMPLES_PER_FOLDER {
        top.insert(pos, cand);
        top.truncate(MAX_SAMPLES_PER_FOLDER);
    }
}

fn chunked_count_map(
    conn: &Connection,
    ids: &[&str],
    sql_for_ph: impl Fn(&str) -> String,
) -> MiaoResult<HashMap<String, i64>> {
    let mut out = HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        let mut stmt = conn.prepare(&sql_for_ph(&ph))?;
        for row in stmt.query_map(binds.as_slice(), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (k, cnt) = row?;
            out.insert(k, cnt);
        }
    }
    Ok(out)
}

/// 查询某父文件夹下的全部**直接**子文件夹卡片信息。
pub fn list_subfolder_cards(
    conn: &Connection,
    parent_folder_id: &str,
) -> MiaoResult<Vec<SubfolderCard>> {
    let children: Vec<(String, String, Option<String>)> = conn
        .prepare_cached(
            "SELECT id, name, color FROM folders WHERE parent_id = ?1 ORDER BY sort_order ASC, id ASC",
        )?
        .query_map([parent_folder_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;

    if children.is_empty() {
        return Ok(Vec::new());
    }

    // 1) 一次性分片批量统计直属素材数与子目录数
    let child_ids: Vec<&str> = children.iter().map(|(id, ..)| id.as_str()).collect();
    let direct_counts = chunked_count_map(conn, &child_ids, |ph| {
        format!(
            "SELECT af.folder_id, COUNT(*) FROM asset_folders af
             JOIN assets a ON a.id = af.asset_id
             WHERE af.folder_id IN ({ph}) AND a.is_trashed = 0
             GROUP BY af.folder_id"
        )
    })?;
    let child_dir_counts = chunked_count_map(conn, &child_ids, |ph| {
        format!("SELECT parent_id, COUNT(*) FROM folders WHERE parent_id IN ({ph}) GROUP BY parent_id")
    })?;

    // 2) 单遍窄列扫描统计递归总数并维护 Top-4 `(imported_at, asset_id)`，随后仅对至多 `4*N` 条回表
    let any_has_subfolders = child_ids
        .iter()
        .any(|&id| child_dir_counts.get(id).copied().unwrap_or(0) > 0);
    let mut recursive_counts = HashMap::with_capacity(children.len());
    let mut top_ids_by_child: HashMap<String, Vec<(i64, String)>> =
        HashMap::with_capacity(children.len());

    if any_has_subfolders {
        let parent_path: String = conn
            .prepare_cached("SELECT path FROM folders WHERE id = ?1")?
            .query_row([parent_folder_id], |r| r.get(0))?;
        let parent_upper = prefix_upper_bound(&parent_path);
        // SQLite SUBSTR 索引 1-based 且按 Unicode 字符计数
        let child_id_start = parent_path.chars().count() as i64 + 1;

        let mut sstmt = conn.prepare_cached(
            "WITH sub AS (
                 SELECT id, SUBSTR(path, ?3, INSTR(SUBSTR(path, ?3), '/') - 1) AS direct_child_id
                 FROM folders WHERE path > ?1 AND path < ?2
             ),
             distinct_assets AS (
                 SELECT DISTINCT sub.direct_child_id, af.asset_id
                 FROM sub JOIN asset_folders af ON af.folder_id = sub.id
             )
             SELECT da.direct_child_id, a.id, a.imported_at
             FROM distinct_assets da
             JOIN assets a ON a.id = da.asset_id
             WHERE a.is_trashed = 0",
        )?;
        for row in sstmt.query_map(params![&parent_path, &parent_upper, child_id_start], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
        })? {
            let (cid, aid, imported_at) = row?;
            *recursive_counts.entry(cid.clone()).or_insert(0) += 1;
            let top = top_ids_by_child
                .entry(cid)
                .or_insert_with(|| Vec::with_capacity(MAX_SAMPLES_PER_FOLDER + 1));
            push_top_sample(top, imported_at, aid);
        }
    } else {
        recursive_counts = direct_counts.clone();
        let non_empty: Vec<&str> = child_ids
            .iter()
            .copied()
            .filter(|&id| direct_counts.get(id).copied().unwrap_or(0) > 0)
            .collect();
        for chunk in non_empty.chunks(SQL_IN_CHUNK) {
            let ph = in_placeholders(1, chunk.len());
            let binds: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
            let mut sstmt = conn.prepare(&format!(
                "SELECT af.folder_id, a.id, a.imported_at
                 FROM asset_folders af JOIN assets a ON a.id = af.asset_id
                 WHERE af.folder_id IN ({ph}) AND a.is_trashed = 0"
            ))?;
            for row in sstmt.query_map(binds.as_slice(), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
            })? {
                let (cid, aid, imported_at) = row?;
                let top = top_ids_by_child
                    .entry(cid)
                    .or_insert_with(|| Vec::with_capacity(MAX_SAMPLES_PER_FOLDER + 1));
                push_top_sample(top, imported_at, aid);
            }
        }
    }

    // 3) 对去重后的 Top-4 资产 ID 一次性分片回表拉取完整预览字段
    let mut seen_ids = HashSet::new();
    let unique_sample_ids: Vec<&str> = top_ids_by_child
        .values()
        .flat_map(|list| list.iter().map(|(_, aid)| aid.as_str()))
        .filter(|aid| seen_ids.insert(*aid))
        .collect();

    let mut hydrated = HashMap::with_capacity(unique_sample_ids.len());
    for chunk in unique_sample_ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        let mut hstmt = conn.prepare(&format!(
            "SELECT a.id, a.file_name, a.ext, a.file_hash, r.root_path, a.rel_path,
                    CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END AS is_offline
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.id IN ({ph})"
        ))?;
        for row in hstmt.query_map(binds.as_slice(), |r| {
            let (rp, rel): (String, String) = (r.get(4)?, r.get(5)?);
            Ok(FolderSampleAsset {
                id: r.get(0)?,
                file_name: r.get(1)?,
                ext: r.get(2)?,
                file_hash: r.get(3)?,
                abs_path: join_root_rel(&rp, &rel),
                is_offline: r.get::<_, i64>(6)? == 1,
            })
        })? {
            let sample = row?;
            hydrated.insert(sample.id.clone(), sample);
        }
    }

    Ok(children
        .into_iter()
        .map(|(id, name, color)| {
            let asset_count = direct_counts.get(&id).copied().unwrap_or(0);
            let child_folder_count = child_dir_counts.get(&id).copied().unwrap_or(0);
            let total_count = if child_folder_count == 0 {
                asset_count
            } else {
                recursive_counts.remove(&id).unwrap_or(0)
            };
            let samples = top_ids_by_child
                .remove(&id)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(_, aid)| hydrated.get(&aid).cloned())
                .collect();
            SubfolderCard {
                id,
                name,
                color,
                asset_count,
                total_count,
                child_folder_count,
                samples,
            }
        })
        .collect())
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
