//! E3：近似废片聚类与纯本地清晰度选优引擎（Near-Duplicate Culling）。
//!
//! - [`sharpness`]：纯 Rust 拉普拉斯方差（Laplacian Variance）+ 曝光裁切惩罚清晰度评分（零外部依赖）；
//! - [`cluster`]：`visual` 轨多模态向量余弦相似度（默认阈值 0.92）+ `phash` 汉明距离联合聚类，
//!   结合清晰度与分辨率自动标出推荐保留主图，并提供安全处置动作（收拢进 Stack 或打标 `AI-待清理`，绝不自动删文件）。

pub mod cluster;
pub mod sharpness;

pub use cluster::{
    apply_cluster_stack_cover, apply_cluster_tag_cleanup, scan_near_duplicate_clusters,
    CullingActionResult, CullingCluster, CullingItem, CullingScanOptions, CullingScanReport,
};
pub use sharpness::{compute_sharpness, SharpnessReport};

#[cfg(test)]
mod culling_tests;
