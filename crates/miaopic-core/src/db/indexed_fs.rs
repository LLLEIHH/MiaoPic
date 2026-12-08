//! 索引素材库的文件夹 ↔ 真实磁盘目录映射与多分组文件操作。
//!
//! 当素材库的主根目录为 `RootMode::Indexed` 且与 `db_path` 所在目录一致时：
//! - 库内文件夹树与磁盘子目录一一对应；
//! - 导入素材自动落盘到目标文件夹对应的真实目录；
//! - 多文件夹归类支持「只保存一份、其他引用」或「每个文件夹保存独立副本」；
//! - 删除/移出真实路径文件时，可检测其他引用文件夹并支持原地无损迁移。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{MiaoError, MiaoResult};

use super::folders;
use super::fts;
use super::migrate::now_ms;
use super::plugin_store;
use super::roots::{self, LibraryRoot, RootMode};

/// 库级扩展元数据 `plugin_kv` 命名空间。
pub const LIB_KV_PLUGIN_ID: &str = "miaopic.library";
/// 显式绑定的主索引根目录 ID（用于本机 DB + NAS 共享索引目录分离模式）。
pub const LIB_KV_PRIMARY_INDEXED_ROOT: &str = "primary_indexed_root_id";
/// NAS 共享索引库的跨设备稳定库 ID（来自 `<NAS目录>/.miaopic-sync/manifest.json`）。
pub const LIB_KV_NAS_LIBRARY_ID: &str = "nas_library_id";

/// 索引库多文件夹归类检测结果。
#[derive(Debug, Clone, Default)]
pub struct IndexedAssignPlan {
    pub is_indexed_library: bool,
    pub needs_confirm: bool,
    pub conflict_count: usize,
    pub sample_file_name: String,
    pub target_folder_names: Vec<String>,
}

/// 引用文件夹候选目标。
#[derive(Debug, Clone)]
pub struct CandidateFolder {
    pub id: String,
    pub name: String,
}

/// 索引库删除/移除真实路径文件检测结果。
#[derive(Debug, Clone, Default)]
pub struct IndexedDeletePlan {
    pub is_indexed_library: bool,
    pub needs_confirm: bool,
    pub affected_count: usize,
    pub sample_file_name: String,
    pub source_folder_id: String,
    pub source_folder_name: String,
    pub candidate_folders: Vec<CandidateFolder>,
}

/// 规范化路径用于跨斜杠与大小写（Windows）比较。
pub fn normalize_path_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let trimmed = s.trim_end_matches('/');
    #[cfg(windows)]
    {
        trimmed.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

fn read_kv_string(conn: &Connection, plugin_id: &str, key: &str) -> MiaoResult<Option<String>> {
    let Some(raw) = plugin_store::kv_get(conn, plugin_id, key)? else {
        return Ok(None);
    };
    let parsed = serde_json::from_str::<String>(&raw).unwrap_or(raw);
    let trimmed = parsed.trim().to_string();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed))
    }
}

/// 判断当前库是否为“索引素材库”（显式 NAS 共享索引库，或主根为 `RootMode::Indexed` 且根路径即 `db_path` 所在目录）。
pub fn primary_indexed_root(conn: &Connection, db_path: &Path) -> MiaoResult<Option<LibraryRoot>> {
    if let Some(root_id) = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT)? {
        if let Some(root) = roots::get(conn, &root_id)? {
            if root.mode == RootMode::Indexed {
                return Ok(Some(root));
            }
        }
    }
    let all = roots::list(conn)?;
    let Some(first) = all.first() else {
        return Ok(None);
    };
    if first.mode != RootMode::Indexed {
        return Ok(None);
    }
    if let Some(db_dir) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if normalize_path_key(Path::new(&first.root_path)) == normalize_path_key(db_dir) {
            return Ok(Some(first.clone()));
        }
    }
    Ok(None)
}

