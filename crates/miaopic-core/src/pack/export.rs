//! `.miaopack` 素材包导出（支持整个素材库与单个文件夹含子文件夹两种范围，锁外流式打包 + `.part` 原子落盘）。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};
use serde::Serialize;

use crate::db::folders::{self, Folder};
use crate::db::migrate::now_ms;
use crate::db::util::{in_placeholders, join_root_rel_path, replace_file_atomic, SQL_IN_CHUNK};
use crate::error::{MiaoError, MiaoResult};

use super::zip_io::ZipWriter;
use super::{
    ManifestScope, PackAnnotationEntry, PackAssetEntry, PackColorEntry, PackFolderEntry,
    PackManifest, PackTagEntry, MANIFEST_ENTRY_NAME, PACK_FORMAT_VERSION,
};

/// `.miaopack` 导出范围。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackExportScope {
    /// 整个素材库（全部文件夹 + 未分类素材，排除回收站）。
    Library,
    /// 指定文件夹及其所有后代子文件夹（排除回收站）。
    Folder(String),
}

/// `.miaopack` 导出结果统计。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportPackResult {
    pub pack_path: String,
    pub pack_name: String,
    pub scope: String,
    pub exported_folders: usize,
    pub exported_assets: usize,
    pub unique_blobs: usize,
    pub missing_files: usize,
    pub failed_files: usize,
    pub total_bytes: u64,
}

struct PlannedAsset {
    id: String,
    abs_path: PathBuf,
    file_name: String,
    ext: String,
    file_hash: String,
    phash: Option<i64>,
    natural_width: i64,
    natural_height: i64,
    color_mode: String,
    bit_depth: i64,
    icc_profile: Option<String>,
    hdr_type: String,
    rating: i64,
    note: String,
    source_url: String,
    mtime_ms: i64,
    in_pack_root: bool,
    folder_ids: Vec<String>,
    tags: Vec<String>,
    colors: Vec<PackColorEntry>,
    annotations: Vec<PackAnnotationEntry>,
}

struct PackExportPlan {
    scope: ManifestScope,
    pack_name: String,
    pack_color: Option<String>,
    pack_icon: Option<String>,
    folders: Vec<PackFolderEntry>,
    tags: Vec<PackTagEntry>,
    assets: Vec<PlannedAsset>,
}

/// 将整个素材库或指定文件夹（含全部子文件夹）导出为 `.miaopack`。
pub fn export_pack(
    conn: &Connection,
    scope: &PackExportScope,
    pack_name_hint: Option<&str>,
    target_pack_path: &Path,
) -> MiaoResult<ExportPackResult> {
    let final_path = normalize_pack_path(target_pack_path)?;
    let plan = build_pack_plan(conn, scope, pack_name_hint, &final_path)?;
    execute_pack_plan(plan, &final_path)
}

/// 连接池版本：短 RO 快照计划 → 释放池锁 → 锁外流式打包全部原图。
pub fn export_pack_pooled(
    db_path: &Path,
    scope: &PackExportScope,
    pack_name_hint: Option<&str>,
    target_pack_path: &Path,
) -> MiaoResult<ExportPackResult> {
    let final_path = normalize_pack_path(target_pack_path)?;
    let plan = crate::db::pool::with_ro(db_path, |db| {
        build_pack_plan(db.conn(), scope, pack_name_hint, &final_path)
    })?;
    execute_pack_plan(plan, &final_path)
}

fn normalize_pack_path(raw: &Path) -> MiaoResult<PathBuf> {
    if raw.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("素材包导出路径不得为空".into()));
    }
    let has_ext = raw
        .extension()
        .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("miaopack"));
    if has_ext {
        Ok(raw.to_path_buf())
    } else {
        let mut os = raw.as_os_str().to_os_string();
        os.push(".miaopack");
        Ok(PathBuf::from(os))
    }
}

fn derive_pack_name(hint: Option<&str>, fallback: &str, pack_path: &Path) -> String {
    if let Some(h) = hint.map(str::trim).filter(|s| !s.is_empty()) {
        return h.to_string();
    }
    if let Some(stem) = pack_path
        .file_stem()
        .map(|s| s.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return stem;
    }
    fallback.to_string()
}

