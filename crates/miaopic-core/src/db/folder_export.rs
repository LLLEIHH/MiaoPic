//! 文件夹层级导出：将指定文件夹及其所有子文件夹按层级顺序导出到目标磁盘目录。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use super::folders::{self, Folder};
use super::util::{join_root_rel_path, sanitize_fs_component};

/// 文件夹层级导出统计结果。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportFolderResult {
    pub folder_id: String,
    pub folder_name: String,
    pub export_root_path: String,
    pub exported_folders: usize,
    pub exported_files: usize,
    pub missing_files: usize,
    pub failed_files: usize,
    pub total_bytes: u64,
}

struct FolderAssetRow {
    file_name: String,
    ext: String,
    abs_path: PathBuf,
}

/// 在 `parent` 目录下分配不冲突的子目录名（优先原名，冲突时追加 ` (2)`、` (3)`）。
fn pick_unique_dir(parent: &Path, desired_name: &str, used_lower: &mut HashSet<String>) -> PathBuf {
    let base = sanitize_fs_component(desired_name, "未命名文件夹");
    for idx in 1usize.. {
        let cand_name = if idx == 1 {
            base.clone()
        } else {
            format!("{base} ({idx})")
        };
        let key = cand_name.to_ascii_lowercase();
        let cand_path = parent.join(&cand_name);
        if !used_lower.contains(&key) && !cand_path.exists() {
            used_lower.insert(key);
            return cand_path;
        }
    }
    unreachable!()
}

/// 拆分主文件名与扩展名，并在目录内分配不冲突的文件路径。
fn pick_unique_file(dir: &Path, raw_name: &str, ext: &str) -> PathBuf {
    let clean_name = sanitize_fs_component(raw_name, "asset");
    let clean_ext = ext.trim().trim_start_matches('.');
    let full_name = if !clean_ext.is_empty()
        && !clean_name
            .to_ascii_lowercase()
            .ends_with(&format!(".{}", clean_ext.to_ascii_lowercase()))
    {
        format!("{clean_name}.{clean_ext}")
    } else {
        clean_name
    };

    let candidate = dir.join(&full_name);
    if !candidate.exists() {
        return candidate;
    }

    let (stem, suffix) = match full_name.rfind('.') {
        Some(pos) if pos > 0 => (&full_name[..pos], &full_name[pos..]),
        _ => (full_name.as_str(), ""),
    };
    for idx in 2usize.. {
        let next = dir.join(format!("{stem} ({idx}){suffix}"));
        if !next.exists() {
            return next;
        }
    }
    unreachable!()
}

fn paths_refer_same_file(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

struct FolderExportPlan {
    root_folder: Folder,
    folder_by_id: HashMap<String, Folder>,
    children_map: HashMap<String, Vec<String>>,
    assets_by_folder: HashMap<String, Vec<FolderAssetRow>>,
}

fn build_export_plan(conn: &Connection, folder_id: &str) -> MiaoResult<FolderExportPlan> {
    let root_folder = folders::get(conn, folder_id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {folder_id} 不存在")))?;

    let subtree = folders::descendants(conn, folder_id)?;
    let mut folder_by_id: HashMap<String, Folder> = HashMap::with_capacity(subtree.len());
    let mut children_map: HashMap<String, Vec<String>> = HashMap::new();
    for f in subtree {
        if let Some(ref pid) = f.parent_id {
            if f.id != root_folder.id {
                children_map.entry(pid.clone()).or_default().push(f.id.clone());
            }
        }
        folder_by_id.insert(f.id.clone(), f);
    }

    // 同级子文件夹严格按文件夹树顺序（sort_order ASC, name ASC, id ASC）排列
    for child_ids in children_map.values_mut() {
        child_ids.sort_by(|a, b| {
            let (fa, fb) = (&folder_by_id[a], &folder_by_id[b]);
            fa.sort_order
                .cmp(&fb.sort_order)
                .then_with(|| fa.name.cmp(&fb.name))
                .then_with(|| fa.id.cmp(&fb.id))
        });
    }

    let (lower, upper) = folders::path_range(&root_folder.path);
    let mut assets_by_folder: HashMap<String, Vec<FolderAssetRow>> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT af.folder_id, a.file_name, a.ext, r.root_path, a.rel_path
             FROM asset_folders af
             JOIN folders f ON f.id = af.folder_id
             JOIN assets a ON a.id = af.asset_id
             JOIN library_roots r ON r.id = a.root_id
             WHERE f.path >= ?1 AND f.path < ?2 AND a.is_trashed = 0
             ORDER BY af.folder_id ASC, a.file_name ASC, a.id ASC",
        )?;
        for row in stmt.query_map(params![lower, upper], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })? {
            let (fid, file_name, ext, root_path, rel_path) = row?;
            let abs_path = join_root_rel_path(&root_path, &rel_path);
            assets_by_folder
                .entry(fid)
                .or_default()
                .push(FolderAssetRow { file_name, ext, abs_path });
        }
    }

    Ok(FolderExportPlan { root_folder, folder_by_id, children_map, assets_by_folder })
}

