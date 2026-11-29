//! MiaoPic 猫耳取景框 + 电光蓝光学光圈品牌矢量标志绘制（与 `apps/desktop/build/icon.svg` 同源）。

use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, PathBuilder, Pixmap,
    Point, RadialGradient, SpreadMode, Stroke, Transform,
};

use crate::draw_primitives::{rgb, rgba, rounded_rect_path};

pub fn draw_brand_logo(pm: &mut Pixmap, x: f32, y: f32, size: f32, scale: f32, pulse: f32) {
    let s = size / 512.0;
    let tf = Transform::from_translate(x, y)
        .pre_scale(s, s)
        .post_scale(scale, scale);

    // 1. 圆角底座与光学内光晕
    if let Some(base) = rounded_rect_path(24.0, 24.0, 464.0, 464.0, 112.0) {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        if let Some(sh) = LinearGradient::new(
            Point::from_xy(24.0, 24.0),
            Point::from_xy(488.0, 488.0),
            vec![
                GradientStop::new(0.0, rgb(36, 36, 36)),
                GradientStop::new(0.55, rgb(22, 22, 22)),
                GradientStop::new(1.0, rgb(14, 14, 14)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            paint.shader = sh;
        }
        pm.fill_path(&base, &paint, FillRule::Winding, tf, None);

        let glow_alpha = (0.30 + 0.10 * pulse).clamp(0.2, 0.45);
        let mut gp = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        if let Some(sh) = RadialGradient::new(
            Point::from_xy(256.0, 240.0),
            0.0,
            Point::from_xy(256.0, 240.0),
            230.0,
            vec![
                GradientStop::new(0.0, Color::from_rgba(0.23, 0.51, 0.96, glow_alpha).unwrap()),
                GradientStop::new(1.0, rgba(0, 0, 0, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            gp.shader = sh;
        }
        pm.fill_path(&base, &gp, FillRule::Winding, tf, None);

        let mut rim_p = Paint::default();
        rim_p.set_color(rgba(255, 255, 255, 42));
        rim_p.anti_alias = true;
        pm.stroke_path(
            &base,
            &rim_p,
            &Stroke {
                width: 6.0,
                ..Stroke::default()
            },
            tf,
            None,
        );
    }

    // 2. 猫耳取景框轮廓
    let mut pb = PathBuilder::new();
    pb.move_to(134.0, 218.0);
    pb.line_to(134.0, 140.0);
    pb.cubic_to(134.0, 128.0, 148.0, 122.0, 157.0, 130.0);
    pb.line_to(208.0, 174.0);
    pb.line_to(304.0, 174.0);
    pb.line_to(355.0, 130.0);
    pb.cubic_to(364.0, 122.0, 378.0, 128.0, 378.0, 140.0);
    pb.line_to(378.0, 334.0);
    pb.cubic_to(378.0, 362.0, 356.0, 384.0, 328.0, 384.0);
    pb.line_to(184.0, 384.0);
    pb.cubic_to(156.0, 384.0, 134.0, 362.0, 134.0, 334.0);
    pb.close();
    if let Some(frame) = pb.finish() {
        let mut fill_p = Paint::default();
        fill_p.set_color(rgb(26, 26, 26));
        fill_p.anti_alias = true;
        pm.fill_path(&frame, &fill_p, FillRule::Winding, tf, None);

        let mut st_p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        if let Some(sh) = LinearGradient::new(
            Point::from_xy(134.0, 130.0),
            Point::from_xy(378.0, 384.0),
            vec![
                GradientStop::new(0.0, rgb(245, 245, 245)),
                GradientStop::new(1.0, rgb(180, 180, 180)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            st_p.shader = sh;
        }
        let st = Stroke {
            width: 22.0,
            line_join: LineJoin::Round,
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&frame, &st_p, &st, tf, None);
    }

    // 3. 电光蓝光圈与高光
    if let Some(lens) = PathBuilder::from_circle(256.0, 280.0, 66.0) {
        let mut lp = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        if let Some(sh) = LinearGradient::new(
            Point::from_xy(200.0, 224.0),
            Point::from_xy(312.0, 336.0),
            vec![
                GradientStop::new(0.0, rgb(147, 197, 253)),
                GradientStop::new(0.5, rgb(59, 130, 246)),
                GradientStop::new(1.0, rgb(29, 78, 216)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            lp.shader = sh;
        }
        pm.fill_path(&lens, &lp, FillRule::Winding, tf, None);
    }
    for (cx, cy, r, col) in [
        (256.0, 280.0, 30.0, rgb(18, 18, 18)),
        (236.0, 260.0, 13.0, rgba(255, 255, 255, 238)),
        (278.0, 298.0, 6.5, rgba(147, 197, 253, 220)),
    ] {
        if let Some(c) = PathBuilder::from_circle(cx, cy, r) {
            let mut p = Paint::default();
            p.set_color(col);
            p.anti_alias = true;
            pm.fill_path(&c, &p, FillRule::Winding, tf, None);
        }
    }
}