fn sort_folders_topo(raw: Vec<Folder>, root_parent_id: Option<&str>) -> Vec<PackFolderEntry> {
    let by_id: HashMap<String, Folder> = raw.into_iter().map(|f| (f.id.clone(), f)).collect();
    let mut children: HashMap<Option<String>, Vec<String>> = HashMap::new();
    for f in by_id.values() {
        let parent_key = match (&f.parent_id, root_parent_id) {
            (Some(pid), Some(rpid)) if pid == rpid => None,
            (Some(pid), _) if by_id.contains_key(pid) => Some(pid.clone()),
            _ => None,
        };
        children.entry(parent_key).or_default().push(f.id.clone());
    }
    for ids in children.values_mut() {
        ids.sort_by(|a, b| {
            let (fa, fb) = (&by_id[a], &by_id[b]);
            fa.sort_order
                .cmp(&fb.sort_order)
                .then_with(|| fa.name.cmp(&fb.name))
                .then_with(|| fa.id.cmp(&fb.id))
        });
    }

    let mut out = Vec::with_capacity(by_id.len());
    let mut stack: Vec<(String, Option<String>)> = Vec::new();
    if let Some(top) = children.get(&None) {
        for cid in top.iter().rev() {
            stack.push((cid.clone(), None));
        }
    }
    while let Some((fid, mapped_parent)) = stack.pop() {
        let Some(f) = by_id.get(&fid) else { continue };
        out.push(PackFolderEntry {
            id: f.id.clone(),
            parent_id: mapped_parent,
            name: f.name.clone(),
            color: f.color.clone(),
            icon: f.icon.clone(),
        });
        if let Some(ch) = children.get(&Some(fid.clone())) {
            for cid in ch.iter().rev() {
                stack.push((cid.clone(), Some(fid.clone())));
            }
        }
    }
    out
}

