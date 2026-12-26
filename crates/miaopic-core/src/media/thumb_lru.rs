//! Rust 侧按像素字节加权的内存 LRU 缩略图缓存（零分配 `get_borrowed` + O(1) `invalidate_asset`）。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex;

use super::thumb_policy::ThumbTier;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThumbMemKey {
    pub asset_id: String,
    pub bucket: u32,
    pub tier: ThumbTier,
    pub lod_edge: u32,
    pub requested_edge: u32,
}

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
    pub rgba_premul: Arc<[u8]>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThumbMemoryStats {
    pub entries: usize,
    pub used_bytes: usize,
    pub max_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ThumbSubKey {
    bucket: u32,
    tier: ThumbTier,
    lod_edge: u32,
    requested_edge: u32,
}

struct LruEntry {
    value: Arc<CachedThumbPixels>,
    weight: usize,
    stamp: u64,
}

struct LruState {
    map: HashMap<Arc<str>, Vec<(ThumbSubKey, LruEntry)>>,
    order: BTreeMap<u64, (Arc<str>, ThumbSubKey)>,
    entry_count: usize,
    used_bytes: usize,
    max_bytes: usize,
    next_stamp: u64,
}

impl LruState {
    fn next_stamp(&mut self) -> u64 {
        let s = self.next_stamp;
        self.next_stamp = self.next_stamp.wrapping_add(1).max(1);
        s
    }

    fn remove_slot(&mut self, asset_id: &str, sub: ThumbSubKey, remove_from_order: bool) {
        let mut empty = false;
        if let Some(slots) = self.map.get_mut(asset_id) {
            if let Some(pos) = slots.iter().position(|(s, _)| *s == sub) {
                let (_, prev) = slots.swap_remove(pos);
                if remove_from_order {
                    self.order.remove(&prev.stamp);
                }
                self.used_bytes = self.used_bytes.saturating_sub(prev.weight);
                self.entry_count = self.entry_count.saturating_sub(1);
            }
            empty = slots.is_empty();
        }
        if empty {
            self.map.remove(asset_id);
        }
    }

    fn evict_to(&mut self, limit_bytes: usize) {
        while self.used_bytes > limit_bytes {
            let Some((&oldest_stamp, _)) = self.order.iter().next() else { break };
            let Some((oldest_id, oldest_sub)) = self.order.remove(&oldest_stamp) else { break };
            self.remove_slot(&oldest_id, oldest_sub, false);
        }
    }
}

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
                entry_count: 0,
                used_bytes: 0,
                max_bytes: max_bytes.max(16 * 1024 * 1024),
                next_stamp: 1,
            }),
        }
    }

    /// 零堆分配借用查询缓存并刷新 LRU 访问顺序（120fps 滚屏热路径专用）。
    pub fn get_borrowed(
        &self,
        asset_id: &str,
        bucket: u32,
        tier: ThumbTier,
        lod_edge: u32,
        requested_edge: u32,
    ) -> Option<Arc<CachedThumbPixels>> {
        let sub = ThumbSubKey { bucket, tier, lod_edge, requested_edge };
        let mut st = self.state.lock();
        let (key_arc, old_stamp, cloned) = {
            let (k_ref, slots) = st.map.get_key_value(asset_id)?;
            let (_, entry) = slots.iter().find(|(s, _)| *s == sub)?;
            (Arc::clone(k_ref), entry.stamp, Arc::clone(&entry.value))
        };
        st.order.remove(&old_stamp);
        let new_stamp = st.next_stamp();
        if let Some(slots) = st.map.get_mut(asset_id) {
            if let Some((_, entry)) = slots.iter_mut().find(|(s, _)| *s == sub) {
                entry.stamp = new_stamp;
            }
        }
        st.order.insert(new_stamp, (key_arc, sub));
        Some(cloned)
    }

    /// 兼容复用查询：先查精确键；当 `lod_edge == 0` 时，允许复用同素材内存中规格不低于请求的高清条目
    /// （例如画廊 768/512px 热缓存可直接 0ms 供文件夹卡片 384px、详情面板或缩小列宽后零解码命中）。
    pub fn get_borrowed_compatible(
        &self,
        asset_id: &str,
        bucket: u32,
        tier: ThumbTier,
        lod_edge: u32,
        requested_edge: u32,
    ) -> Option<Arc<CachedThumbPixels>> {
        #[inline]
        fn effective_edge(b: u32, req_edge: u32) -> u32 {
            if req_edge == 0 { b } else { req_edge.min(b) }
        }

        let exact = ThumbSubKey { bucket, tier, lod_edge, requested_edge };
        let need_edge = effective_edge(bucket, requested_edge);
        let mut st = self.state.lock();
        let (key_arc, matched_sub, old_stamp, cloned) = {
            let (k_ref, slots) = st.map.get_key_value(asset_id)?;
            let found = slots.iter().find(|(s, _)| *s == exact).or_else(|| {
                if lod_edge != 0 {
                    // 静止 LOD 请求若可由内存中未裁切的高清 Quality 常规缩略图直接满足，0ms 复用避免回源重解原图
                    return slots
                        .iter()
                        .filter(|(s, e)| {
                            s.lod_edge == 0
                                && s.tier.is_quality()
                                && !e.value.is_cropped
                                && e.value.width.max(e.value.height) >= lod_edge
                        })
                        .min_by_key(|(_, e)| e.value.width.max(e.value.height));
                }
                slots
                    .iter()
                    .filter(|(s, _)| {
                        s.lod_edge == 0
                            && s.bucket >= bucket
                            && s.tier >= tier
                            && effective_edge(s.bucket, s.requested_edge) >= need_edge
                    })
                    .min_by_key(|(s, _)| {
                        (effective_edge(s.bucket, s.requested_edge), s.bucket, s.tier.as_u8())
                    })
            })?;
            (Arc::clone(k_ref), found.0, found.1.stamp, Arc::clone(&found.1.value))
        };
        st.order.remove(&old_stamp);
        let new_stamp = st.next_stamp();
        if let Some(slots) = st.map.get_mut(asset_id) {
            if let Some((_, entry)) = slots.iter_mut().find(|(s, _)| *s == matched_sub) {
                entry.stamp = new_stamp;
            }
        }
        st.order.insert(new_stamp, (key_arc, matched_sub));
        Some(cloned)
    }

    pub fn get(&self, key: &ThumbMemKey) -> Option<Arc<CachedThumbPixels>> {
        self.get_borrowed(&key.asset_id, key.bucket, key.tier, key.lod_edge, key.requested_edge)
    }

    pub fn insert(&self, key: ThumbMemKey, value: Arc<CachedThumbPixels>) {
        let weight = value.rgba_premul.len();
        let sub = ThumbSubKey {
            bucket: key.bucket,
            tier: key.tier,
            lod_edge: key.lod_edge,
            requested_edge: key.requested_edge,
        };
        let mut st = self.state.lock();
        st.remove_slot(&key.asset_id, sub, true);
        if weight > st.max_bytes {
            return;
        }
        let stamp = st.next_stamp();
        st.used_bytes = st.used_bytes.saturating_add(weight);
        st.entry_count += 1;

        let key_arc: Arc<str> = st
            .map
            .get_key_value(key.asset_id.as_str())
            .map(|(k, _)| Arc::clone(k))
            .unwrap_or_else(|| Arc::from(key.asset_id.into_boxed_str()));
        st.order.insert(stamp, (Arc::clone(&key_arc), sub));
        st.map
            .entry(key_arc)
            .or_insert_with(|| Vec::with_capacity(2))
            .push((sub, LruEntry { value, weight, stamp }));
        let limit = st.max_bytes;
        st.evict_to(limit);
    }

    pub fn set_max_bytes(&self, new_max_bytes: usize) {
        let mut st = self.state.lock();
        st.max_bytes = new_max_bytes.max(16 * 1024 * 1024);
        let limit = st.max_bytes;
        st.evict_to(limit);
    }

    /// O(1) 失效指定素材在内存中的全部缓存项。
    pub fn invalidate_asset(&self, asset_id: &str) {
        let mut st = self.state.lock();
        if let Some(slots) = st.map.remove(asset_id) {
            for (_, removed) in slots {
                st.order.remove(&removed.stamp);
                st.used_bytes = st.used_bytes.saturating_sub(removed.weight);
                st.entry_count = st.entry_count.saturating_sub(1);
            }
        }
    }

    pub fn trim_to_bytes(&self, target_bytes: usize) {
        let mut st = self.state.lock();
        st.evict_to(target_bytes);
        if st.map.len() < st.map.capacity() / 4 {
            let cap = st.map.len().max(64);
            st.map.shrink_to(cap);
        }
    }

    pub fn clear(&self) {
        let mut st = self.state.lock();
        st.map.clear();
        st.map.shrink_to(64);
        st.order.clear();
        st.entry_count = 0;
        st.used_bytes = 0;
    }

    pub fn stats(&self) -> ThumbMemoryStats {
        let st = self.state.lock();
        ThumbMemoryStats { entries: st.entry_count, used_bytes: st.used_bytes, max_bytes: st.max_bytes }
    }
}

