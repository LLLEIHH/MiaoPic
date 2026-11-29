//! `skrifa` 可变字体轮廓提取 + `HintingInstance` 缓存 + `zeno` 纯 Rust 8-bit 灰度光栅化。

use std::collections::HashMap;

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{
    DrawSettings, Engine, HintingInstance, HintingOptions, OutlinePen, SmoothMode, Target,
};
use skrifa::{FontRef, GlyphId, MetadataProvider, Tag};
use zeno::{Command, Format, Mask, Origin, Scratch, Vector};

use crate::profile::HintingMode;

const MAX_HINTING_INSTANCES: usize = 96;

/// 光栅化产物：可直接写入 R8 Glyph Atlas 的 8-bit 覆盖率位图。
pub struct RasterizedGlyph {
    pub width: u32,
    pub height: u32,
    /// 相对画笔 X 的水平偏移（物理像素）。
    pub bearing_x: i32,
    /// 相对基线 Y 的向上偏移（物理像素，向上为正）。
    pub bearing_y: i32,
    /// 单通道 8-bit Alpha 覆盖率缓冲（长度 = width * height）。
    pub alpha_bitmap: Vec<u8>,
}

/// 桥接 `skrifa::OutlinePen` -> `zeno::Command`（直接翻转 Y 轴匹配屏幕向下坐标系）。
struct ZenoPen<'a> {
    commands: &'a mut Vec<Command>,
}

impl OutlinePen for ZenoPen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.commands.push(Command::MoveTo(Vector::new(x, -y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.commands.push(Command::LineTo(Vector::new(x, -y)));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.commands.push(Command::QuadTo(
            Vector::new(cx0, -cy0),
            Vector::new(x, -y),
        ));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.commands.push(Command::CurveTo(
            Vector::new(cx0, -cy0),
            Vector::new(cx1, -cy1),
            Vector::new(x, -y),
        ));
    }

    fn close(&mut self) {
        self.commands.push(Command::Close);
    }
}

#[derive(Hash, Eq, PartialEq, Clone, Copy)]
struct HintCacheKey {
    font_blob_id: u64,
    font_index: u32,
    size_q16: u16,
    wght: u16,
}

/// 可复用光栅化器（内部复用 `commands` / `scratch` 与 `HintingInstance` 缓存）。
pub struct SkrifaRasterizer {
    commands: Vec<Command>,
    scratch: Scratch,
    hint_cache: HashMap<HintCacheKey, (u64, HintingInstance)>,
    hint_tick: u64,
}

impl Default for SkrifaRasterizer {
    fn default() -> Self {
        Self::new()
    }
}

impl SkrifaRasterizer {
    pub fn new() -> Self {
        Self {
            commands: Vec::with_capacity(256),
            scratch: Scratch::new(),
            hint_cache: HashMap::with_capacity(32),
            hint_tick: 0,
        }
    }

    /// 按指定物理字号、VF `wght` 轴坐标、水平亚像素分桶与 Hinting 策略光栅化单个字形。
    #[allow(clippy::too_many_arguments)]
    pub fn rasterize(
        &mut self,
        font_blob_id: u64,
        font_bytes: &[u8],
        font_index: u32,
        glyph_id: u32,
        physical_size: f32,
        wght: u16,
        subpixel_bin: u8,
        hinting: HintingMode,
    ) -> Option<RasterizedGlyph> {
        let font = FontRef::from_index(font_bytes, font_index).ok()?;
        let outlines = font.outline_glyphs();
        let outline_glyph = outlines.get(GlyphId::new(glyph_id))?;

        // 计算可变字体 wght 轴归一化坐标（非 VF 字体安全返回默认坐标）
        let location = font.axes().location([(Tag::new(b"wght"), f32::from(wght))]);
        let loc_ref = LocationRef::new(location.coords());
        let size = Size::new(physical_size);

        self.commands.clear();
        let mut pen = ZenoPen {
            commands: &mut self.commands,
        };

        match hinting {
            HintingMode::None => {
                let settings = DrawSettings::unhinted(size, loc_ref);
                outline_glyph.draw(settings, &mut pen).ok()?;
            }
            HintingMode::Slight => {
                let size_q16 = (physical_size * 4.0).round().clamp(1.0, 65535.0) as u16;
                let key = HintCacheKey {
                    font_blob_id,
                    font_index,
                    size_q16,
                    wght,
                };
                self.hint_tick = self.hint_tick.wrapping_add(1);
                let tick = self.hint_tick;

                if !self.hint_cache.contains_key(&key) {
                    if self.hint_cache.len() >= MAX_HINTING_INSTANCES {
                        if let Some(oldest_key) = self
                            .hint_cache
                            .iter()
                            .min_by_key(|(_, (used, _))| *used)
                            .map(|(k, _)| *k)
                        {
                            self.hint_cache.remove(&oldest_key);
                        }
                    }
                    let hint_opts = HintingOptions {
                        engine: Engine::AutoFallback,
                        target: Target::Smooth {
                            mode: SmoothMode::Light,
                            symmetric_rendering: true,
                            preserve_linear_metrics: true,
                        },
                    };
                    if let Ok(inst) = HintingInstance::new(&outlines, size, loc_ref, hint_opts) {
                        self.hint_cache.insert(key, (tick, inst));
                    }
                }

                let mut drew_hinted = false;
                if let Some((used, inst)) = self.hint_cache.get_mut(&key) {
                    *used = tick;
                    let settings = DrawSettings::hinted(inst, false);
                    if outline_glyph.draw(settings, &mut pen).is_ok() {
                        drew_hinted = true;
                    } else {
                        self.commands.clear();
                    }
                }

                // 若某字体（如 CFF2 / 符号字体）不支持 Hinting，自动回退 Unhinted 绝不丢字
                if !drew_hinted {
                    let mut fallback_pen = ZenoPen {
                        commands: &mut self.commands,
                    };
                    let settings = DrawSettings::unhinted(size, loc_ref);
                    outline_glyph.draw(settings, &mut fallback_pen).ok()?;
                }
            }
        }

        if self.commands.is_empty() {
            return None;
        }

        // 拉丁字母 2 分桶亚像素水平偏移（0.0 或 0.5 物理像素）
        let subpixel_x = if subpixel_bin == 1 { 0.5 } else { 0.0 };

        // 纯 8-bit 灰度覆盖率光栅化（彻底规避 Windows ClearType 彩边）
        let (alpha_bitmap, placement) = Mask::with_scratch(&self.commands, &mut self.scratch)
            .format(Format::Alpha)
            .origin(Origin::TopLeft)
            .offset(Vector::new(subpixel_x, 0.0))
            .render();

        if placement.width == 0 || placement.height == 0 {
            return None;
        }

        Some(RasterizedGlyph {
            width: placement.width,
            height: placement.height,
            bearing_x: placement.left,
            // ZenoPen 已翻转到 Y 向下，placement.top 通常为负（位于基线上方），取反为向上正偏移
            bearing_y: -placement.top,
            alpha_bitmap,
        })
    }
}