fn build_pack_plan(
    conn: &Connection,
    scope: &PackExportScope,
    pack_name_hint: Option<&str>,
    final_path: &Path,
) -> MiaoResult<PackExportPlan> {
    let (manifest_scope, pack_name, pack_color, pack_icon, exported_folders, root_folder_id_opt) =
        match scope {
            PackExportScope::Library => {
                let all_folders = folders::list_all(conn)?;
                let ordered = sort_folders_topo(all_folders, None);
                let name = derive_pack_name(pack_name_hint, "MiaoPic素材库", final_path);
                (ManifestScope::Library, name, None, None, ordered, None)
            }
            PackExportScope::Folder(fid) => {
                let root = folders::get(conn, fid)?
                    .ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {fid} 不存在")))?;
                let desc: Vec<Folder> = folders::descendants(conn, fid)?
                    .into_iter()
                    .filter(|f| f.id != root.id)
                    .collect();
                let ordered = sort_folders_topo(desc, Some(&root.id));
                let name = derive_pack_name(pack_name_hint, &root.name, final_path);
                (
                    ManifestScope::Folder,
                    name,
                    root.color.clone(),
                    root.icon.clone(),
                    ordered,
                    Some(root),
                )
            }
        };

    let included_subfolder_ids: HashSet<String> =
        exported_folders.iter().map(|f| f.id.clone()).collect();

    // 1) 加载范围内全部非回收站素材及所在文件夹
    let mut assets_by_id: HashMap<String, PlannedAsset> = HashMap::new();
    let mut asset_order: Vec<String> = Vec::new();

    match &root_folder_id_opt {
        None => {
            let mut stmt = conn.prepare(
                "SELECT a.id, r.root_path, a.rel_path, a.file_name, a.ext,
                        a.file_hash, a.phash, a.natural_width, a.natural_height,
                        a.color_mode, a.bit_depth, a.icc_profile, a.hdr_type,
                        a.rating, a.note, a.source_url, a.mtime_ms
                 FROM assets a
                 JOIN library_roots r ON r.id = a.root_id
                 WHERE a.is_trashed = 0
                 ORDER BY a.imported_at ASC, a.id ASC",
            )?;
            for row in stmt.query_map([], map_asset_row)? {
                let a = row?;
                asset_order.push(a.id.clone());
                assets_by_id.insert(a.id.clone(), a);
            }
            let mut af_stmt = conn.prepare(
                "SELECT af.asset_id, af.folder_id
                 FROM asset_folders af
                 JOIN assets a ON a.id = af.asset_id
                 WHERE a.is_trashed = 0
                 ORDER BY af.added_at ASC, af.folder_id ASC",
            )?;
            for row in af_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
                let (aid, fid) = row?;
                if included_subfolder_ids.contains(&fid) {
                    if let Some(a) = assets_by_id.get_mut(&aid) {
                        if !a.folder_ids.contains(&fid) {
                            a.folder_ids.push(fid);
                        }
                    }
                }
            }
            for a in assets_by_id.values_mut() {
                if a.folder_ids.is_empty() {
                    a.in_pack_root = true;
                }
            }
        }
        Some(root) => {
            let (lower, upper) = folders::path_range(&root.path);
            let mut stmt = conn.prepare(
                "SELECT DISTINCT a.id, r.root_path, a.rel_path, a.file_name, a.ext,
                        a.file_hash, a.phash, a.natural_width, a.natural_height,
                        a.color_mode, a.bit_depth, a.icc_profile, a.hdr_type,
                        a.rating, a.note, a.source_url, a.mtime_ms
                 FROM asset_folders af
                 JOIN folders f ON f.id = af.folder_id
                 JOIN assets a ON a.id = af.asset_id
                 JOIN library_roots r ON r.id = a.root_id
                 WHERE f.path >= ?1 AND f.path < ?2 AND a.is_trashed = 0
                 ORDER BY a.imported_at ASC, a.id ASC",
            )?;
            for row in stmt.query_map(params![lower, upper], map_asset_row)? {
                let a = row?;
                asset_order.push(a.id.clone());
                assets_by_id.insert(a.id.clone(), a);
            }
            let mut af_stmt = conn.prepare(
                "SELECT af.asset_id, af.folder_id
                 FROM asset_folders af
                 JOIN folders f ON f.id = af.folder_id
                 JOIN assets a ON a.id = af.asset_id
                 WHERE f.path >= ?1 AND f.path < ?2 AND a.is_trashed = 0
                 ORDER BY af.added_at ASC, af.folder_id ASC",
            )?;
            for row in af_stmt.query_map(params![lower, upper], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (aid, fid) = row?;
                if let Some(a) = assets_by_id.get_mut(&aid) {
                    if fid == root.id {
                        a.in_pack_root = true;
                    } else if included_subfolder_ids.contains(&fid) && !a.folder_ids.contains(&fid) {
                        a.folder_ids.push(fid);
                    }
                }
            }
        }
    }

    // 2) 分块批量加载标签、CIELAB 主色调与空间图钉批注
    let mut tag_defs: HashMap<String, PackTagEntry> = HashMap::new();
    for chunk in asset_order.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();

        let mut tstmt = conn.prepare(&format!(
            "SELECT at.asset_id, t.name, t.group_name, t.color
             FROM asset_tags at
             JOIN tags t ON t.id = at.tag_id
             WHERE at.asset_id IN ({ph})
             ORDER BY t.name COLLATE NOCASE ASC"
        ))?;
        for row in tstmt.query_map(binds.as_slice(), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })? {
            let (aid, name, group_name, color) = row?;
            let key = name.to_lowercase();
            tag_defs.entry(key).or_insert_with(|| PackTagEntry {
                name: name.clone(),
                group_name,
                color,
            });
            if let Some(a) = assets_by_id.get_mut(&aid) {
                a.tags.push(name);
            }
        }

        let mut cstmt = conn.prepare(&format!(
            "SELECT asset_id, hex, lab_l, lab_a, lab_b, ratio
             FROM asset_colors
             WHERE asset_id IN ({ph})
             ORDER BY asset_id ASC, rank ASC"
        ))?;
        for row in cstmt.query_map(binds.as_slice(), |r| {
            Ok((
                r.get::<_, String>(0)?,
                PackColorEntry {
                    hex: r.get(1)?,
                    lab_l: r.get(2)?,
                    lab_a: r.get(3)?,
                    lab_b: r.get(4)?,
                    ratio: r.get(5)?,
                },
            ))
        })? {
            let (aid, col) = row?;
            if let Some(a) = assets_by_id.get_mut(&aid) {
                a.colors.push(col);
            }
        }

        let mut anstmt = conn.prepare(&format!(
            "SELECT asset_id, x_norm, y_norm, content, color
             FROM asset_annotations
             WHERE asset_id IN ({ph})
             ORDER BY asset_id ASC, created_at ASC, id ASC"
        ))?;
        for row in anstmt.query_map(binds.as_slice(), |r| {
            Ok((
                r.get::<_, String>(0)?,
                PackAnnotationEntry {
                    x_norm: r.get(1)?,
                    y_norm: r.get(2)?,
                    content: r.get(3)?,
                    color: r.get(4)?,
                },
            ))
        })? {
            let (aid, ann) = row?;
            if let Some(a) = assets_by_id.get_mut(&aid) {
                a.annotations.push(ann);
            }
        }
    }

    let mut tags: Vec<PackTagEntry> = tag_defs.into_values().collect();
    tags.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

    let assets: Vec<PlannedAsset> = asset_order
        .into_iter()
        .filter_map(|id| assets_by_id.remove(&id))
        .collect();

    Ok(PackExportPlan {
        scope: manifest_scope,
        pack_name,
        pack_color,
        pack_icon,
        folders: exported_folders,
        tags,
        assets,
    })
}

