//! Billfish 本地素材库只读解析模块（支持 Billfish 3.x 与 2.x 兼容表结构）。
//!
//! 严格只读访问 `<素材库>/.bf/billfish.db`（不向源库写入任何字节，支持在 Billfish 运行时并发只读），
//! 提取完整文件夹层级、排序、颜色、标签（含多级标签组与颜色）、评分、备注/批注、来源 URL、
//! 主色调（Windows COLORREF BGR 精确解码）以及回收站状态。

pub mod parse;

pub use parse::{
    inspect_billfish_library, load_billfish_library, looks_like_billfish_dir,
    map_billfish_color_index, parse_billfish_colors_v2, resolve_billfish_library,
    BillfishFolder, BillfishInspection, BillfishItem, BillfishLibraryData, BillfishTag,
};