fn execute_export_plan(
    plan: FolderExportPlan,
    target_parent_dir: &Path,
) -> MiaoResult<ExportFolderResult> {
    fs::create_dir_all(target_parent_dir)
        .map_err(|e| MiaoError::Unknown(format!("无法创建导出目标目录：{e}")))?;

    let export_root_dir = pick_unique_dir(target_parent_dir, &plan.root_folder.name, &mut HashSet::new());
    let mut result = ExportFolderResult {
        folder_id: plan.root_folder.id.clone(),
        folder_name: plan.root_folder.name.clone(),
        export_root_path: export_root_dir.to_string_lossy().into_owned(),
        exported_folders: 0,
        exported_files: 0,
        missing_files: 0,
        failed_files: 0,
        total_bytes: 0,
    };

    // 前序 DFS 严格按层级顺序逐层创建目录并导出素材
    let mut stack = vec![(plan.root_folder.id, export_root_dir)];
    while let Some((cur_id, cur_dir)) = stack.pop() {
        fs::create_dir_all(&cur_dir)
            .map_err(|e| MiaoError::Unknown(format!("创建导出目录失败（{}）：{e}", cur_dir.display())))?;
        result.exported_folders += 1;

        if let Some(items) = plan.assets_by_folder.get(&cur_id) {
            for item in items {
                if !item.abs_path.is_file() {
                    result.missing_files += 1;
                    continue;
                }
                let dst = pick_unique_file(&cur_dir, &item.file_name, &item.ext);
                if paths_refer_same_file(&item.abs_path, &dst) {
                    result.failed_files += 1;
                    continue;
                }
                match fs::copy(&item.abs_path, &dst) {
                    Ok(bytes) => {
                        result.exported_files += 1;
                        result.total_bytes += bytes;
                    }
                    Err(_) => result.failed_files += 1,
                }
            }
        }

        if let Some(child_ids) = plan.children_map.get(&cur_id) {
            let mut used_names = HashSet::new();
            let planned: Vec<(String, PathBuf)> = child_ids
                .iter()
                .filter_map(|cid| {
                    let cf = plan.folder_by_id.get(cid)?;
                    Some((cid.clone(), pick_unique_dir(&cur_dir, &cf.name, &mut used_names)))
                })
                .collect();
            stack.extend(planned.into_iter().rev());
        }
    }

    Ok(result)
}

/// 将指定文件夹及其全部子文件夹按层级顺序导出到 `target_parent_dir/<文件夹名>` 下。
pub fn export_folder_tree(
    conn: &Connection,
    folder_id: &str,
    target_parent_dir: &Path,
) -> MiaoResult<ExportFolderResult> {
    if target_parent_dir.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("导出目标目录不得为空".into()));
    }
    let plan = build_export_plan(conn, folder_id)?;
    execute_export_plan(plan, target_parent_dir)
}