fn map_asset_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PlannedAsset> {
    let root_path: String = r.get(1)?;
    let rel_path: String = r.get(2)?;
    Ok(PlannedAsset {
        id: r.get(0)?,
        abs_path: join_root_rel_path(&root_path, &rel_path),
        file_name: r.get(3)?,
        ext: r.get(4)?,
        file_hash: r.get(5)?,
        phash: r.get(6)?,
        natural_width: r.get(7)?,
        natural_height: r.get(8)?,
        color_mode: r.get(9)?,
        bit_depth: r.get(10)?,
        icc_profile: r.get(11)?,
        hdr_type: r.get(12)?,
        rating: r.get(13)?,
        note: r.get(14)?,
        source_url: r.get(15)?,
        mtime_ms: r.get(16)?,
        in_pack_root: false,
        folder_ids: Vec::new(),
        tags: Vec::new(),
        colors: Vec::new(),
        annotations: Vec::new(),
    })
}

fn execute_pack_plan(plan: PackExportPlan, final_path: &Path) -> MiaoResult<ExportPackResult> {
    if let Some(parent) = final_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| MiaoError::IoPermission(format!("创建导出目录失败：{e}")))?;
    }

    let folder_count = plan.folders.len();
    let scope_kind = plan.scope;
    let pack_name = plan.pack_name.clone();

    let mut part_os = final_path.as_os_str().to_os_string();
    part_os.push(format!(".{}.{}.part", std::process::id(), crate::db::ids::new_id()));
    let part_path = PathBuf::from(part_os);

    let write_res = (|| -> MiaoResult<(usize, usize, usize, usize, u64)> {
        let out_file = File::create(&part_path)
            .map_err(|e| MiaoError::IoPermission(format!("创建临时素材包文件失败：{e}")))?;
        let mut zip = ZipWriter::create(out_file);

        // 内容去重：按 (源路径或文件哈希, 扩展名) 避免重复写入相同原图
        let mut written_blobs_by_key: HashMap<String, (String, u64, String)> = HashMap::new();
        let mut used_entry_names: HashSet<String> = HashSet::new();
        let mut manifest_assets: Vec<PackAssetEntry> = Vec::with_capacity(plan.assets.len());
        let mut missing_files = 0usize;
        let mut failed_files = 0usize;

        for a in plan.assets {
            if !a.abs_path.is_file() {
                missing_files += 1;
                continue;
            }
            let clean_ext = sanitize_ext(&a.ext);
            let dedup_key = if !a.file_hash.is_empty() {
                format!("h:{}:{clean_ext}", a.file_hash)
            } else {
                format!("p:{}:{clean_ext}", a.abs_path.to_string_lossy())
            };

            let (blob_path, actual_size, actual_hash) =
                if let Some(cached) = written_blobs_by_key.get(&dedup_key) {
                    cached.clone()
                } else {
                    let base_stem = if !a.file_hash.is_empty()
                        && a.file_hash.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        a.file_hash.clone()
                    } else {
                        a.id.clone()
                    };
                    let mut entry_name = if clean_ext.is_empty() {
                        format!("blobs/{base_stem}")
                    } else {
                        format!("blobs/{base_stem}.{clean_ext}")
                    };
                    let mut suffix = 2usize;
                    while !used_entry_names.insert(entry_name.clone()) {
                        entry_name = if clean_ext.is_empty() {
                            format!("blobs/{base_stem}_{suffix}")
                        } else {
                            format!("blobs/{base_stem}_{suffix}.{clean_ext}")
                        };
                        suffix += 1;
                    }
                    match zip.add_stored_file(&entry_name, &a.abs_path) {
                        Ok((sz, hash)) => {
                            let val = (entry_name, sz, hash);
                            written_blobs_by_key.insert(dedup_key, val.clone());
                            val
                        }
                        Err(_) => {
                            failed_files += 1;
                            continue;
                        }
                    }
                };

            manifest_assets.push(PackAssetEntry {
                blob_path,
                file_name: a.file_name,
                ext: if clean_ext.is_empty() { a.ext } else { clean_ext },
                file_size: actual_size as i64,
                file_hash: actual_hash,
                phash: a.phash,
                natural_width: a.natural_width,
                natural_height: a.natural_height,
                color_mode: a.color_mode,
                bit_depth: a.bit_depth,
                icc_profile: a.icc_profile,
                hdr_type: a.hdr_type,
                rating: a.rating.clamp(0, 5),
                note: a.note,
                source_url: a.source_url,
                mtime_ms: a.mtime_ms,
                in_pack_root: a.in_pack_root,
                folder_ids: a.folder_ids,
                tags: a.tags,
                colors: a.colors,
                annotations: a.annotations,
            });
        }

        let exported_assets = manifest_assets.len();
        let unique_blobs = written_blobs_by_key.len();
        let manifest = PackManifest {
            format_version: PACK_FORMAT_VERSION,
            scope: plan.scope,
            pack_name: plan.pack_name.clone(),
            pack_color: plan.pack_color,
            pack_icon: plan.pack_icon,
            created_at: now_ms(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            folders: plan.folders,
            tags: plan.tags,
            assets: manifest_assets,
        };
        let manifest_bytes = serde_json::to_vec(&manifest)
            .map_err(|e| MiaoError::Unknown(format!("序列化 manifest.json 失败：{e}")))?;
        zip.add_deflated_bytes(MANIFEST_ENTRY_NAME, &manifest_bytes)?;
        let total_bytes = zip.finish()?;

        Ok((exported_assets, unique_blobs, missing_files, failed_files, total_bytes))
    })();

    let (exported_assets, unique_blobs, missing_files, failed_files, total_bytes) =
        write_res.inspect_err(|_| {
            let _ = fs::remove_file(&part_path);
        })?;

    if let Err(e) = replace_file_atomic(&part_path, final_path) {
        let _ = fs::remove_file(&part_path);
        return Err(MiaoError::IoPermission(format!("写入目标素材包失败：{e}")));
    }

    let exported_folders = match scope_kind {
        ManifestScope::Library => folder_count,
        ManifestScope::Folder => folder_count + 1,
    };

    Ok(ExportPackResult {
        pack_path: final_path.to_string_lossy().into_owned(),
        pack_name,
        scope: match scope_kind {
            ManifestScope::Library => "library".to_string(),
            ManifestScope::Folder => "folder".to_string(),
        },
        exported_folders,
        exported_assets,
        unique_blobs,
        missing_files,
        failed_files,
        total_bytes,
    })
}

fn sanitize_ext(ext: &str) -> String {
    ext.trim()
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}
