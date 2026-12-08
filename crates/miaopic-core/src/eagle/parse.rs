//! Eagle JSON 解析 —— 纯函数，不写任何文件、不碰数据库。
//!
//! 解析与落库分离的目的是**可测试性**：Eagle 的 JSON 有若干真实世界的坑
//! （递归 children、缺字段、损坏文件、扩展名与实际文件不符），
//! 这些都可以用构造的字符串覆盖，不需要真库存在。
//!
//! ## 为什么用 `serde_json::Value` 而不是强类型 `Deserialize`
//!
//! Eagle 的字段在版本间有增删（实测有 `palettes`、`comments`、`annotation`
//! 等可选字段，还有备份里出现过的 `orderBy` / `sortIncrease`）。
//! 用 `#[serde(default)]` 强类型会因一个字段类型变化就整体失败；
//! 手工按需取字段则「不认识就忽略」，对格式漂移的容忍度高得多。
//! 这类**外部数据**解析，宽容比严格更合适。

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::{MiaoError, MiaoResult};

/// Eagle 文件夹（已摊平为列表，`parent` 指向列表下标）。
#[derive(Debug, Clone, PartialEq)]
pub struct EagleFolder {
    /// Eagle 原生 ID（如 `LT56B9PY0O084`）
    pub eagle_id: String,
    pub name: String,
    /// 父文件夹在扁平列表中的下标，None 表示根层
    pub parent: Option<usize>,
    /// 在父的 children 数组中的位置（用于还原同级顺序）
    pub sort_index: usize,
    pub icon: Option<String>,
    pub icon_color: Option<String>,
}

/// 一个 Eagle 素材。
#[derive(Debug, Clone, PartialEq)]
pub struct EagleItem {
    pub eagle_id: String,
    pub name: String,
    /// 实际图片文件的绝对路径（已排除 Eagle 生成的 `_thumbnail`）
    pub file_path: PathBuf,
    /// `<EAGLE_ID>.info` 目录的绝对路径
    pub info_dir: PathBuf,
    /// 小写无点扩展名
    pub ext: String,
    pub file_size: i64,
    pub width: i64,
    pub height: i64,
    /// Eagle 星级评分（0~5）
    pub rating: i64,
    /// 已被删除（Eagle 软删除）
    pub is_deleted: bool,
    pub source_url: String,
    pub annotation: String,
    pub tags: Vec<String>,
    /// 所属 Eagle 文件夹 ID（可能为空 = 孤儿素材）
    pub folder_ids: Vec<String>,
    /// Eagle 提取的主色调（最多 11 个，`ratio` 为百分比）
    pub palettes: Vec<EaglePalette>,
    /// 原文件修改时间（毫秒）
    pub mtime_ms: i64,
}

/// Eagle 提取的主色调。
///
/// 注意 `ratio` 在 Eagle 里是 **百分比**（0~100），落库时要转成 0.0~1.0。
#[derive(Debug, Clone, PartialEq)]
pub struct EaglePalette {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub ratio: f64,
}

/// 被跳过的条目及原因（用于导入报告，让用户知道丢了什么）。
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
    /// `<Name>.library` 的绝对路径
    pub library_dir: PathBuf,
    /// Eagle 应用版本（metadata.json 里的 applicationVersion）
    pub app_version: String,
}

impl EagleLibraryScan {
    /// 实际可导入的素材数（排除 isDeleted）。
    pub fn importable_count(&self) -> usize {
        self.items.iter().filter(|i| !i.is_deleted).count()
    }
}

/// 解析 `metadata.json` 里的文件夹树为扁平列表。
///
/// ## Eagle 格式的陷阱
///
/// 顶层 `folders` **只含一级**，后续层级是**内联对象**（直接嵌在父的
/// `children` 里）。若不递归展开，实测 519 个文件夹只会解析出 10 个。
///
/// ## 顺序保证
///
/// 深度优先、先父后子，因此按下标顺序插入 SQLite 时父一定已存在。
pub fn parse_folder_tree(root: &Value) -> MiaoResult<Vec<EagleFolder>> {
    let folders = root
        .get("folders")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            MiaoError::InvalidArgs("metadata.json 缺少 folders 数组，可能不是 Eagle 库".into())
        })?;

    let mut out: Vec<EagleFolder> = Vec::new();
    for (i, node) in folders.iter().enumerate() {
        push_folder(node, None, i, &mut out);
    }
    Ok(out)
}

/// 递归压入一个文件夹及其内联子树。
///
/// 用递归而非显式栈：Eagle 实测最大深度 4，且每层 children 通常个位数。
/// 但如果外部数据构造出极深嵌套，递归会爆栈 —— 因此加一个深度上限，
/// 超限的子树整个丢弃并**不是静默的**：调用方可通过缺失的文件夹名察觉。
fn push_folder(node: &Value, parent: Option<usize>, sort_index: usize, out: &mut Vec<EagleFolder>) {
    const MAX_DEPTH: usize = 64;
    push_folder_bounded(node, parent, sort_index, out, 0, MAX_DEPTH);
}

