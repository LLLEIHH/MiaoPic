//! 将本地托管库当前状态导出为规范 OpEntry（供首次上云或增量发布）。

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};
use crate::sync::hlc::{system_now_ms, HlcClock};
use crate::sync::oplog::{AssetFieldValue, OpEntry, OpKind};

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::Unknown(format!("同步导出 SQLite 错误: {e}"))
}

/// 将本地托管库（`managed_root_id`）的文件夹、素材、可并发字段、标签、分组与白板导出为 OpEntry。
pub fn export_local_ops(
    conn: &Connection,
    managed_root_id: &str,
    clock: &mut HlcClock,
    device_id: &str,
) -> MiaoResult<Vec<OpEntry>> {
    let now = system_now_ms();
    let mut ops = Vec::new();
    let mut push_op = |clock: &mut HlcClock, kind: OpKind| {
        let hlc = clock.tick(now).to_canonical();
        ops.push(OpEntry {
            op_id: crate::db::ids::new_id(),
            hlc,
            device_id: device_id.to_string(),
            kind,
        });
    };

    // 1. 文件夹（按 path 升序保证父目录先于子目录）
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, parent_id, name, path, sort_order, color, icon
                 FROM folders ORDER BY path ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(OpKind::FolderUpsert {
                    id: r.get(0)?,
                    parent_id: r.get(1)?,
                    name: r.get(2)?,
                    path: r.get(3)?,
                    sort_order: r.get(4)?,
                    color: r.get(5)?,
                    icon: r.get(6)?,
                })
            })
            .map_err(db_err)?;
        for row in rows {
            push_op(clock, row.map_err(db_err)?);
        }
    }

    // 2. 托管素材基础字段 + 可并发修改字段
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, rel_path, file_name, ext, file_size, file_hash,
                        natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                        imported_at, mtime_ms, rating, note, source_url, is_trashed, trashed_at
                 FROM assets WHERE root_id = ?1 ORDER BY id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![managed_root_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    OpKind::AssetUpsert {
                        id: r.get(0)?,
                        rel_path: r.get(1)?,
                        file_name: r.get(2)?,
                        ext: r.get(3)?,
                        file_size: r.get(4)?,
                        file_hash: r.get(5)?,
                        natural_width: r.get(6)?,
                        natural_height: r.get(7)?,
                        aspect_ratio: r.get(8)?,
                        color_mode: r.get(9)?,
                        bit_depth: r.get(10)?,
                        imported_at: r.get(11)?,
                        mtime_ms: r.get(12)?,
                    },
                    r.get::<_, i64>(13)?,
                    r.get::<_, String>(14)?,
                    r.get::<_, String>(15)?,
                    r.get::<_, i64>(16)? != 0,
                    r.get::<_, Option<i64>>(17)?,
                ))
            })
            .map_err(db_err)?;

        for row in rows {
            let (id, base, rating, note, source_url, is_trashed, trashed_at) = row.map_err(db_err)?;
            push_op(clock, base);
            if rating > 0 {
                push_op(
                    clock,
                    OpKind::AssetSetField {
                        asset_id: id.clone(),
                        change: AssetFieldValue::Rating(rating),
                    },
                );
            }
            if !note.is_empty() {
                push_op(
                    clock,
                    OpKind::AssetSetField {
                        asset_id: id.clone(),
                        change: AssetFieldValue::Note(note),
                    },
                );
            }
            if !source_url.is_empty() {
                push_op(
                    clock,
                    OpKind::AssetSetField {
                        asset_id: id.clone(),
                        change: AssetFieldValue::SourceUrl(source_url),
                    },
                );
            }
            if is_trashed {
                push_op(
                    clock,
                    OpKind::AssetSetField {
                        asset_id: id,
                        change: AssetFieldValue::Trashed {
                            is_trashed,
                            trashed_at,
                        },
                    },
                );
            }
        }
    }

    // 3. 标签与文件夹多分组关联
    {
        let mut stmt = conn
            .prepare(
                "SELECT at.asset_id, t.name
                 FROM asset_tags at
                 JOIN tags t ON t.id = at.tag_id
                 JOIN assets a ON a.id = at.asset_id
                 WHERE a.root_id = ?1",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![managed_root_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db_err)?;
        for row in rows {
            let (asset_id, tag_name) = row.map_err(db_err)?;
            push_op(
                clock,
                OpKind::AssetTagSet {
                    asset_id,
                    tag_name,
                    present: true,
                },
            );
        }
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT af.asset_id, af.folder_id
                 FROM asset_folders af
                 JOIN assets a ON a.id = af.asset_id
                 WHERE a.root_id = ?1",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![managed_root_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db_err)?;
        for row in rows {
            let (asset_id, folder_id) = row.map_err(db_err)?;
            push_op(
                clock,
                OpKind::AssetFolderSet {
                    asset_id,
                    folder_id,
                    present: true,
                },
            );
        }
    }

    // 4. 白板与节点（Frame 节点优先于子节点，避免 parent_id 外键顺序问题）
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, name, folder_id, viewport_x, viewport_y, viewport_zoom, bg_style
                 FROM boards ORDER BY id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(OpKind::BoardUpsert {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    folder_id: r.get(2)?,
                    viewport_x: r.get(3)?,
                    viewport_y: r.get(4)?,
                    viewport_zoom: r.get(5)?,
                    bg_style: r.get(6)?,
                })
            })
            .map_err(db_err)?;
        for row in rows {
            push_op(clock, row.map_err(db_err)?);
        }
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json
                 FROM board_nodes
                 ORDER BY CASE WHEN parent_id IS NULL THEN 0 ELSE 1 END, z_index ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(OpKind::BoardNodeUpsert {
                    id: r.get(0)?,
                    board_id: r.get(1)?,
                    parent_id: r.get(2)?,
                    node_type: r.get(3)?,
                    asset_id: r.get(4)?,
                    x: r.get(5)?,
                    y: r.get(6)?,
                    width: r.get(7)?,
                    height: r.get(8)?,
                    rotation: r.get(9)?,
                    z_index: r.get(10)?,
                    props_json: r.get(11)?,
                })
            })
            .map_err(db_err)?;
        for row in rows {
            push_op(clock, row.map_err(db_err)?);
        }
    }

    Ok(ops)
}
