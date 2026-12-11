//! Eagle JSON 纯函数解析（不触碰文件系统/数据库，对版本字段漂移宽容）。

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::{MiaoError, MiaoResult};

/// Eagle 文件夹（已按先父后子摊平，`parent` 指向列表下标）。
#[derive(Debug, Clone, PartialEq)]
pub struct EagleFolder {
    pub eagle_id: String,
    pub name: String,
    pub parent: Option<usize>,
    pub sort_index: usize,
    pub icon: Option<String>,
    pub icon_color: Option<String>,
}

/// 一个 Eagle 素材。
#[derive(Debug, Clone, PartialEq)]
pub struct EagleItem {
    pub eagle_id: String,
    pub name: String,
    pub file_path: PathBuf,
    pub info_dir: PathBuf,
    pub ext: String,
    pub file_size: i64,
    pub width: i64,
    pub height: i64,
    pub rating: i64,
    pub is_deleted: bool,
    pub source_url: String,
    pub annotation: String,
    pub tags: Vec<String>,
    pub folder_ids: Vec<String>,
    pub palettes: Vec<EaglePalette>,
    pub mtime_ms: i64,
}

/// Eagle 提取的主色调（`ratio` 为 0~100 百分比）。
#[derive(Debug, Clone, PartialEq)]
pub struct EaglePalette {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub ratio: f64,
}

/// 被跳过的条目及原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EagleSkipped {
    pub id: String,
    pub reason: String,
}

/// 整个库的扫描结果。
#[derive(Debug, Clone, Default)]
pub struct EagleLibraryScan {
    pub folders: Vec<EagleFolder>,
    pub items: Vec<EagleItem>,
    pub skipped: Vec<EagleSkipped>,
    pub library_dir: PathBuf,
    pub app_version: String,
}

impl EagleLibraryScan {
    pub fn importable_count(&self) -> usize {
        self.items.iter().filter(|i| !i.is_deleted).count()
    }
}

/// 解析 `metadata.json` 中的嵌套文件夹树为先父后子扁平列表（最大深度 64）。
pub fn parse_folder_tree(root: &Value) -> MiaoResult<Vec<EagleFolder>> {
    let folders = root
        .get("folders")
        .and_then(Value::as_array)
        .ok_or_else(|| MiaoError::InvalidArgs("metadata.json 缺少 folders 数组，可能不是 Eagle 库".into()))?;

    let mut out = Vec::new();
    for (i, node) in folders.iter().enumerate() {
        push_folder(node, None, i, &mut out, 0);
    }
    Ok(out)
}

fn push_folder(
    node: &Value,
    parent: Option<usize>,
    sort_index: usize,
    out: &mut Vec<EagleFolder>,
    depth: usize,
) {
    const MAX_DEPTH: usize = 64;
    if depth > MAX_DEPTH {
        return;
    }
    let str_opt = |k: &str| node.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let Some(eagle_id) = str_opt("id") else {
        return;
    };

    let my_index = out.len();
    out.push(EagleFolder {
        eagle_id,
        name: node.get("name").and_then(Value::as_str).unwrap_or("未命名").to_string(),
        parent,
        sort_index,
        icon: str_opt("icon"),
        icon_color: str_opt("iconColor"),
    });

    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for (i, child) in children.iter().enumerate() {
            push_folder(child, Some(my_index), i, out, depth + 1);
        }
    }
}

/// 解析单个 `.info/metadata.json`。
pub fn parse_item_metadata(
    raw: &str,
    info_dir: &Path,
    files_in_dir: &[String],
) -> MiaoResult<EagleItem> {
    let v: Value = serde_json::from_str(raw)
        .map_err(|e| MiaoError::DecodeFailed(format!("metadata.json 解析失败: {e}")))?;
    let get_str = |k: &str| v.get(k).and_then(Value::as_str);

    let eagle_id = get_str("id")
        .ok_or_else(|| MiaoError::DecodeFailed("metadata.json 缺少 id".into()))?
        .to_string();
    let name = get_str("name").unwrap_or(&eagle_id).to_string();
    let ext = get_str("ext").map(str::to_ascii_lowercase).unwrap_or_default();
    let file_name = pick_image_file(&name, &ext, files_in_dir)?;
    let ext_final = if ext.is_empty() {
        Path::new(&file_name)
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    } else {
        ext
    };

    Ok(EagleItem {
        eagle_id,
        name,
        file_path: info_dir.join(&file_name),
        info_dir: info_dir.to_path_buf(),
        ext: ext_final,
        file_size: v.get("size").and_then(Value::as_i64).unwrap_or(0),
        width: v.get("width").and_then(Value::as_i64).unwrap_or(0).max(0),
        height: v.get("height").and_then(Value::as_i64).unwrap_or(0).max(0),
        rating: v.get("star").and_then(Value::as_i64).unwrap_or(0).clamp(0, 5),
        is_deleted: v.get("isDeleted").and_then(Value::as_bool).unwrap_or(false),
        source_url: get_str("url").unwrap_or_default().to_string(),
        annotation: get_str("annotation").unwrap_or_default().to_string(),
        tags: string_array(v.get("tags")),
        folder_ids: string_array(v.get("folders")),
        palettes: parse_palettes(v.get("palettes")),
        mtime_ms: v
            .get("mtime")
            .and_then(Value::as_i64)
            .or_else(|| v.get("modificationTime").and_then(Value::as_i64))
            .unwrap_or(0),
    })
}

fn string_array(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

/// 三级原图定位：精确 `name.ext` → 忽略大小写 → 同后缀非缩略图（`ext` 缺省时任取非隐藏非缩略图）。
fn pick_image_file(name: &str, ext: &str, files: &[String]) -> MiaoResult<String> {
    let expected = if ext.is_empty() { name.to_string() } else { format!("{name}.{ext}") };
    let lower = expected.to_lowercase();
    let hit = files
        .iter()
        .find(|f| **f == expected)
        .or_else(|| files.iter().find(|f| f.to_lowercase() == lower))
        .or_else(|| {
            if !ext.is_empty() {
                let suffix = format!(".{ext}");
                files.iter().find(|f| f.to_lowercase().ends_with(&suffix) && !is_thumbnail(f))
            } else {
                files.iter().find(|f| !is_thumbnail(f) && !f.starts_with('.'))
            }
        });
    hit.cloned().ok_or_else(|| {
        MiaoError::AssetNotFound(format!("{name} 的原图文件缺失（期望 {expected}，目录内有 {files:?}）"))
    })
}

fn parse_palettes(v: Option<&Value>) -> Vec<EaglePalette> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|p| {
                    let c = p.get("color")?.as_array()?;
                    let r = u8::try_from(c.first()?.as_u64()?).ok()?;
                    let g = u8::try_from(c.get(1)?.as_u64()?).ok()?;
                    let b = u8::try_from(c.get(2)?.as_u64()?).ok()?;
                    Some(EaglePalette {
                        r,
                        g,
                        b,
                        ratio: p.get("ratio").and_then(Value::as_f64).unwrap_or(0.0),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 判断是否为 Eagle 生成的缩略图：`<原名>_thumbnail.<ext>`。
pub fn is_thumbnail(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.rfind('.').map_or(lower.as_str(), |p| &lower[..p]);
    stem.ends_with("_thumbnail")
}

#[cfg(test)]
#[path = "parse_tests.rs"]
mod tests;
