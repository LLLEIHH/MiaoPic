//! 双 VF 混排布局（`parley`）、0.94 视觉缩放、0.15em 盘古之白、物理像素量化与顶点流生成。

use std::borrow::Cow;

use parley::style::{FontFamily, FontFeature, FontStack, FontWeight, StyleProperty};
use parley::{Layout, PositionedLayoutItem};

use crate::atlas::{GlyphAtlas, GlyphCacheKey, GlyphVertex};
use crate::font_engine::DualVfEngine;
use crate::profile::{FontRole, RenderProfile, UserRenderPreset};
use crate::rasterizer::SkrifaRasterizer;

/// 文本排版与渲染请求参数（均为逻辑坐标与逻辑字号）。
#[derive(Clone, Debug)]
pub struct TextLayoutRequest<'a> {
    pub text: &'a str,
    pub logical_font_size: f32,
    pub base_weight: u16,
    pub max_logical_width: Option<f32>,
    pub enable_ligatures: bool,
    pub is_dark_theme: bool,
    pub preset: UserRenderPreset,
    pub dpr: f32,
    /// 控件左上角在场景中的全局逻辑坐标，用于 125%/150% 分数缩放下精准锁死物理像素。
    pub origin_x_logical: f32,
    pub origin_y_logical: f32,
    /// 0 表示不限制行数；1 表示单行（超出宽度时截断）。
    pub max_lines: u32,
    /// 是否为单行启用右侧省略号截断。
    pub elide_right: bool,
}

/// 文本布局与顶点构建输出。
#[derive(Clone, Debug)]
pub struct TextLayoutOutput {
    pub logical_width: f32,
    pub logical_height: f32,
    pub gamma_scale: f32,
    pub atlas_generation: u64,
    pub vertices: Vec<GlyphVertex>,
}

/// 判断字符是否属于 CJK 汉字或全角中文标点区间。
pub fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF   // CJK 统一表意文字
        | 0x3400..=0x4DBF // 扩展 A
        | 0x3000..=0x303F // 中文标点
        | 0xFF00..=0xFFEF // 全角符号
    )
}