/// 判断当前库是否为「NAS 共享索引库」，返回 `(Indexed 主根, 跨设备 nas_library_id)`。
pub fn nas_shared_root(conn: &Connection) -> MiaoResult<Option<(LibraryRoot, String)>> {
    let Some(root_id) = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT)? else {
        return Ok(None);
    };
    let Some(nas_lib_id) = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_NAS_LIBRARY_ID)? else {
        return Ok(None);
    };
    let Some(root) = roots::get(conn, &root_id)? else {
        return Ok(None);
    };
    if root.mode != RootMode::Indexed {
        return Ok(None);
    }
    Ok(Some((root, nas_lib_id)))
}

/// 清洗单个目录/文件名片段中的非法字符。
pub fn sanitize_name_component(raw: &str, fallback: &str) -> String {
    let mut s: String = raw
        .trim()
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect();
    while s.ends_with(' ') || s.ends_with('.') {
        s.pop();
    }
    let s = s.trim();
    if s.is_empty() || s == "." || s == ".." {
        fallback.to_string()
    } else {
        s.to_string()
    }
}

/// 将库内文件夹 ID 映射为相对索引根目录的目录路径片段（如 `["角色", "立绘"]`）。
pub fn folder_name_chain(conn: &Connection, folder_id: &str) -> MiaoResult<Vec<String>> {
    let mut chain = Vec::new();
    let mut cur = Some(folder_id.to_string());
    let mut guard = 0usize;
    while let Some(fid) = cur {
        guard += 1;
        if guard > 64 {
            break;
        }
        let Some(f) = folders::get(conn, &fid)? else {
            break;
        };
        chain.push(sanitize_name_component(&f.name, &f.id));
        cur = f.parent_id;
    }
    chain.reverse();
    Ok(chain)
}

/// 解析库内文件夹对应的相对正斜杠路径（根目录返回空字符串）。
pub fn folder_rel_dir(conn: &Connection, folder_id: Option<&str>) -> MiaoResult<String> {
    let Some(fid) = folder_id.filter(|s| !s.is_empty()) else {
        return Ok(String::new());
    };
    let chain = folder_name_chain(conn, fid)?;
    Ok(chain.join("/"))
}

/// 解析库内文件夹对应的真实磁盘目录绝对路径。
pub fn folder_disk_dir(
    conn: &Connection,
    root_path: &Path,
    folder_id: Option<&str>,
) -> MiaoResult<PathBuf> {
    let Some(fid) = folder_id.filter(|s| !s.is_empty()) else {
        return Ok(root_path.to_path_buf());
    };
    let mut out = root_path.to_path_buf();
    for seg in folder_name_chain(conn, fid)? {
        out.push(seg);
    }
    Ok(out)
}

/// 在目标目录下生成不重名的目标文件路径。
pub fn unique_dest_path(target_dir: &Path, preferred_name: &str) -> PathBuf {
    let safe = sanitize_name_component(preferred_name, "image");
    let direct = target_dir.join(&safe);
    if !direct.exists() {
        return direct;
    }
    let p = Path::new(&safe);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "image".to_string());
    let ext = p
        .extension()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    for i in 1..10_000 {
        let cand_name = if ext.is_empty() {
            format!("{stem} ({i})")
        } else {
            format!("{stem} ({i}).{ext}")
        };
        let cand = target_dir.join(cand_name);
        if !cand.exists() {
            return cand;
        }
    }
    direct
}