/// L1B 压缩 WebP 字节 LRU 缓存（按 `(bucket, source_hash)` 内容寻址，零拷贝 `Arc<[u8]>` 共享）：
/// 在较小字节预算（16–32 MiB）内常驻数百张缩略图压缩字节，回滚命中时省去磁盘 open/read 并 1–2ms SIMD 复原。
struct WebpLruEntry {
    bytes: Arc<[u8]>,
    weight: usize,
    stamp: u64,
}

struct WebpLruState {
    map: HashMap<Arc<str>, Vec<(u32, WebpLruEntry)>>,
    order: BTreeMap<u64, (Arc<str>, u32)>,
    entry_count: usize,
    used_bytes: usize,
    max_bytes: usize,
    next_stamp: u64,
}

impl WebpLruState {
    fn next_stamp(&mut self) -> u64 {
        let s = self.next_stamp;
        self.next_stamp = self.next_stamp.wrapping_add(1).max(1);
        s
    }

    fn remove_slot(&mut self, source_hash: &str, bucket: u32, remove_from_order: bool) {
        let mut empty = false;
        if let Some(slots) = self.map.get_mut(source_hash) {
            if let Some(pos) = slots.iter().position(|(b, _)| *b == bucket) {
                let (_, prev) = slots.swap_remove(pos);
                if remove_from_order {
                    self.order.remove(&prev.stamp);
                }
                self.used_bytes = self.used_bytes.saturating_sub(prev.weight);
                self.entry_count = self.entry_count.saturating_sub(1);
            }
            empty = slots.is_empty();
        }
        if empty {
            self.map.remove(source_hash);
        }
    }

