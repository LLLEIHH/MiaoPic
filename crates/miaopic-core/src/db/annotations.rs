//! 图像空间图钉批注（Spatial Pin Annotations）CRUD。

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

use super::ids::new_id;
use super::migrate::now_ms;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetAnnotation {
    pub id: String,
    pub asset_id: String,
    pub x_norm: f64,
    pub y_norm: f64,
    pub content: String,
    pub color: String,
    pub created_at: i64,
    pub updated_at: i64,
}

const SELECT_COLS: &str = "id, asset_id, x_norm, y_norm, content, color, created_at, updated_at";

fn row_to_annotation(r: &rusqlite::Row<'_>) -> rusqlite::Result<AssetAnnotation> {
    Ok(AssetAnnotation {
        id: r.get(0)?,
        asset_id: r.get(1)?,
        x_norm: r.get(2)?,
        y_norm: r.get(3)?,
        content: r.get(4)?,
        color: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

pub fn list_annotations(conn: &Connection, asset_id: &str) -> MiaoResult<Vec<AssetAnnotation>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLS} FROM asset_annotations
         WHERE asset_id = ?1 ORDER BY created_at ASC, id ASC"
    ))?;
    let rows = stmt.query_map([asset_id], row_to_annotation)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub fn add_annotation(
    conn: &Connection,
    asset_id: &str,
    x_norm: f64,
    y_norm: f64,
    content: &str,
    color: Option<&str>,
) -> MiaoResult<AssetAnnotation> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(MiaoError::InvalidArgs("批注内容不能为空".into()));
    }
    let exists: i64 =
        conn.query_row("SELECT COUNT(*) FROM assets WHERE id = ?1", [asset_id], |r| r.get(0))?;
    if exists == 0 {
        return Err(MiaoError::AssetNotFound(format!("素材 {asset_id} 不存在")));
    }
    if !x_norm.is_finite() || !y_norm.is_finite() {
        return Err(MiaoError::InvalidArgs("批注坐标必须为有限数值".into()));
    }

    let id = new_id();
    let now = now_ms();
    let (x, y) = (x_norm.clamp(0.0, 1.0), y_norm.clamp(0.0, 1.0));
    let col = color
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("#FF5A1F")
        .to_string();

    conn.execute(
        "INSERT INTO asset_annotations (id, asset_id, x_norm, y_norm, content, color, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
        params![id, asset_id, x, y, trimmed, col, now],
    )?;

    Ok(AssetAnnotation {
        id,
        asset_id: asset_id.to_string(),
        x_norm: x,
        y_norm: y,
        content: trimmed.to_string(),
        color: col,
        created_at: now,
        updated_at: now,
    })
}

pub fn update_annotation(
    conn: &Connection,
    id: &str,
    content: Option<&str>,
    x_norm: Option<f64>,
    y_norm: Option<f64>,
    color: Option<&str>,
) -> MiaoResult<AssetAnnotation> {
    let mut current: AssetAnnotation = conn
        .query_row(
            &format!("SELECT {SELECT_COLS} FROM asset_annotations WHERE id = ?1"),
            [id],
            row_to_annotation,
        )
        .map_err(|_| MiaoError::AssetNotFound(format!("批注 {id} 不存在")))?;

    if let Some(c) = content {
        let trimmed = c.trim();
        if trimmed.is_empty() {
            return Err(MiaoError::InvalidArgs("批注内容不能为空".into()));
        }
        current.content = trimmed.to_string();
    }
    if let Some(x) = x_norm {
        if !x.is_finite() {
            return Err(MiaoError::InvalidArgs("批注坐标必须为有限数值".into()));
        }
        current.x_norm = x.clamp(0.0, 1.0);
    }
    if let Some(y) = y_norm {
        if !y.is_finite() {
            return Err(MiaoError::InvalidArgs("批注坐标必须为有限数值".into()));
        }
        current.y_norm = y.clamp(0.0, 1.0);
    }
    if let Some(col) = color.map(str::trim).filter(|s| !s.is_empty()) {
        current.color = col.to_string();
    }
    current.updated_at = now_ms();

    conn.execute(
        "UPDATE asset_annotations
         SET x_norm = ?1, y_norm = ?2, content = ?3, color = ?4, updated_at = ?5
         WHERE id = ?6",
        params![
            current.x_norm,
            current.y_norm,
            current.content,
            current.color,
            current.updated_at,
            current.id
        ],
    )?;
    Ok(current)
}

pub fn delete_annotation(conn: &Connection, id: &str) -> MiaoResult<bool> {
    Ok(conn.execute("DELETE FROM asset_annotations WHERE id = ?1", [id])? > 0)
}