/// 将文件复制到目标目录（保持原名，防重名覆盖），返回新文件路径。
pub fn copy_file_to_dir(src: &Path, target_dir: &Path, preferred_name: &str) -> MiaoResult<PathBuf> {
    fs::create_dir_all(target_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建目标目录失败: {e}")))?;
    let dest = unique_dest_path(target_dir, preferred_name);
    fs::copy(src, &dest)
        .map_err(|e| MiaoError::IoPermission(format!("复制文件到目标文件夹失败: {e}")))?;
    Ok(dest)
}

/// 将文件移动到目标目录（优先 rename，跨卷回退 copy + remove）。
pub fn move_file_to_dir(src: &Path, target_dir: &Path, preferred_name: &str) -> MiaoResult<PathBuf> {
    fs::create_dir_all(target_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建目标目录失败: {e}")))?;
    if src.parent().is_some_and(|p| normalize_path_key(p) == normalize_path_key(target_dir)) {
        return Ok(src.to_path_buf());
    }
    let dest = unique_dest_path(target_dir, preferred_name);
    if fs::rename(src, &dest).is_ok() {
        return Ok(dest);
    }
    fs::copy(src, &dest)
        .map_err(|e| MiaoError::IoPermission(format!("迁移文件失败: {e}")))?;
    let _ = fs::remove_file(src);
    Ok(dest)
}

/// 计算 `target` 相对于 `root` 的正斜杠相对路径。
pub fn rel_path_from_root(root: &Path, target: &Path) -> String {
    if let Ok(rel) = target.strip_prefix(root) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    let root_norm = normalize_path_key(root);
    let target_str = target.to_string_lossy().replace('\\', "/");
    let target_norm = normalize_path_key(target);
    let prefix = format!("{root_norm}/");
    if target_norm.starts_with(&prefix) {
        return target_str[prefix.len()..].to_string();
    }
    target_str
}

/// 在索引素材库新建文件夹后同步创建对应的真实磁盘目录。
pub fn sync_folder_create_disk(conn: &Connection, db_path: &Path, folder_id: &str) -> MiaoResult<()> {
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Ok(());
    };
    let dir = folder_disk_dir(conn, Path::new(&root.root_path), Some(folder_id))?;
    let _ = fs::create_dir_all(&dir);
    Ok(())
}

/// 在索引素材库重命名文件夹后尝试同步重命名真实磁盘目录并更新其下素材 `rel_path`。
pub fn sync_folder_rename_disk(
    conn: &Connection,
    db_path: &Path,
    folder_id: &str,
    old_rel_dir: &str,
) -> MiaoResult<()> {
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Ok(());
    };
    let new_rel_dir = folder_rel_dir(conn, Some(folder_id))?;
    if old_rel_dir.is_empty() || new_rel_dir.is_empty() || old_rel_dir == new_rel_dir {
        return Ok(());
    }
    let root_path = Path::new(&root.root_path);
    let old_disk = root_path.join(old_rel_dir);
    let new_disk = root_path.join(&new_rel_dir);
    if old_disk.exists() && !new_disk.exists() && fs::rename(&old_disk, &new_disk).is_ok() {
        let old_prefix = format!("{old_rel_dir}/");
        let new_prefix = format!("{new_rel_dir}/");
        let mut stmt = conn
            .prepare("SELECT id, rel_path FROM assets WHERE root_id = ?1")
            .map_err(db_err)?;
        let pairs: Vec<(String, String)> = stmt
            .query_map([&root.id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?
            .filter_map(Result::ok)
            .collect();
        for (aid, rel) in pairs {
            let norm = rel.replace('\\', "/");
            if let Some(rest) = norm.strip_prefix(&old_prefix) {
                let updated = format!("{new_prefix}{rest}");
                let _ = conn.execute(
                    "UPDATE assets SET rel_path = ?2, updated_at = ?3 WHERE id = ?1",
                    params![aid, updated, now_ms()],
                );
            }
        }
    }
    Ok(())
}

/// 查询某张素材当前的绝对路径、文件名及所归属的全部文件夹。
fn load_asset_location_and_folders(
    conn: &Connection,
    asset_id: &str,
) -> MiaoResult<Option<(String, PathBuf, Vec<CandidateFolder>)>> {
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT a.file_name, r.root_path, a.rel_path
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.id = ?1",
            [asset_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(db_err)?;
    let Some((file_name, root_path, rel_path)) = row else {
        return Ok(None);
    };
    let abs = if rel_path.is_empty() {
        PathBuf::from(&root_path)
    } else if Path::new(&rel_path).is_absolute() {
        PathBuf::from(&rel_path)
    } else {
        Path::new(&root_path).join(&rel_path)
    };
    let mut stmt = conn
        .prepare(
            "SELECT f.id, f.name
             FROM asset_folders af JOIN folders f ON f.id = af.folder_id
             WHERE af.asset_id = ?1
             ORDER BY af.added_at ASC",
        )
        .map_err(db_err)?;
    let folder_list: Vec<CandidateFolder> = stmt
        .query_map([asset_id], |r| {
            Ok(CandidateFolder {
                id: r.get(0)?,
                name: r.get(1)?,
            })
        })
        .map_err(db_err)?
        .filter_map(Result::ok)
        .collect();
    Ok(Some((file_name, abs, folder_list)))
}

/// 查找素材真实文件目前位于其哪一个归属文件夹中（按真实父目录匹配）。
fn find_physical_folder_id(
    conn: &Connection,
    root_path: &Path,
    abs_path: &Path,
    assigned_folders: &[CandidateFolder],
) -> MiaoResult<Option<String>> {
    let Some(parent) = abs_path.parent() else {
        return Ok(None);
    };
    let parent_key = normalize_path_key(parent);
    for f in assigned_folders {
        let dir = folder_disk_dir(conn, root_path, Some(&f.id))?;
        if normalize_path_key(&dir) == parent_key {
            return Ok(Some(f.id.clone()));
        }
    }
    Ok(None)
}

/// 预检索引素材库「添加到文件夹」是否会形成一图多文件夹（需要弹窗询问）。
pub fn plan_indexed_assign(
    conn: &Connection,
    db_path: &Path,
    asset_ids: &[String],
    target_folder_ids: &[String],
) -> MiaoResult<IndexedAssignPlan> {
    let Some(_root) = primary_indexed_root(conn, db_path)? else {
        return Ok(IndexedAssignPlan::default());
    };
    let mut plan = IndexedAssignPlan {
        is_indexed_library: true,
        ..Default::default()
    };
    if asset_ids.is_empty() || target_folder_ids.is_empty() {
        return Ok(plan);
    }

    let target_set: HashSet<&str> = target_folder_ids.iter().map(String::as_str).collect();
    for fid in target_folder_ids {
        if let Some(f) = folders::get(conn, fid)? {
            plan.target_folder_names.push(f.name);
        }
    }

    for aid in asset_ids {
        let Some((file_name, _abs_path, assigned)) = load_asset_location_and_folders(conn, aid)? else {
            continue;
        };
        let has_new_target = target_folder_ids
            .iter()
            .any(|tf| !assigned.iter().any(|f| &f.id == tf));
        if !has_new_target {
            continue;
        }
        // 已归属其他文件夹，或者目标本身包含 >= 2 个文件夹，则将形成一图多文件夹
        let has_other_existing = assigned.iter().any(|f| !target_set.contains(f.id.as_str()));
        if has_other_existing || target_folder_ids.len() > 1 {
            plan.conflict_count += 1;
            if plan.sample_file_name.is_empty() {
                plan.sample_file_name = file_name;
            }
        }
    }
    plan.needs_confirm = plan.conflict_count > 0;
    Ok(plan)
}

struct SrcAssetRow {
    file_name: String,
    ext: String,
    file_hash: String,
    file_size: i64,
    src_root_path: String,
    nat_w: i64,
    nat_h: i64,
    aspect: f64,
    color_mode: String,
    bit_depth: i64,
    icc_profile: Option<String>,
    hdr_type: String,
    rating: i64,
    note: String,
    source_url: String,
    mtime_ms: i64,
    src_rel_path: String,
}

/// 在索引素材库中实现「每个文件夹都保存一份」：将图片复制到各目标实际磁盘文件夹并生成独立素材记录。
pub fn copy_assets_to_folders(
    conn: &mut Connection,
    db_path: &Path,
    asset_ids: &[String],
    target_folder_ids: &[String],
) -> MiaoResult<usize> {
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Err(MiaoError::InvalidArgs("当前素材库不是索引素材库".into()));
    };
    let root_path = Path::new(&root.root_path);
    let now = now_ms();
    let mut created = 0usize;

    for aid in asset_ids {
        let src_row: Option<SrcAssetRow> = conn
            .query_row(
                "SELECT a.file_name, a.ext, a.file_hash, a.file_size, r.root_path,
                        a.natural_width, a.natural_height, a.aspect_ratio,
                        a.color_mode, a.bit_depth, a.icc_profile, a.hdr_type,
                        a.rating, a.note, a.source_url, a.mtime_ms, a.rel_path
                 FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE a.id = ?1",
                [aid],
                |r| {
                    Ok(SrcAssetRow {
                        file_name: r.get(0)?,
                        ext: r.get(1)?,
                        file_hash: r.get(2)?,
                        file_size: r.get(3)?,
                        src_root_path: r.get(4)?,
                        nat_w: r.get(5)?,
                        nat_h: r.get(6)?,
                        aspect: r.get(7)?,
                        color_mode: r.get(8)?,
                        bit_depth: r.get(9)?,
                        icc_profile: r.get(10)?,
                        hdr_type: r.get(11)?,
                        rating: r.get(12)?,
                        note: r.get(13)?,
                        source_url: r.get(14)?,
                        mtime_ms: r.get(15)?,
                        src_rel_path: r.get(16)?,
                    })
                },
            )
            .optional()
            .map_err(db_err)?;

        let Some(src) = src_row else {
            continue;
        };
        let SrcAssetRow {
            file_name, ext, file_hash, file_size, src_root_path,
            nat_w, nat_h, aspect, color_mode, bit_depth, icc_profile, hdr_type,
            rating, note, source_url, mtime_ms, src_rel_path,
        } = src;

        let src_abs = if src_rel_path.is_empty() {
            PathBuf::from(&src_root_path)
        } else if Path::new(&src_rel_path).is_absolute() {
            PathBuf::from(&src_rel_path)
        } else {
            Path::new(&src_root_path).join(&src_rel_path)
        };
        if !src_abs.is_file() {
            continue;
        }

        // 读取原素材色板与标签，复制到新副本中
        let colors: Vec<(i64, String, f64, f64, f64, f64)> = {
            let mut st = conn
                .prepare("SELECT rank, hex, lab_l, lab_a, lab_b, ratio FROM asset_colors WHERE asset_id = ?1")
                .map_err(db_err)?;
            let rows: Vec<_> = st
                .query_map([aid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
                .map_err(db_err)?
                .filter_map(Result::ok)
                .collect();
            rows
        };
        let tag_ids: Vec<String> = {
            let mut st = conn
                .prepare("SELECT tag_id FROM asset_tags WHERE asset_id = ?1")
                .map_err(db_err)?;
            let rows: Vec<_> = st
                .query_map([aid], |r| r.get(0))
                .map_err(db_err)?
                .filter_map(Result::ok)
                .collect();
            rows
        };

        for fid in target_folder_ids {
            let target_dir = folder_disk_dir(conn, root_path, Some(fid))?;
            // 若原文件本身已经就在这个目标文件夹，直接补关联即可，不重复复制自己
            if src_abs
                .parent()
                .is_some_and(|p| normalize_path_key(p) == normalize_path_key(&target_dir))
            {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                    params![aid, fid, now],
                );
                continue;
            }

            let dest_path = copy_file_to_dir(&src_abs, &target_dir, &file_name)?;
            let dest_rel = rel_path_from_root(root_path, &dest_path);
            let dest_name = dest_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| file_name.clone());
            let new_id = crate::db::ids::new_id();

            let tx = conn.transaction().map_err(db_err)?;
            tx.execute(
                "INSERT INTO assets
                 (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                  natural_width, natural_height, aspect_ratio,
                  color_mode, bit_depth, icc_profile, hdr_type, rating, note, source_url,
                  is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,0,0,?18,?19,?19,'')",
                params![
                    new_id, root.id, dest_rel, dest_name, ext, file_size, file_hash,
                    nat_w, nat_h, aspect, color_mode, bit_depth, icc_profile, hdr_type,
                    rating, note, source_url, mtime_ms, now
                ],
            )
            .map_err(db_err)?;

            tx.execute(
                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                params![new_id, fid, now],
            )
            .map_err(db_err)?;

            for (rank, hex, l, a, b, ratio) in &colors {
                tx.execute(
                    "INSERT OR IGNORE INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![new_id, rank, hex, l, a, b, ratio],
                )
                .map_err(db_err)?;
            }
            for tid in &tag_ids {
                tx.execute(
                    "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1, ?2, ?3)",
                    params![new_id, tid, now],
                )
                .map_err(db_err)?;
            }
            let _ = fts::refresh_for_assets(&tx, std::slice::from_ref(&new_id));
            tx.commit().map_err(db_err)?;
            created += 1;
        }
    }
    if created > 0 {
        crate::color::index::invalidate_conn(conn);
    }
    Ok(created)
}

/// 预检索引素材库删除/移除操作：是否删到了真实路径所在的那一张、且其他文件夹仍有引用。
pub fn plan_indexed_delete(
    conn: &Connection,
    db_path: &Path,
    asset_ids: &[String],
    context_folder_id: Option<&str>,
) -> MiaoResult<IndexedDeletePlan> {
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Ok(IndexedDeletePlan::default());
    };
    let mut plan = IndexedDeletePlan {
        is_indexed_library: true,
        ..Default::default()
    };
    if asset_ids.is_empty() {
        return Ok(plan);
    }

    let root_path = Path::new(&root.root_path);
    let ctx_fid = context_folder_id.filter(|s| !s.is_empty());
    let mut candidate_map: HashMap<String, String> = HashMap::new();
    let mut candidate_order: Vec<String> = Vec::new();

    for aid in asset_ids {
        let Some((file_name, abs_path, assigned)) = load_asset_location_and_folders(conn, aid)? else {
            continue;
        };
        if assigned.len() < 2 {
            continue;
        }
        let phys_fid = find_physical_folder_id(conn, root_path, &abs_path, &assigned)?;
        let Some(real_fid) = phys_fid else {
            continue;
        };

        // 如果是在具体文件夹上下文中移除/删除，只有当删的是真实路径所在的那个文件夹时才需要询问迁移；
        // 若删的是普通引用文件夹，直接解除引用即可，不影响真实文件。
        if let Some(cf) = ctx_fid {
            if cf != real_fid {
                continue;
            }
        }

        let others: Vec<&CandidateFolder> = assigned.iter().filter(|f| f.id != real_fid).collect();
        if others.is_empty() {
            continue;
        }

        plan.affected_count += 1;
        if plan.sample_file_name.is_empty() {
            plan.sample_file_name = file_name;
            plan.source_folder_id = real_fid.clone();
            plan.source_folder_name = assigned
                .iter()
                .find(|f| f.id == real_fid)
                .map(|f| f.name.clone())
                .unwrap_or_default();
        }
        for o in others {
            if !candidate_map.contains_key(&o.id) {
                candidate_map.insert(o.id.clone(), o.name.clone());
                candidate_order.push(o.id.clone());
            }
        }
    }

    for cid in candidate_order {
        if let Some(name) = candidate_map.remove(&cid) {
            plan.candidate_folders.push(CandidateFolder { id: cid, name });
        }
    }
    plan.needs_confirm = plan.affected_count > 0 && !plan.candidate_folders.is_empty();
    Ok(plan)
}

/// 将素材的真实文件迁移至指定的其他引用文件夹，更新 `assets.rel_path`，并从原文件夹解除关联。
pub fn relocate_and_detach_assets(
    conn: &mut Connection,
    db_path: &Path,
    asset_ids: &[String],
    target_folder_id: &str,
    detach_folder_id: Option<&str>,
) -> MiaoResult<usize> {
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Err(MiaoError::InvalidArgs("当前素材库不是索引素材库".into()));
    };
    let root_path = Path::new(&root.root_path);
    let target_dir = folder_disk_dir(conn, root_path, Some(target_folder_id))?;
    let now = now_ms();
    let mut moved = 0usize;

    for aid in asset_ids {
        let Some((file_name, abs_path, assigned)) = load_asset_location_and_folders(conn, aid)? else {
            continue;
        };
        let phys_fid = find_physical_folder_id(conn, root_path, &abs_path, &assigned)?;
        let effective_detach = detach_folder_id
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or(phys_fid);

        if abs_path.is_file() {
            let new_abs = move_file_to_dir(&abs_path, &target_dir, &file_name)?;
            let new_rel = rel_path_from_root(root_path, &new_abs);
            let new_name = new_abs
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| file_name.clone());

            let tx = conn.transaction().map_err(db_err)?;
            tx.execute(
                "UPDATE assets SET root_id = ?2, rel_path = ?3, file_name = ?4, updated_at = ?5 WHERE id = ?1",
                params![aid, root.id, new_rel, new_name, now],
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                params![aid, target_folder_id, now],
            )
            .map_err(db_err)?;
            if let Some(df) = &effective_detach {
                if df != target_folder_id {
                    tx.execute(
                        "DELETE FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                        params![aid, df],
                    )
                    .map_err(db_err)?;
                }
            }
            let _ = fts::refresh_for_assets(&tx, std::slice::from_ref(aid));
            tx.commit().map_err(db_err)?;
            moved += 1;
        }
    }
    Ok(moved)
}

