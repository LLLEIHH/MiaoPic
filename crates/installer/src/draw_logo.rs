//! MiaoPic 品牌图标绘制（与 `v3/assets/icons/miao.png` / `miaopic.ico` 同源）。

use std::io::Read;
use std::sync::OnceLock;

use flate2::read::ZlibDecoder;
use tiny_skia::{
    BlendMode, Color, FilterQuality, GradientStop, IntSize, PathBuilder, Pixmap, PixmapPaint,
    Transform,
};

use crate::draw_primitives::{fill_radial_grad, rgba};

const LOGO_DIM: u32 = 192;
const LOGO_ZLIB: &[u8] = include_bytes!("../resources/brand-logo-192.rgba.zlib");

fn brand_logo_pixmap() -> Option<&'static Pixmap> {
    static CACHE: OnceLock<Option<Pixmap>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let mut decoder = ZlibDecoder::new(LOGO_ZLIB);
            let mut raw = Vec::with_capacity((LOGO_DIM * LOGO_DIM * 4) as usize);
            decoder.read_to_end(&mut raw).ok()?;
            let sz = IntSize::from_wh(LOGO_DIM, LOGO_DIM)?;
            Pixmap::from_vec(raw, sz)
        })
        .as_ref()
}

pub fn draw_brand_logo(pm: &mut Pixmap, x: f32, y: f32, size: f32, scale: f32, pulse: f32) {
    // 1. 图标背后柔和光晕，贴合暗黑安装界面左侧栏层次
    let cx = x + size * 0.5;
    let cy = y + size * 0.5;
    let glow_r = size * 0.72;
    if let Some(circle) = PathBuilder::from_circle(cx, cy, glow_r) {
        let glow_alpha = (0.24 + 0.10 * pulse).clamp(0.18, 0.38);
        fill_radial_grad(
            pm,
            &circle,
            (cx, cy),
            glow_r,
            vec![
                GradientStop::new(0.0, Color::from_rgba(0.38, 0.30, 0.88, glow_alpha).unwrap()),
                GradientStop::new(0.6, Color::from_rgba(0.20, 0.52, 0.82, glow_alpha * 0.35).unwrap()),
                GradientStop::new(1.0, rgba(0, 0, 0, 0)),
            ],
            Transform::from_scale(scale, scale),
        );
    }

    // 2. 高分预乘 RGBA 品牌图标（Bicubic 缩放适配 100%~200% DPI）
    if let Some(logo) = brand_logo_pixmap() {
        let inset = size * 0.03;
        let draw_size = size - inset * 2.0;
        let img_scale = draw_size / (LOGO_DIM as f32);
        let tf = Transform::from_scale(img_scale, img_scale)
            .post_translate(x + inset, y + inset)
            .post_scale(scale, scale);
        let paint = PixmapPaint {
            opacity: 1.0,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Bicubic,
        };
        pm.draw_pixmap(0, 0, logo.as_ref(), &paint, tf, None);
    }
}