/// 连接池版本：短 RO 读取目录树与素材路径 → 释放池锁 → 锁外执行全部磁盘目录创建与大文件复制。
pub fn export_folder_tree_pooled(
    db_path: &Path,
    folder_id: &str,
    target_parent_dir: &Path,
) -> MiaoResult<ExportFolderResult> {
    if target_parent_dir.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("导出目标目录不得为空".into()));
    }
    let plan = super::pool::with_ro(db_path, |db| build_export_plan(db.conn(), folder_id))?;
    execute_export_plan(plan, target_parent_dir)
}

struct LibraryExportPlan {
    library_name: String,
    folder_by_id: HashMap<String, Folder>,
    top_folder_ids: Vec<String>,
    children_map: HashMap<String, Vec<String>>,
    assets_by_folder: HashMap<String, Vec<FolderAssetRow>>,
    uncategorized_assets: Vec<FolderAssetRow>,
}

fn build_library_export_plan(conn: &Connection, library_name: &str) -> MiaoResult<LibraryExportPlan> {
    let all_folders = folders::list_all(conn)?;
    let mut folder_by_id: HashMap<String, Folder> = HashMap::with_capacity(all_folders.len());
    let mut top_folder_ids: Vec<String> = Vec::new();
    let mut children_map: HashMap<String, Vec<String>> = HashMap::new();

    for f in all_folders {
        folder_by_id.insert(f.id.clone(), f);
    }
    for f in folder_by_id.values() {
        match &f.parent_id {
            Some(pid) if folder_by_id.contains_key(pid) => {
                children_map.entry(pid.clone()).or_default().push(f.id.clone());
            }
            _ => top_folder_ids.push(f.id.clone()),
        }
    }
    let cmp_folders = |a: &String, b: &String| {
        let (fa, fb) = (&folder_by_id[a], &folder_by_id[b]);
        fa.sort_order
            .cmp(&fb.sort_order)
            .then_with(|| fa.name.cmp(&fb.name))
            .then_with(|| fa.id.cmp(&fb.id))
    };
    top_folder_ids.sort_by(cmp_folders);
    for child_ids in children_map.values_mut() {
        child_ids.sort_by(cmp_folders);
    }

    let mut assets_by_folder: HashMap<String, Vec<FolderAssetRow>> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT af.folder_id, a.file_name, a.ext, r.root_path, a.rel_path
             FROM asset_folders af
             JOIN assets a ON a.id = af.asset_id
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0
             ORDER BY af.folder_id ASC, a.file_name ASC, a.id ASC",
        )?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })? {
            let (fid, file_name, ext, root_path, rel_path) = row?;
            if folder_by_id.contains_key(&fid) {
                let abs_path = join_root_rel_path(&root_path, &rel_path);
                assets_by_folder
                    .entry(fid)
                    .or_default()
                    .push(FolderAssetRow { file_name, ext, abs_path });
            }
        }
    }

    let mut uncategorized_assets: Vec<FolderAssetRow> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT a.file_name, a.ext, r.root_path, a.rel_path
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0
               AND NOT EXISTS (SELECT 1 FROM asset_folders af WHERE af.asset_id = a.id)
             ORDER BY a.file_name ASC, a.id ASC",
        )?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })? {
            let (file_name, ext, root_path, rel_path) = row?;
            let abs_path = join_root_rel_path(&root_path, &rel_path);
            uncategorized_assets.push(FolderAssetRow { file_name, ext, abs_path });
        }
    }

    let trimmed = library_name.trim();
    let final_name = if trimmed.is_empty() {
        "MiaoPic素材库".to_string()
    } else {
        trimmed.to_string()
    };

    Ok(LibraryExportPlan {
        library_name: final_name,
        folder_by_id,
        top_folder_ids,
        children_map,
        assets_by_folder,
        uncategorized_assets,
    })
}

