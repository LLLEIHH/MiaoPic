//! 全局单通道 `R8` 字形纹理图集（`etagere` 2D 装箱 + 1px Padding + LRU 淘汰 + 脏矩形队列）。

use std::collections::HashMap;

use etagere::{size2, Allocation, AtlasAllocator};

const GLYPH_PADDING: i32 = 1;
const MAX_ATLAS_SIZE: u32 = 4096;

/// 跨 FFI 零拷贝传输的单个字形顶点（16 字节紧凑排布，直接映射 Qt `QSGGeometry`）。
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphVertex {
    pub x: f32,
    pub y: f32,
    pub u: f32,
    pub v: f32,
}

/// 需增量上传至 GPU `QRhiTexture::R8` 的脏矩形区域。
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasDirtyRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// 多屏异构 DPI / 双 VF 多字重共存缓存键（跨屏拖动无需清空图集）。
#[derive(Hash, Eq, PartialEq, Clone, Copy, Debug)]
pub struct GlyphCacheKey {
    pub font_blob_id: u64,
    pub font_index: u32,
    pub glyph_id: u32,
    /// 量化物理字号（`round(physical_size * 4.0)`）。
    pub physical_size_q: u16,
    /// 量化后的 VF `wght` 轴值（步进 10）。
    pub weight_wght: u16,
    /// 汉字固定 0；拉丁分数缩放取 0 或 1。
    pub subpixel_bin_x: u8,
    /// 0 = None, 1 = Slight。
    pub hinting_mode: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct CachedGlyph {
    pub alloc: Allocation,
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    pub bearing_x: i32,
    pub bearing_y: i32,
    pub width: u32,
    pub height: u32,
    pub last_used_frame: u64,
}

/// 全局共享 R8 字形纹理图集。
pub struct GlyphAtlas {
    size: u32,
    generation: u64,
    pixels: Vec<u8>,
    allocator: AtlasAllocator,
    cache: HashMap<GlyphCacheKey, CachedGlyph>,
    dirty_rects: Vec<AtlasDirtyRect>,
}

impl GlyphAtlas {
    pub fn new(initial_size: u32) -> Self {
        let size = initial_size.clamp(512, MAX_ATLAS_SIZE);
        Self {
            size,
            generation: 1,
            pixels: vec![0u8; (size as usize) * (size as usize)],
            allocator: AtlasAllocator::new(size2(size as i32, size as i32)),
            cache: HashMap::with_capacity(2048),
            dirty_rects: Vec::with_capacity(64),
        }
    }

    pub fn size(&self) -> u32 {
        self.size
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn cached_count(&self) -> usize {
        self.cache.len()
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn dirty_rects(&self) -> &[AtlasDirtyRect] {
        &self.dirty_rects
    }

    pub fn clear_dirty_rects(&mut self) {
        self.dirty_rects.clear();
    }

    /// 查询缓存并刷新最近使用帧号。
    pub fn get(&mut self, key: &GlyphCacheKey, frame_id: u64) -> Option<CachedGlyph> {
        let entry = self.cache.get_mut(key)?;
        entry.last_used_frame = frame_id;
        Some(*entry)
    }

    /// 写入新光栅化的字形位图（自动预留 1px padding，空间不足时优先 LRU 淘汰，必要时扩容）。
    #[allow(clippy::too_many_arguments)]
    pub fn insert_glyph(
        &mut self,
        key: GlyphCacheKey,
        bitmap: &[u8],
        w: u32,
        h: u32,
        bearing_x: i32,
        bearing_y: i32,
        frame_id: u64,
    ) -> Option<CachedGlyph> {
        if w == 0 || h == 0 || bitmap.len() < (w as usize) * (h as usize) {
            return None;
        }
        let alloc_w = (w as i32) + GLYPH_PADDING * 2;
        let alloc_h = (h as i32) + GLYPH_PADDING * 2;
        if alloc_w > self.size as i32 || alloc_h > self.size as i32 {
            return None;
        }

        let alloc = match self.allocator.allocate(size2(alloc_w, alloc_h)) {
            Some(a) => a,
            None => {
                // 1) 优先淘汰最久未使用的 25% 缓存字形
                self.evict_lru_fraction(frame_id);
                match self.allocator.allocate(size2(alloc_w, alloc_h)) {
                    Some(a) => a,
                    None => {
                        // 2) 若仍放不下，尝试倍增图集尺寸（最大 4096）或整表重置
                        let next_size = (self.size * 2).min(MAX_ATLAS_SIZE);
                        self.reset_and_resize(next_size);
                        self.allocator.allocate(size2(alloc_w, alloc_h))?
                    }
                }
            }
        };

        let rect = alloc.rectangle;
        let dst_x = (rect.min.x + GLYPH_PADDING) as u32;
        let dst_y = (rect.min.y + GLYPH_PADDING) as u32;

        // 清零 1px padding 边框，防止相邻字形在缩放动画 Linear 采样时渗色
        let pad_x0 = rect.min.x as u32;
        let pad_y0 = rect.min.y as u32;
        let pad_w = (rect.max.x - rect.min.x) as u32;
        let pad_h = (rect.max.y - rect.min.y) as u32;
        for row in 0..pad_h {
            let row_start = ((pad_y0 + row) * self.size + pad_x0) as usize;
            self.pixels[row_start..row_start + pad_w as usize].fill(0);
        }

        for row in 0..h {
            let src_start = (row * w) as usize;
            let dst_start = ((dst_y + row) * self.size + dst_x) as usize;
            self.pixels[dst_start..dst_start + w as usize]
                .copy_from_slice(&bitmap[src_start..src_start + w as usize]);
        }

        self.dirty_rects.push(AtlasDirtyRect {
            x: pad_x0,
            y: pad_y0,
            w: pad_w,
            h: pad_h,
        });

        let inv = 1.0 / (self.size as f32);
        let glyph = CachedGlyph {
            alloc,
            uv_min: [(dst_x as f32) * inv, (dst_y as f32) * inv],
            uv_max: [((dst_x + w) as f32) * inv, ((dst_y + h) as f32) * inv],
            bearing_x,
            bearing_y,
            width: w,
            height: h,
            last_used_frame: frame_id,
        };

        self.cache.insert(key, glyph);
        Some(glyph)
    }

    fn evict_lru_fraction(&mut self, current_frame: u64) {
        if self.cache.is_empty() {
            return;
        }
        let mut entries: Vec<(GlyphCacheKey, u64, Allocation)> = self
            .cache
            .iter()
            .filter(|(_, g)| g.last_used_frame < current_frame)
            .map(|(k, g)| (*k, g.last_used_frame, g.alloc))
            .collect();
        entries.sort_by_key(|(_, frame, _)| *frame);

        let evict_count = (entries.len() / 4).max(1);
        for (key, _, alloc) in entries.into_iter().take(evict_count) {
            self.allocator.deallocate(alloc.id);
            self.cache.remove(&key);
        }
    }

    fn reset_and_resize(&mut self, new_size: u32) {
        self.size = new_size.clamp(512, MAX_ATLAS_SIZE);
        self.generation = self.generation.wrapping_add(1);
        self.pixels.clear();
        self.pixels
            .resize((self.size as usize) * (self.size as usize), 0u8);
        self.allocator = AtlasAllocator::new(size2(self.size as i32, self.size as i32));
        self.cache.clear();
        self.dirty_rects.clear();
        self.dirty_rects.push(AtlasDirtyRect {
            x: 0,
            y: 0,
            w: self.size,
            h: self.size,
        });
    }
}