fn is_latin_or_digit(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

/// 判断相邻脚本边界是否需要插入盘古之白（CJK <-> ASCII 字母/数字）。
pub fn needs_pangu_gap(prev: char, next: char) -> bool {
    (is_cjk_char(prev) && is_latin_or_digit(next)) || (is_latin_or_digit(prev) && is_cjk_char(next))
}

/// 计算并光栅化文本，将字形写入共享 `GlyphAtlas` 并生成 Qt 6 `QSGGeometry` 三角形顶点。
pub fn layout_and_build_vertices(
    engine: &mut DualVfEngine,
    rasterizer: &mut SkrifaRasterizer,
    atlas: &mut GlyphAtlas,
    req: &TextLayoutRequest<'_>,
    frame_id: u64,
) -> TextLayoutOutput {
    let dpr = if req.dpr.is_finite() && req.dpr > 0.25 {
        req.dpr
    } else {
        1.0
    };
    let logical_font_size = req.logical_font_size.clamp(6.0, 256.0);
    let phys_base_size = logical_font_size * dpr;
    let profile = RenderProfile::resolve(dpr, phys_base_size, req.is_dark_theme, req.preset);

    if req.text.is_empty() {
        return TextLayoutOutput {
            logical_width: 0.0,
            logical_height: logical_font_size * 1.25,
            gamma_scale: profile.gamma_scale,
            atlas_generation: atlas.generation(),
            vertices: Vec::new(),
        };
    }

    let pairing = engine.pairing;
    let latin_wght = profile.resolve_wght(req.base_weight, FontRole::LatinMono, &pairing);
    let cjk_wght = profile.resolve_wght(req.base_weight, FontRole::CjkSans, &pairing);
    let latin_phys_size = phys_base_size * pairing.latin_optical_scale;
    let cjk_phys_size = phys_base_size;

    let max_phys_width = req.max_logical_width.filter(|w| *w > 1.0).map(|w| w * dpr);

    // 1. 先以原始文本执行双 VF 排版；若单行超宽且开启 elide_right，做字符级右侧省略号截断
    let mut owned_elided: Option<String> = None;
    let mut layout = build_parley_layout(
        engine,
        req.text,
        latin_phys_size,
        cjk_phys_size,
        latin_wght,
        cjk_wght,
        req.enable_ligatures,
        max_phys_width,
        req.max_lines == 1 && req.elide_right,
    );

    if req.max_lines == 1 && req.elide_right {
        if let Some(limit_px) = max_phys_width {
            if layout.width() > limit_px + 0.5 {
                let elided = elide_text_to_fit(
                    engine,
                    req.text,
                    latin_phys_size,
                    cjk_phys_size,
                    latin_wght,
                    cjk_wght,
                    req.enable_ligatures,
                    limit_px,
                );
                layout = build_parley_layout(
                    engine,
                    &elided,
                    latin_phys_size,
                    cjk_phys_size,
                    latin_wght,
                    cjk_wght,
                    req.enable_ligatures,
                    None,
                    true,
                );
                owned_elided = Some(elided);
            }
        }
    }
    let active_text = owned_elided.as_deref().unwrap_or(req.text);

    // 2. 预计算盘古之白额外间距像素（按每个 Run 边界叠加，不修改原文）
    let pangu_gap_px = pairing.cjk_latin_gap_em * phys_base_size;

    let origin_x_phys = req.origin_x_logical * dpr;
    let origin_y_phys = req.origin_y_logical * dpr;
    let mut vertices = Vec::with_capacity(active_text.len() * 6);
    let mut max_line_width_px: f32 = 0.0;
    let mut total_height_px: f32 = 0.0;

    let max_lines = if req.max_lines == 0 {
        usize::MAX
    } else {
        req.max_lines as usize
    };

    for (line_idx, line) in layout.lines().enumerate() {
        if line_idx >= max_lines {
            break;
        }
        let metrics = line.metrics();
        total_height_px = total_height_px.max(metrics.max_coord);

        let mut extra_pangu_x = 0.0f32;
        let mut prev_run_last_char: Option<char> = None;

        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };
            let run = glyph_run.run();
            let text_range = run.text_range();
            let run_slice = active_text.get(text_range).unwrap_or("");
            let run_first_char = run_slice.chars().next();
            let run_last_char = run_slice.chars().next_back();

            if pangu_gap_px > 0.0 {
                if let (Some(prev_c), Some(next_c)) = (prev_run_last_char, run_first_char) {
                    if needs_pangu_gap(prev_c, next_c) {
                        extra_pangu_x += pangu_gap_px;
                    }
                }
            }
            if run_last_char.is_some() {
                prev_run_last_char = run_last_char;
            }

            let font = run.font().clone();
            let run_phys_size = run.font_size();
            let is_cjk_run = run_slice.chars().any(is_cjk_char);
            let run_wght = if is_cjk_run { cjk_wght } else { latin_wght };
            let baseline_shift_px = if is_cjk_run {
                pairing.cjk_baseline_shift_em * run_phys_size
            } else {
                pairing.latin_baseline_shift_em * run_phys_size
            };

            // 基线 Y 轴强制对齐至物理整数像素（消除 125%/150% 分数缩放上下发虚）
            let baseline_y_phys =
                (origin_y_phys + glyph_run.baseline() + baseline_shift_px).round() as i32;

            let mut pen_x = origin_x_phys + glyph_run.offset() + extra_pangu_x;
            let size_q = (run_phys_size * 4.0).round().clamp(1.0, 65535.0) as u16;
            let font_blob_id = font.data.id();
            let font_bytes = font.data.data();

            for glyph in glyph_run.glyphs() {
                let abs_x = pen_x + glyph.x;
                let abs_y = baseline_y_phys - glyph.y.round() as i32;

                // X 轴策略：汉字固定 1 分桶直接取整；拉丁字母按档位支持 2 分桶（0.0 / 0.5）
                let (snapped_x, bin) = if is_cjk_run || profile.latin_subpixel_bins <= 1 {
                    (abs_x.round() as i32, 0u8)
                } else {
                    let half_steps = (abs_x * 2.0).round() as i32;
                    (half_steps.div_euclid(2), half_steps.rem_euclid(2) as u8)
                };

                let key = GlyphCacheKey {
                    font_blob_id,
                    font_index: font.index,
                    glyph_id: glyph.id,
                    physical_size_q: size_q,
                    weight_wght: run_wght,
                    subpixel_bin_x: bin,
                    hinting_mode: profile.hinting as u8,
                };

                let cached = match atlas.get(&key, frame_id) {
                    Some(g) => Some(g),
                    None => rasterizer
                        .rasterize(
                            font_blob_id,
                            font_bytes,
                            font.index,
                            glyph.id,
                            run_phys_size,
                            run_wght,
                            bin,
                            profile.hinting,
                        )
                        .and_then(|r| {
                            atlas.insert_glyph(
                                key,
                                &r.alpha_bitmap,
                                r.width,
                                r.height,
                                r.bearing_x,
                                r.bearing_y,
                                frame_id,
                            )
                        }),
                };

                if let Some(g) = cached {
                    // 先在物理像素整数空间加减，最后统一除以 dpr 并扣除控件全局偏移回到局部逻辑坐标
                    let x0 = ((snapped_x + g.bearing_x) as f32) / dpr - req.origin_x_logical;
                    let y0 = ((abs_y - g.bearing_y) as f32) / dpr - req.origin_y_logical;
                    let x1 = x0 + (g.width as f32) / dpr;
                    let y1 = y0 + (g.height as f32) / dpr;

                    let u0 = g.uv_min[0];
                    let v0 = g.uv_min[1];
                    let u1 = g.uv_max[0];
                    let v1 = g.uv_max[1];

                    vertices.push(GlyphVertex { x: x0, y: y0, u: u0, v: v0 });
                    vertices.push(GlyphVertex { x: x1, y: y0, u: u1, v: v0 });
                    vertices.push(GlyphVertex { x: x0, y: y1, u: u0, v: v1 });
                    vertices.push(GlyphVertex { x: x1, y: y0, u: u1, v: v0 });
                    vertices.push(GlyphVertex { x: x1, y: y1, u: u1, v: v1 });
                    vertices.push(GlyphVertex { x: x0, y: y1, u: u0, v: v1 });
                }

                pen_x += glyph.advance;
            }
            max_line_width_px = max_line_width_px.max(pen_x - origin_x_phys);
        }
    }

    let logical_width = (max_line_width_px.max(layout.width())) / dpr;
    let logical_height = (total_height_px.max(layout.height())) / dpr;

    TextLayoutOutput {
        logical_width,
        logical_height,
        gamma_scale: profile.gamma_scale,
        atlas_generation: atlas.generation(),
        vertices,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_parley_layout(
    engine: &mut DualVfEngine,
    text: &str,
    latin_phys_size: f32,
    cjk_phys_size: f32,
    latin_wght: u16,
    cjk_wght: u16,
    enable_ligatures: bool,
    max_phys_width: Option<f32>,
    single_line_no_wrap: bool,
) -> Layout<()> {
    let mut builder = engine
        .layout_cx
        .ranged_builder(&mut engine.font_cx, text, 1.0, true);

    let mut stack = Vec::with_capacity(1 + engine.fallback_families.len());
    stack.push(FontFamily::Named(Cow::Borrowed(&engine.primary_family)));
    for fb in &engine.fallback_families {
        stack.push(FontFamily::Named(Cow::Borrowed(fb)));
    }
    builder.push_default(StyleProperty::FontStack(FontStack::List(Cow::Borrowed(
        &stack,
    ))));
    builder.push_default(StyleProperty::FontSize(latin_phys_size));
    builder.push_default(StyleProperty::FontWeight(FontWeight::new(
        f32::from(latin_wght),
    )));

    let features = [
        FontFeature {
            tag: u32::from_be_bytes(*b"calt"),
            value: u16::from(enable_ligatures),
        },
        FontFeature {
            tag: u32::from_be_bytes(*b"liga"),
            value: u16::from(enable_ligatures),
        },
    ];
    builder.push_default(StyleProperty::FontFeatures(features.as_slice().into()));

    // 对 CJK 段落独立施加 CJK 物理字号与字重校准
    let mut run_start: Option<usize> = None;
    for (idx, ch) in text.char_indices() {
        if is_cjk_char(ch) {
            run_start.get_or_insert(idx);
        } else if let Some(start) = run_start.take() {
            builder.push(StyleProperty::FontSize(cjk_phys_size), start..idx);
            builder.push(
                StyleProperty::FontWeight(FontWeight::new(f32::from(cjk_wght))),
                start..idx,
            );
        }
    }
    if let Some(start) = run_start {
        builder.push(StyleProperty::FontSize(cjk_phys_size), start..text.len());
        builder.push(
            StyleProperty::FontWeight(FontWeight::new(f32::from(cjk_wght))),
            start..text.len(),
        );
    }

    let mut layout: Layout<()> = builder.build(text);
    layout.break_all_lines(if single_line_no_wrap {
        None
    } else {
        max_phys_width
    });
    layout
}

#[allow(clippy::too_many_arguments)]
fn elide_text_to_fit(
    engine: &mut DualVfEngine,
    text: &str,
    latin_phys_size: f32,
    cjk_phys_size: f32,
    latin_wght: u16,
    cjk_wght: u16,
    enable_ligatures: bool,
    limit_px: f32,
) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let mut lo = 0usize;
    let mut hi = chars.len();
    let mut best = String::from("…");

    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        let l = build_parley_layout(
            engine,
            &candidate,
            latin_phys_size,
            cjk_phys_size,
            latin_wght,
            cjk_wght,
            enable_ligatures,
            None,
            true,
        );
        if l.width() <= limit_px {
            best = candidate;
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    best
}