fn copy_rows_to_dir(rows: &[FolderAssetRow], dir: &Path, result: &mut ExportFolderResult) {
    for item in rows {
        if !item.abs_path.is_file() {
            result.missing_files += 1;
            continue;
        }
        let dst = pick_unique_file(dir, &item.file_name, &item.ext);
        if paths_refer_same_file(&item.abs_path, &dst) {
            result.failed_files += 1;
            continue;
        }
        match fs::copy(&item.abs_path, &dst) {
            Ok(bytes) => {
                result.exported_files += 1;
                result.total_bytes += bytes;
            }
            Err(_) => result.failed_files += 1,
        }
    }
}

fn execute_library_export_plan(
    plan: LibraryExportPlan,
    target_parent_dir: &Path,
) -> MiaoResult<ExportFolderResult> {
    fs::create_dir_all(target_parent_dir)
        .map_err(|e| MiaoError::Unknown(format!("无法创建导出目标目录：{e}")))?;

    let export_root_dir = pick_unique_dir(target_parent_dir, &plan.library_name, &mut HashSet::new());
    fs::create_dir_all(&export_root_dir).map_err(|e| {
        MiaoError::Unknown(format!("创建素材库导出根目录失败（{}）：{e}", export_root_dir.display()))
    })?;

    let mut result = ExportFolderResult {
        folder_id: String::new(),
        folder_name: plan.library_name,
        export_root_path: export_root_dir.to_string_lossy().into_owned(),
        exported_folders: 0,
        exported_files: 0,
        missing_files: 0,
        failed_files: 0,
        total_bytes: 0,
    };

    copy_rows_to_dir(&plan.uncategorized_assets, &export_root_dir, &mut result);

    let mut used_root_names = HashSet::new();
    let mut stack: Vec<(String, PathBuf)> = plan
        .top_folder_ids
        .iter()
        .filter_map(|cid| {
            let cf = plan.folder_by_id.get(cid)?;
            Some((cid.clone(), pick_unique_dir(&export_root_dir, &cf.name, &mut used_root_names)))
        })
        .collect();
    stack.reverse();

    while let Some((cur_id, cur_dir)) = stack.pop() {
        fs::create_dir_all(&cur_dir)
            .map_err(|e| MiaoError::Unknown(format!("创建导出目录失败（{}）：{e}", cur_dir.display())))?;
        result.exported_folders += 1;

        if let Some(items) = plan.assets_by_folder.get(&cur_id) {
            copy_rows_to_dir(items, &cur_dir, &mut result);
        }

        if let Some(child_ids) = plan.children_map.get(&cur_id) {
            let mut used_names = HashSet::new();
            let planned: Vec<(String, PathBuf)> = child_ids
                .iter()
                .filter_map(|cid| {
                    let cf = plan.folder_by_id.get(cid)?;
                    Some((cid.clone(), pick_unique_dir(&cur_dir, &cf.name, &mut used_names)))
                })
                .collect();
            stack.extend(planned.into_iter().rev());
        }
    }

    Ok(result)
}

/// 将整个素材库按文件夹树层级导出到 `target_parent_dir/<库名>` 下（未分类素材直接导出到库根目录）。
pub fn export_library_folder_tree(
    conn: &Connection,
    library_name: &str,
    target_parent_dir: &Path,
) -> MiaoResult<ExportFolderResult> {
    if target_parent_dir.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("导出目标目录不得为空".into()));
    }
    let plan = build_library_export_plan(conn, library_name)?;
    execute_library_export_plan(plan, target_parent_dir)
}

