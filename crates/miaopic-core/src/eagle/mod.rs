//! Eagle 素材库导入（索引模式不复制文件：[`parse`] 纯 JSON 解析 + [`parse_scan`] 读盘 + [`import`] 两阶段落库）。

pub mod import;
pub mod parse;
pub mod parse_scan;

pub use import::{
    import_library, import_library_dir_fast, import_library_dir_fast_pooled, import_library_pooled,
    import_library_with_progress, ImportOptions, ImportOutcome,
};
pub use parse::{
    is_thumbnail, parse_folder_tree, parse_item_metadata, EagleFolder, EagleItem, EagleLibraryScan,
    EaglePalette, EagleSkipped,
};
pub use parse_scan::{
    parse_root_and_list_info_dirs, scan_library, scan_single_info_dir, validate_library_dir,
};
