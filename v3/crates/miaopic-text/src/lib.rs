//! # MiaoPic Text (`miaopic-text`)
//!
//! 自研高性能双可变字体排版、光栅化与 R8 字形图集引擎：
//! - `memmap2` 零拷贝映射 `JetBrainsMono-Variable.ttf` + `MiSans-VF.ttf`（缺失时安全回退系统字体）；
//! - `parley` + `harfrust` 文本塑形与双 VF 回退、0.94 视觉缩放、0.15em 盘古之白；
//! - `skrifa` + `zeno` 精确 `wght` 轴轮廓提取、轻度 Y 轴 Hinting LRU 缓存与纯 8-bit 灰度光栅化；
//! - `etagere` 2D 装箱 + 1px padding + 多屏异构 DPI 缓存共存 + 脏矩形增量上传队列。

#![deny(clippy::all)]

pub mod atlas;
pub mod font_engine;
pub mod layout;
pub mod profile;
pub mod rasterizer;

use std::path::Path;

pub use atlas::{AtlasDirtyRect, GlyphAtlas, GlyphCacheKey, GlyphVertex};
pub use font_engine::{DualVfEngine, LoadedFontInfo};
pub use layout::{TextLayoutOutput, TextLayoutRequest};
pub use profile::{FontPairingConfig, FontRole, HintingMode, RenderProfile, UserRenderPreset};
pub use rasterizer::{RasterizedGlyph, SkrifaRasterizer};

/// 顶层字体渲染引擎实例（由 `miaopic-ffi` 以不透明句柄暴露给 Qt 6 渲染/UI 层）。
pub struct TextRenderEngine {
    engine: DualVfEngine,
    rasterizer: SkrifaRasterizer,
    atlas: GlyphAtlas,
    frame_counter: u64,
}

impl TextRenderEngine {
    /// 创建字体引擎并按初始 DPR 初始化 R8 图集（100% -> 1024px，高分屏 -> 2048px）。
    pub fn new(fonts_dir: Option<&Path>, initial_dpr: f32) -> Result<Self, String> {
        let engine = DualVfEngine::load_from_dir(fonts_dir)?;
        let profile = RenderProfile::resolve(initial_dpr, 14.0 * initial_dpr, true, UserRenderPreset::Auto);
        let atlas = GlyphAtlas::new(profile.initial_atlas_size);
        Ok(Self {
            engine,
            rasterizer: SkrifaRasterizer::new(),
            atlas,
            frame_counter: 1,
        })
    }

    pub fn info(&self) -> LoadedFontInfo {
        self.engine.info()
    }

    pub fn atlas_size(&self) -> u32 {
        self.atlas.size()
    }

    pub fn atlas_generation(&self) -> u64 {
        self.atlas.generation()
    }

    pub fn cached_glyph_count(&self) -> usize {
        self.atlas.cached_count()
    }

    pub fn atlas_pixels(&self) -> &[u8] {
        self.atlas.pixels()
    }

    pub fn dirty_rects(&self) -> &[AtlasDirtyRect] {
        self.atlas.dirty_rects()
    }

    pub fn clear_dirty_rects(&mut self) {
        self.atlas.clear_dirty_rects();
    }

    /// 执行中英混排布局、按需光栅化进 R8 图集并输出零拷贝顶点流。
    pub fn layout_text(&mut self, req: &TextLayoutRequest<'_>) -> TextLayoutOutput {
        self.frame_counter = self.frame_counter.wrapping_add(1);
        layout::layout_and_build_vertices(
            &mut self.engine,
            &mut self.rasterizer,
            &mut self.atlas,
            req,
            self.frame_counter,
        )
    }
}

#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;
