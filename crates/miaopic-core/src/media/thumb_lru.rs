//! Rust 侧按像素字节加权的内存 LRU 缩略图缓存（§3.1 / §5.3）。
//!
//! 关键特性：
//! - 缓存值保存预乘 Alpha 的 `Arc<[u8]>`，命中后零 `memcpy` 直接移交 `QImage::Format_RGBA8888_Premultiplied`；
//! - 支持性能档（64~96 MB）与质量档（128~160 MB）动态无感调整上限及闲置主动收缩，切换档位不清空既有缓存；
//! - 使用 `BTreeMap<u64, ThumbMemKey>` + `HashMap` 实现零 `unsafe` 的精确 LRU 淘汰。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex;

use super::thumb_policy::ThumbTier;

/// 内存 LRU 键：区分素材 ID、像素桶、档位与可选静止高清 LOD 边长。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThumbMemKey {
    pub asset_id: String,
    pub bucket: u32,
    pub tier: ThumbTier,
    /// `0` 表示常规缩略图；`> 0` 表示质量档静止原图 LOD 降采样缓存
    pub lod_edge: u32,
    /// 若 QML 指定了更小的 `sourceSize`（如 256px 胶片条），独立区分
    pub requested_edge: u32,
}

/// 缓存的预乘 Alpha RGBA8888 缩略图（可零拷贝共享给 Qt `QImage`）。
#[derive(Debug, Clone)]
pub struct CachedThumbPixels {
    pub width: u32,
    pub height: u32,
    pub natural_width: u32,
    pub natural_height: u32,
    pub bit_depth: u8,
    pub color_mode: String,
    pub source_hash: String,
    pub cache_path: PathBuf,
    pub bucket: u32,
    pub tier: ThumbTier,
    pub is_cropped: bool,
    pub file_mtime_ns: i64,
    /// 预乘 Alpha `RGBA8888` 连续像素缓冲（长度 === `width * height * 4`）
    pub rgba_premul: Arc<[u8]>,
}

/// 内存 LRU 实时统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThumbMemoryStats {
    pub entries: usize,
    pub used_bytes: usize,
    pub max_bytes: usize,
}

struct LruEntry {
    value: Arc<CachedThumbPixels>,
    weight: usize,
    stamp: u64,
}

struct LruState {
    map: HashMap<ThumbMemKey, LruEntry>,
    order: BTreeMap<u64, ThumbMemKey>,
    used_bytes: usize,
    max_bytes: usize,
    next_stamp: u64,
}

/// 线程安全的字节加权内存 LRU 缓存。
pub struct ThumbMemoryLru {
    state: Mutex<LruState>,
}

impl std::fmt::Debug for ThumbMemoryLru {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.stats();
        f.debug_struct("ThumbMemoryLru")
            .field("entries", &st.entries)
            .field("used_bytes", &st.used_bytes)
            .field("max_bytes", &st.max_bytes)
            .finish()
    }
}

impl ThumbMemoryLru {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(LruState {
                map: HashMap::with_capacity(512),
                order: BTreeMap::new(),
                used_bytes: 0,
                max_bytes: max_bytes.max(16 * 1024 * 1024),
                next_stamp: 1,
            }),
        }
    }

    /// 查询缓存并刷新 LRU 访问顺序。
    pub fn get(&self, key: &ThumbMemKey) -> Option<Arc<CachedThumbPixels>> {
        let mut st = self.state.lock();
        let old_stamp = st.map.get(key)?.stamp;
        st.order.remove(&old_stamp);
        let new_stamp = st.next_stamp;
        st.next_stamp = st.next_stamp.wrapping_add(1).max(1);
        let entry = st.map.get_mut(key)?;
        entry.stamp = new_stamp;
        let cloned = Arc::clone(&entry.value);
        st.order.insert(new_stamp, key.clone());
        Some(cloned)
    }

    /// 写入缓存并按字节预算淘汰最久未用项。
    pub fn insert(&self, key: ThumbMemKey, value: Arc<CachedThumbPixels>) {
        let weight = value.rgba_premul.len();
        let mut st = self.state.lock();
        // 单张大于整个预算一半的极端图仍允许暂存，但避免反复挤空缓存
        if weight > st.max_bytes {
            return;
        }
        if let Some(prev) = st.map.remove(&key) {
            st.order.remove(&prev.stamp);
            st.used_bytes = st.used_bytes.saturating_sub(prev.weight);
        }
        let stamp = st.next_stamp;
        st.next_stamp = st.next_stamp.wrapping_add(1).max(1);
        st.used_bytes = st.used_bytes.saturating_add(weight);
        st.order.insert(stamp, key.clone());
        st.map.insert(
            key,
            LruEntry {
                value,
                weight,
                stamp,
            },
        );
        evict_over_budget(&mut st);
    }

    /// 动态调整内存上限（切换性能档/质量档时调用，**不清空既有缓存**，仅淘汰超出部分）。
    pub fn set_max_bytes(&self, new_max_bytes: usize) {
        let mut st = self.state.lock();
        st.max_bytes = new_max_bytes.max(16 * 1024 * 1024);
        evict_over_budget(&mut st);
    }

    /// 失效指定素材在内存中的全部缓存项（源文件变更或重建缩略图时调用）。
    pub fn invalidate_asset(&self, asset_id: &str) {
        let mut st = self.state.lock();
        let keys: Vec<ThumbMemKey> = st
            .map
            .keys()
            .filter(|k| k.asset_id == asset_id)
            .cloned()
            .collect();
        for k in keys {
            if let Some(removed) = st.map.remove(&k) {
                st.order.remove(&removed.stamp);
                st.used_bytes = st.used_bytes.saturating_sub(removed.weight);
            }
        }
    }

    /// 主动收缩内存占用至 `target_bytes` 以下（不改变 `max_bytes` 额定上限，供窗口最小化/闲置/关闭预览后回收常驻内存）。
    pub fn trim_to_bytes(&self, target_bytes: usize) {
        let mut st = self.state.lock();
        evict_to_limit(&mut st, target_bytes);
        if st.map.len() < st.map.capacity() / 4 {
            let cap = st.map.len().max(64);
            st.map.shrink_to(cap);
        }
    }

    /// 清空全部内存缓存。
    pub fn clear(&self) {
        let mut st = self.state.lock();
        st.map.clear();
        st.map.shrink_to(64);
        st.order.clear();
        st.used_bytes = 0;
    }

    pub fn stats(&self) -> ThumbMemoryStats {
        let st = self.state.lock();
        ThumbMemoryStats {
            entries: st.map.len(),
            used_bytes: st.used_bytes,
            max_bytes: st.max_bytes,
        }
    }
}

fn evict_over_budget(st: &mut LruState) {
    let limit = st.max_bytes;
    evict_to_limit(st, limit);
}

fn evict_to_limit(st: &mut LruState, limit_bytes: usize) {
    while st.used_bytes > limit_bytes {
        let Some((&oldest_stamp, _)) = st.order.iter().next() else {
            break;
        };
        let Some(oldest_key) = st.order.remove(&oldest_stamp) else {
            break;
        };
        if let Some(removed) = st.map.remove(&oldest_key) {
            st.used_bytes = st.used_bytes.saturating_sub(removed.weight);
        }
    }
}
