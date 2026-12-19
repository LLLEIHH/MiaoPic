//! 纯 Rust 紧凑内存 `f16` 向量检索引擎（`VectorIndex` + `rayon` 并行余弦扫描 + 多路 RRF 融合）。

pub mod index;

pub use index::{
    evict, evict_all, forget_conn, fuse_rrf, invalidate, invalidate_conn, load_for_conn,
    search_conn, VectorIndex,
};