/// 索引素材库导入前预检结果（待导入文件是否已在其他文件夹存在）。
#[derive(Debug, Clone, Default)]
pub struct IndexedImportDupPlan {
    pub needs_confirm: bool,
    pub duplicate_count: usize,
    pub sample_file_name: String,
    pub target_folder_name: String,
}

/// 预检索引库导入到目标文件夹前，待导入文件里是否存在已在其他文件夹入库的重复图片。
pub fn check_indexed_import_dups(
    conn: &Connection,
    db_path: &Path,
    paths: &[String],
    target_folder_id: Option<&str>,
) -> MiaoResult<IndexedImportDupPlan> {
    let Some(idx_root) = primary_indexed_root(conn, db_path)? else {
        return Ok(IndexedImportDupPlan::default());
    };
    let Some(target_fid) = target_folder_id.filter(|s| !s.is_empty()) else {
        return Ok(IndexedImportDupPlan::default());
    };
    let target_name = folders::get(conn, target_fid)?
        .map(|f| f.name)
        .unwrap_or_else(|| idx_root.name.clone());

    let Ok(plan) = crate::import::plan_import(paths) else {
        return Ok(IndexedImportDupPlan::default());
    };

    let mut dup_count = 0usize;
    let mut sample_name = String::new();
    for f in plan.files.iter().take(200) {
        let Ok(bytes) = fs::read(&f.path) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        let hash = crate::media::cache::content_hash(&bytes);
        let existing_id: Option<String> = conn
            .query_row(
                "SELECT id FROM assets WHERE root_id = ?1 AND file_hash = ?2 AND is_trashed = 0 LIMIT 1",
                params![idx_root.id, hash],
                |r| r.get(0),
            )
            .ok();
        let Some(aid) = existing_id else {
            continue;
        };
        let already_in_target: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                params![aid, target_fid],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            > 0;
        if !already_in_target {
            dup_count += 1;
            if sample_name.is_empty() {
                sample_name = f
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
            }
        }
    }

    Ok(IndexedImportDupPlan {
        needs_confirm: dup_count > 0,
        duplicate_count: dup_count,
        sample_file_name: sample_name,
        target_folder_name: target_name,
    })
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::asset_ops::{self, AssignMode};
    use crate::db::{LibrarySession, OpenOptions};
    use crate::import::{plan_import, run_import, DuplicatePolicy, ImportMode, ImportOptions, NoopSink};
    use tempfile::TempDir;

    fn write_tiny_png(path: &Path) {
        if let Some(p) = path.parent() {
            fs::create_dir_all(p).unwrap();
        }
        let img = image::RgbaImage::from_pixel(12, 12, image::Rgba([220, 80, 30, 255]));
        img.save(path).unwrap();
    }

    #[test]
    fn indexed_library_import_copy_and_relocate_workflow() {
        let tmp = TempDir::new().unwrap();
        let lib_dir = tmp.path().join("我的参考库");
        fs::create_dir_all(&lib_dir).unwrap();
        let mut session = LibrarySession::open(OpenOptions {
            library_dir: &lib_dir,
            db_file_name: "library.db",
            read_only: false,
            force_takeover: false,
        })
        .unwrap();
        let db_path = session.db_path().to_path_buf();

        let root = roots::create(
            session.db().conn(),
            roots::NewLibraryRoot {
                name: "我的参考库",
                root_path: &lib_dir.to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: RootMode::Indexed,
            },
        )
        .unwrap();

        let f_role = folders::create(session.db().conn(), None, "角色").unwrap();
        let f_idea = folders::create(session.db().conn(), None, "灵感").unwrap();
        sync_folder_create_disk(session.db().conn(), &db_path, &f_role.id).unwrap();
        sync_folder_create_disk(session.db().conn(), &db_path, &f_idea.id).unwrap();
        assert!(lib_dir.join("角色").is_dir());
        assert!(lib_dir.join("灵感").is_dir());

        // 1. 从外部目录导入到索引库的「角色」文件夹 -> 自动复制到「我的参考库/角色/hero.png」
        let ext_src = tmp.path().join("external/hero.png");
        write_tiny_png(&ext_src);
        let plan = plan_import(&[ext_src.to_string_lossy().to_string()]).unwrap();
        let opts = ImportOptions {
            root_path: lib_dir.clone(),
            root_id: root.id.clone(),
            mode: ImportMode::Indexed,
            duplicate_policy: DuplicatePolicy::Skip,
            target_folder_id: Some(f_role.id.clone()),
            preserve_folder_structure: false,
            copy_to_target_folder: true,
        };
        let out = run_import(session.db_mut().conn_mut(), &plan, &opts, None, &NoopSink, "t1").unwrap();
        assert_eq!(out.created, 1);
        let asset_id = out.asset_ids[0].clone();
        assert!(lib_dir.join("角色/hero.png").is_file());

        // 2. 再把该图添加到「灵感」：预检必须触发多文件夹询问
        let assign_plan = plan_indexed_assign(
            session.db().conn(),
            &db_path,
            std::slice::from_ref(&asset_id),
            std::slice::from_ref(&f_idea.id),
        )
        .unwrap();
        assert!(assign_plan.needs_confirm);
        assert_eq!(assign_plan.conflict_count, 1);

        // 2a. 选择「只保存一份，其他文件夹引用」
        asset_ops::assign_folders(
            session.db_mut().conn_mut(),
            std::slice::from_ref(&asset_id),
            std::slice::from_ref(&f_idea.id),
            AssignMode::Add,
        )
        .unwrap();
        assert!(!lib_dir.join("灵感/hero.png").exists());

        // 3. 删除/移除真实路径所在文件夹「角色」中的这张图 -> 预检触发迁移询问，候选包含「灵感」
        let del_plan = plan_indexed_delete(
            session.db().conn(),
            &db_path,
            std::slice::from_ref(&asset_id),
            Some(&f_role.id),
        )
        .unwrap();
        assert!(del_plan.needs_confirm);
        assert_eq!(del_plan.source_folder_id, f_role.id);
        assert_eq!(del_plan.candidate_folders.len(), 1);
        assert_eq!(del_plan.candidate_folders[0].id, f_idea.id);

        // 3a. 执行迁移到「灵感」并从「角色」解除关联
        let moved = relocate_and_detach_assets(
            session.db_mut().conn_mut(),
            &db_path,
            std::slice::from_ref(&asset_id),
            &f_idea.id,
            Some(&f_role.id),
        )
        .unwrap();
        assert_eq!(moved, 1);
        assert!(!lib_dir.join("角色/hero.png").exists());
        assert!(lib_dir.join("灵感/hero.png").is_file());

        // 4. 测试「每个文件夹都保存一份」
        let created = copy_assets_to_folders(
            session.db_mut().conn_mut(),
            &db_path,
            std::slice::from_ref(&asset_id),
            std::slice::from_ref(&f_role.id),
        )
        .unwrap();
        assert_eq!(created, 1);
        assert!(lib_dir.join("角色/hero.png").is_file());
        assert!(lib_dir.join("灵感/hero.png").is_file());

        session.close().unwrap();
    }
}
