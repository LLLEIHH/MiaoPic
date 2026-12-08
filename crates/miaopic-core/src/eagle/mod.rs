//! Eagle 库导入（Phase 1 Step 1.2 的 Eagle 专用分支）。
//!
//! ## 目标
//!
//! 把用户的 Eagle 库原样搬进 MiaoPic，**素材文件留在原处不复制**
//! （3.5 GB / 3700 个文件，复制既慢又占双份空间）。
//! 走的是 `library_roots.mode = 'indexed'` 语义：只建索引，不接管文件。
//!
//! ## Eagle 库结构（实测 v4.0.0）
//!
//! ```text
//! <Name>.library/
//! ├── metadata.json          ← 文件夹树（递归 children）+ 应用版本
//! ├── tags.json              ← {"historyTags":[...], "starredTags":[]}
//! └── images/
//!     └── <EAGLE_ID>.info/
//!         ├── metadata.json  ← 单素材：id/name/ext/width/height/tags/folders/url/palettes...
//!         ├── <原文件名>
//!         └── <原文件名>_thumbnail.png
//! ```
//!
//! ## 实测样本库数据分布
//!
//! | 指标 | 实测 |
//! |---|---|
//! | `.info` 目录数 | 3750 |
//! | 有效 metadata | 3697 |
//! | 空目录（无 metadata.json） | 52 |
//! | 截断的 JSON | 1 |
//! | `isDeleted = true` | 60 |
//! | 不在任何文件夹 | 109 |
//! | 带 url | 3309 |
//! | 文件夹总数 / 最大深度 | 519 / 4 |
//!
//! 这些数字决定了必须处理：空目录、损坏 JSON、已删除项、孤儿素材（无文件夹）。
//!
//! ## 模块划分
//!
//! - [`parse`]  纯解析：Eagle JSON → 中性中间结构（**可单测，不碰磁盘副作用**）
//! - [`import`] 落库：中间结构 + 文件哈希 → SQLite 事务

pub mod import;
pub mod parse;
pub mod parse_scan;

pub use import::{
    import_library, import_library_pooled, import_library_with_progress, ImportOptions, ImportOutcome,
};
pub use parse::{
    is_thumbnail, parse_folder_tree, parse_item_metadata, EagleFolder, EagleItem, EagleLibraryScan,
    EaglePalette, EagleSkipped,
};
pub use parse_scan::{scan_library, validate_library_dir};