fn push_folder_bounded(
    node: &Value,
    parent: Option<usize>,
    sort_index: usize,
    out: &mut Vec<EagleFolder>,
    depth: usize,
    max_depth: usize,
) {
    if depth > max_depth {
        return;
    }
    let eagle_id = node
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    // 无 id 的文件夹无法建立关联，直接跳过（Eagle 正常不会出现）
    if eagle_id.is_empty() {
        return;
    }

    let my_index = out.len();
    out.push(EagleFolder {
        eagle_id,
        name: node
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("未命名")
            .to_string(),
        parent,
        sort_index,
        icon: node
            .get("icon")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        icon_color: node
            .get("iconColor")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    });

    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for (i, child) in children.iter().enumerate() {
            push_folder_bounded(child, Some(my_index), i, out, depth + 1, max_depth);
        }
    }
}

/// 解析单个 `.info/metadata.json`。
///
/// `info_dir` 与 `files_in_dir` 由调用方提供，这样本函数保持纯函数、易测。
pub fn parse_item_metadata(
    raw: &str,
    info_dir: &Path,
    files_in_dir: &[String],
) -> MiaoResult<EagleItem> {
    let v: Value = serde_json::from_str(raw)
        .map_err(|e| MiaoError::DecodeFailed(format!("metadata.json 解析失败: {e}")))?;

    let eagle_id = v
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| MiaoError::DecodeFailed("metadata.json 缺少 id".into()))?
        .to_string();

    let name = v
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&eagle_id)
        .to_string();

    let ext = v
        .get("ext")
        .and_then(Value::as_str)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let file_name = pick_image_file(&name, &ext, files_in_dir)?;

    // ext 缺失时从实际文件名反推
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
        rating: v
            .get("star")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 5),
        is_deleted: v.get("isDeleted").and_then(Value::as_bool).unwrap_or(false),
        source_url: v
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        annotation: v
            .get("annotation")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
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

/// 在目录文件列表里挑出「原图」。
///
/// 三级策略，从严格到宽松：
/// 1. `name.ext` 精确匹配（覆盖 99% 情况）
/// 2. 大小写不敏感匹配（备份可能来自 macOS）
/// 3. 同扩展名的第一个**非缩略图**文件
///    （Eagle 会对文件名做 sanitize，`name` 不总能直接拼出文件名；
///    此时候选里同时存在 `<x>.png` 与 `<x>_thumbnail.png`，必须排除后者）
fn pick_image_file(name: &str, ext: &str, files: &[String]) -> MiaoResult<String> {
    let expected = if ext.is_empty() {
        name.to_string()
    } else {
        format!("{name}.{ext}")
    };

    if let Some(hit) = files.iter().find(|f| **f == expected) {
        return Ok(hit.clone());
    }

    let lower = expected.to_lowercase();
    if let Some(hit) = files.iter().find(|f| f.to_lowercase() == lower) {
        return Ok(hit.clone());
    }

    if !ext.is_empty() {
        let suffix = format!(".{ext}");
        // 先找非缩略图
        if let Some(hit) = files
            .iter()
            .find(|f| f.to_lowercase().ends_with(&suffix) && !is_thumbnail(f))
        {
            return Ok(hit.clone());
        }
        // 只有缩略图可挑时也不返回 —— 宁可报缺失，也不要把缩略图当原图入库
    } else {
        // ext 完全缺失（元数据没写、文件名也没扩展名）：
        // 退化为「任取一个非缩略图文件」，再从它反推扩展名。
        // 这是 Eagle 数据的真实缺口之一。
        if let Some(hit) = files.iter().find(|f| !is_thumbnail(f) && !f.starts_with('.')) {
            return Ok(hit.clone());
        }
    }

    Err(MiaoError::AssetNotFound(format!(
        "{name} 的原图文件缺失（期望 {expected}，目录内有 {files:?}）"
    )))
}

/// 解析 palettes 数组。非法颜色（长度不足、越界）整条跳过，不做部分保留。
///
/// 为什么「整条跳过」而不是补零：一个颜色值越界说明该条数据已损坏，
/// 补零会保留一个错误的纯黑色占位，反而污染色卡检索。
fn parse_palettes(v: Option<&Value>) -> Vec<EaglePalette> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return Vec::new();
    };

    arr.iter()
        .filter_map(|p| {
            let color = p.get("color")?.as_array()?;
            if color.len() < 3 {
                return None;
            }
            let r = color[0].as_u64()?;
            let g = color[1].as_u64()?;
            let b = color[2].as_u64()?;
            if r > 255 || g > 255 || b > 255 {
                return None;
            }
            Some(EaglePalette {
                r: r as u8,
                g: g as u8,
                b: b as u8,
                ratio: p.get("ratio").and_then(Value::as_f64).unwrap_or(0.0),
            })
        })
        .collect()
}

/// 判断是否为 Eagle 生成的缩略图：`<原名>_thumbnail.<ext>`。
pub fn is_thumbnail(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let stem = match lower.rfind('.') {
        Some(p) => &lower[..p],
        None => lower.as_str(),
    };
    stem.ends_with("_thumbnail")
}

#[cfg(test)]
#[path = "parse_tests.rs"]
mod tests;