    fn evict_to(&mut self, limit_bytes: usize) {
        while self.used_bytes > limit_bytes {
            let Some((&oldest_stamp, _)) = self.order.iter().next() else { break };
            let Some((oldest_hash, oldest_bucket)) = self.order.remove(&oldest_stamp) else { break };
            self.remove_slot(&oldest_hash, oldest_bucket, false);
        }
    }
}

pub struct ThumbWebpLru {
    state: Mutex<WebpLruState>,
}

impl std::fmt::Debug for ThumbWebpLru {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let st = self.stats();
        f.debug_struct("ThumbWebpLru")
            .field("entries", &st.entries)
            .field("used_bytes", &st.used_bytes)
            .field("max_bytes", &st.max_bytes)
            .finish()
    }
}

impl ThumbWebpLru {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(WebpLruState {
                map: HashMap::with_capacity(512),
                order: BTreeMap::new(),
                entry_count: 0,
                used_bytes: 0,
                max_bytes: max_bytes.max(4 * 1024 * 1024),
                next_stamp: 1,
            }),
        }
    }

    pub fn contains_borrowed(&self, bucket: u32, source_hash: &str) -> bool {
        let st = self.state.lock();
        st.map
            .get(source_hash)
            .is_some_and(|slots| slots.iter().any(|(b, _)| *b == bucket))
    }

    pub fn get_borrowed(&self, bucket: u32, source_hash: &str) -> Option<Arc<[u8]>> {
        let mut st = self.state.lock();
        let (key_arc, old_stamp, cloned) = {
            let (k_ref, slots) = st.map.get_key_value(source_hash)?;
            let (_, entry) = slots.iter().find(|(b, _)| *b == bucket)?;
            (Arc::clone(k_ref), entry.stamp, Arc::clone(&entry.bytes))
        };
        st.order.remove(&old_stamp);
        let new_stamp = st.next_stamp();
        if let Some(slots) = st.map.get_mut(source_hash) {
            if let Some((_, entry)) = slots.iter_mut().find(|(b, _)| *b == bucket) {
                entry.stamp = new_stamp;
            }
        }
        st.order.insert(new_stamp, (key_arc, bucket));
        Some(cloned)
    }

    pub fn insert(&self, bucket: u32, source_hash: &str, bytes: Arc<[u8]>) {
        let weight = bytes.len();
        if weight == 0 || source_hash.is_empty() {
            return;
        }
        let mut st = self.state.lock();
        st.remove_slot(source_hash, bucket, true);
        if weight > st.max_bytes {
            return;
        }
        let stamp = st.next_stamp();
        st.used_bytes = st.used_bytes.saturating_add(weight);
        st.entry_count += 1;
        let key_arc: Arc<str> = st
            .map
            .get_key_value(source_hash)
            .map(|(k, _)| Arc::clone(k))
            .unwrap_or_else(|| Arc::from(source_hash));
        st.order.insert(stamp, (Arc::clone(&key_arc), bucket));
        st.map
            .entry(key_arc)
            .or_insert_with(|| Vec::with_capacity(1))
            .push((bucket, WebpLruEntry { bytes, weight, stamp }));
        let limit = st.max_bytes;
        st.evict_to(limit);
    }

    pub fn set_max_bytes(&self, new_max_bytes: usize) {
        let mut st = self.state.lock();
        st.max_bytes = new_max_bytes.max(4 * 1024 * 1024);
        let limit = st.max_bytes;
        st.evict_to(limit);
    }

    /// O(1) 失效指定内容哈希关联的全部压缩 WebP 缓存项。
    pub fn invalidate_hash(&self, source_hash: &str) {
        if source_hash.is_empty() {
            return;
        }
        let mut st = self.state.lock();
        if let Some(slots) = st.map.remove(source_hash) {
            for (_, removed) in slots {
                st.order.remove(&removed.stamp);
                st.used_bytes = st.used_bytes.saturating_sub(removed.weight);
                st.entry_count = st.entry_count.saturating_sub(1);
            }
        }
    }

    pub fn trim_to_bytes(&self, target_bytes: usize) {
        let mut st = self.state.lock();
        st.evict_to(target_bytes);
        if st.map.len() < st.map.capacity() / 4 {
            let cap = st.map.len().max(64);
            st.map.shrink_to(cap);
        }
    }

    pub fn clear(&self) {
        let mut st = self.state.lock();
        st.map.clear();
        st.map.shrink_to(64);
        st.order.clear();
        st.entry_count = 0;
        st.used_bytes = 0;
    }

    pub fn stats(&self) -> ThumbMemoryStats {
        let st = self.state.lock();
        ThumbMemoryStats { entries: st.entry_count, used_bytes: st.used_bytes, max_bytes: st.max_bytes }
    }
}