/// 连接池版本：短 RO 读取全库文件夹树与素材路径 → 释放池锁 → 锁外执行全部磁盘目录创建与大文件复制。
pub fn export_library_folder_tree_pooled(
    db_path: &Path,
    library_name: &str,
    target_parent_dir: &Path,
) -> MiaoResult<ExportFolderResult> {
    if target_parent_dir.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("导出目标目录不得为空".into()));
    }
    let plan = super::pool::with_ro(db_path, |db| build_library_export_plan(db.conn(), library_name))?;
    execute_library_export_plan(plan, target_parent_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{migrate, roots, Db, OpenMode};

    fn make_temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("miaopic_export_folder_{tag}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn insert_asset(
        conn: &Connection,
        id: &str,
        root_id: &str,
        rel_path: &str,
        file_name: &str,
        ext: &str,
        is_trashed: i32,
    ) {
        conn.execute(
            "INSERT INTO assets
             (id, root_id, rel_path, file_name, ext, file_size, file_hash, natural_width, natural_height,
              aspect_ratio, color_mode, bit_depth, rating, note, source_url, is_offline, is_trashed,
              mtime_ms, imported_at, updated_at, hlc_ts)
             VALUES (?1, ?2, ?3, ?4, ?5, 10, 'h', 100, 100, 1.0, 'RGB', 8, 0, '', '', 0, ?6, 0, 1, 1, '')",
            params![id, root_id, rel_path, file_name, ext, is_trashed],
        )
        .unwrap();
    }

    #[test]
    fn exports_nested_folder_hierarchy_in_order_and_handles_collisions() {
        let base = make_temp_dir("hierarchy");
        let lib_dir = base.join("lib");
        let export_target = base.join("out");
        fs::create_dir_all(&lib_dir).unwrap();
        fs::create_dir_all(&export_target).unwrap();

        fs::write(lib_dir.join("hero.png"), b"HERO_PNG_BYTES").unwrap();
        fs::write(lib_dir.join("dup1.png"), b"DUP_ONE").unwrap();
        fs::write(lib_dir.join("dup2.png"), b"DUP_TWO").unwrap();
        fs::write(lib_dir.join("deep.jpg"), b"DEEP_JPG").unwrap();
        fs::write(lib_dir.join("deleted.png"), b"DELETED").unwrap();

        let db_path = base.join("library.db");
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        let root = roots::create(
            db.conn(),
            roots::NewLibraryRoot {
                name: "主库",
                root_path: &lib_dir.to_string_lossy(),
                volume_id: None,
                mode: roots::RootMode::Managed,
            },
        )
        .unwrap();

        let parent = folders::create(db.conn(), None, "角色参考").unwrap();
        let child_a = folders::create(db.conn(), Some(&parent.id), "立绘").unwrap();
        let child_empty = folders::create(db.conn(), Some(&parent.id), "空子目录").unwrap();
        let grand = folders::create(db.conn(), Some(&child_a.id), "配色:方案?").unwrap();

        insert_asset(db.conn(), "a1", &root.id, "hero.png", "hero.png", "png", 0);
        insert_asset(db.conn(), "a2", &root.id, "dup1.png", "same.png", "png", 0);
        insert_asset(db.conn(), "a3", &root.id, "dup2.png", "same.png", "png", 0);
        insert_asset(db.conn(), "a4", &root.id, "deep.jpg", "deep", "jpg", 0);
        insert_asset(db.conn(), "a5", &root.id, "missing.png", "missing.png", "png", 0);
        insert_asset(db.conn(), "a6", &root.id, "deleted.png", "deleted.png", "png", 1);

        let link = |aid: &str, fid: &str| {
            db.conn()
                .execute(
                    "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, 1)",
                    params![aid, fid],
                )
                .unwrap();
        };
        link("a1", &parent.id);
        link("a2", &child_a.id);
        link("a3", &child_a.id);
        link("a4", &grand.id);
        link("a5", &grand.id);
        link("a6", &parent.id);

        // 顺带验证 plan_dissolve 对根级与子级文件夹的精确计数
        let root_plan = folders::plan_dissolve(db.conn(), &parent.id).unwrap();
        assert_eq!(root_plan.parent_name, None);
        assert_eq!(root_plan.direct_child_folder_count, 2);
        assert_eq!(root_plan.direct_asset_count, 1);
        assert_eq!(root_plan.uncategorized_asset_count, 1);

        let child_plan = folders::plan_dissolve(db.conn(), &child_a.id).unwrap();
        assert_eq!(child_plan.parent_name.as_deref(), Some("角色参考"));
        assert_eq!(child_plan.direct_child_folder_count, 1);
        assert_eq!(child_plan.direct_asset_count, 2);
        assert_eq!(child_plan.uncategorized_asset_count, 0);

        let res = export_folder_tree(db.conn(), &parent.id, &export_target).unwrap();
        assert_eq!(res.exported_folders, 4);
        assert_eq!(res.exported_files, 4);
        assert_eq!(res.missing_files, 1);
        assert_eq!(res.failed_files, 0);

        let root_out = PathBuf::from(&res.export_root_path);
        assert_eq!(root_out, export_target.join("角色参考"));
        assert_eq!(fs::read(root_out.join("hero.png")).unwrap(), b"HERO_PNG_BYTES");
        assert!(!root_out.join("deleted.png").exists());
        assert!(root_out.join(&child_empty.name).is_dir());
        assert!(root_out.join("立绘").join("same.png").is_file());
        assert!(root_out.join("立绘").join("same (2).png").is_file());
        assert_eq!(
            fs::read(root_out.join("立绘").join("配色_方案_").join("deep.jpg")).unwrap(),
            b"DEEP_JPG"
        );

        // 再次导出到同一目录应自动去重为「角色参考 (2)」不覆盖原目录
        let res2 = export_folder_tree(db.conn(), &parent.id, &export_target).unwrap();
        assert_eq!(PathBuf::from(&res2.export_root_path), export_target.join("角色参考 (2)"));

        let _ = db.close();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn exports_full_library_hierarchy_with_uncategorized_assets() {
        let base = make_temp_dir("full_lib");
        let lib_dir = base.join("lib");
        let export_target = base.join("out");
        fs::create_dir_all(&lib_dir).unwrap();
        fs::create_dir_all(&export_target).unwrap();

        fs::write(lib_dir.join("u1.png"), b"UNCAT_1").unwrap();
        fs::write(lib_dir.join("c1.png"), b"CAT_1").unwrap();
        fs::write(lib_dir.join("c2.jpg"), b"CAT_2").unwrap();
        fs::write(lib_dir.join("trash.png"), b"TRASH").unwrap();

        let db_path = base.join("library.db");
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        let root = roots::create(
            db.conn(),
            roots::NewLibraryRoot {
                name: "主库",
                root_path: &lib_dir.to_string_lossy(),
                volume_id: None,
                mode: roots::RootMode::Managed,
            },
        )
        .unwrap();

        let f1 = folders::create(db.conn(), None, "建筑").unwrap();
        let f1_sub = folders::create(db.conn(), Some(&f1.id), "夜景").unwrap();
        let _f2_empty = folders::create(db.conn(), None, "待整理").unwrap();

        insert_asset(db.conn(), "u1", &root.id, "u1.png", "u1.png", "png", 0);
        insert_asset(db.conn(), "c1", &root.id, "c1.png", "c1.png", "png", 0);
        insert_asset(db.conn(), "c2", &root.id, "c2.jpg", "c2.jpg", "jpg", 0);
        insert_asset(db.conn(), "tr", &root.id, "trash.png", "trash.png", "png", 1);

        db.conn()
            .execute(
                "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES ('c1', ?1, 1), ('c2', ?2, 2)",
                params![f1.id, f1_sub.id],
            )
            .unwrap();

        let res = export_library_folder_tree(db.conn(), "我的灵感库", &export_target).unwrap();
        assert_eq!(res.exported_folders, 3);
        assert_eq!(res.exported_files, 3);
        assert_eq!(res.missing_files, 0);

        let out_root = PathBuf::from(&res.export_root_path);
        assert_eq!(out_root, export_target.join("我的灵感库"));
        assert_eq!(fs::read(out_root.join("u1.png")).unwrap(), b"UNCAT_1");
        assert_eq!(fs::read(out_root.join("建筑").join("c1.png")).unwrap(), b"CAT_1");
        assert_eq!(fs::read(out_root.join("建筑").join("夜景").join("c2.jpg")).unwrap(), b"CAT_2");
        assert!(out_root.join("待整理").is_dir());
        assert!(!out_root.join("trash.png").exists());

        let _ = db.close();
        let _ = fs::remove_dir_all(&base);
    }
}
