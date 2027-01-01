//! # MiaoPic 核心引擎
//!
//! NAPI-RS 导出入口。按照 AGENTS.md「三、推荐代码目录拆分」，
//! 后续切片将逐步补入 `db/`、`media/`、`color/`、`search/`、`layout/`、
//! `board/`、`watcher/`、`sync/` 等子模块。
//!
//! 当前已落地：
//! - [`error`]  统一错误类型与 NAPI 映射
//! - [`engine`] 异步心跳（跨层链路验证）
//! - [`db`]     SQLite 建库、迁移、`.lock` 互斥锁、根目录与文件夹 CRUD
//! - [`media`]  格式识别、解码、缩放、WebP 编码、两级缓存（Tier 1）
//! - [`layout`] 确定性瀑布流排版与 20B/项 ArrayBuffer 打包（虚拟滚动骨架）
//! - [`eagle`]  Eagle 素材库导入（解析 + 索引模式落库）
//! - [`import`] 通用文件批量导入（托管/索引双模式、取消、进度推送）
//! - [`watcher`] 索引库目录监听（notify + 防抖合批 + 增量扫描）
//! - [`color`]  sRGB↔CIELAB 换算与预设色名（`C=` 检索的基础）
//! - [`search`] Omni-Bar 指令检索（Tokenizer → SearchAst → 参数化 SQL）

#![deny(clippy::all)]

pub mod agent_tools;
pub mod billfish;
pub mod board;
pub mod color;
pub mod color_core;
pub mod culling;
pub mod db;
pub mod eagle;
pub mod engine;
pub mod error;
pub mod import;
pub mod ingest_meta;
pub mod layout;
pub mod library_convert;
pub mod media;
pub mod pack;
pub mod plugin;
pub mod search;
pub mod sync;
pub mod vector;
pub mod watcher;

pub use color::{rgb_to_lab, Lab};
pub use db::{Db, LibraryLock, LibrarySession, OpenMode, OpenOptions};
pub use eagle::{import_library, scan_library, ImportOptions, ImportOutcome};
pub use engine::{ping_engine, EnginePingResult};
pub use error::{MiaoError, MiaoResult};
pub use import::{
    plan_import, run_import, DuplicatePolicy, ImportMode, ImportPlan, ImportProgress, ImportStatus,
    TaskRegistry,
};
pub use layout::{compute, LayoutConfig, LayoutResult, LAYOUT_STRIDE_BYTES, LAYOUT_STRIDE_WORDS};
pub use media::{CacheKind, CacheStore, DecodedImage, ImageFormat, Router};
pub use search::{
    parse_only, search, search_ast, SearchAst, SearchRequest, SearchResult, Term,
};
pub use watcher::{WatchEvent, Watcher, WatcherConfig};
