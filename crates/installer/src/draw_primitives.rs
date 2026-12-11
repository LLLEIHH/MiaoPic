//! `tiny-skia` 矢量绘图原语与紧凑 `UiCtx` 绘图上下文（统一矢量绘制、ClearType 文本与热区收集）。

use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder,
    Pixmap, Point, RadialGradient, SpreadMode, Stroke, Transform,
};

use crate::state::{ControlId, InstallerState};
use crate::text_gdi::{TextAlign, TextCommand};

pub fn rgb(r: u8, g: u8, b: u8) -> Color { Color::from_rgba8(r, g, b, 255) }
pub fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color { Color::from_rgba8(r, g, b, a) }

#[derive(Debug, Clone, Copy)]
pub struct HitRect {
    pub id: ControlId,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl HitRect {
    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

pub fn solid_paint(color: Color) -> Paint<'static> {
    let mut p = Paint { anti_alias: true, ..Paint::default() };
    p.set_color(color);
    p
}

pub fn rounded_rect_path([x, y, w, h]: [f32; 4], r: f32) -> Option<Path> {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

pub fn fill_linear_grad(
    pm: &mut Pixmap, path: &Path, p0: (f32, f32), p1: (f32, f32), stops: Vec<GradientStop>, tf: Transform,
) {
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    if let Some(sh) = LinearGradient::new(
        Point::from_xy(p0.0, p0.1), Point::from_xy(p1.0, p1.1), stops, SpreadMode::Pad, Transform::identity(),
    ) {
        paint.shader = sh;
    }
    pm.fill_path(path, &paint, FillRule::Winding, tf, None);
}

pub fn fill_radial_grad(
    pm: &mut Pixmap, path: &Path, center: (f32, f32), radius: f32, stops: Vec<GradientStop>, tf: Transform,
) {
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    if let Some(sh) = RadialGradient::new(
        Point::from_xy(center.0, center.1), 0.0, Point::from_xy(center.0, center.1),
        radius, stops, SpreadMode::Pad, Transform::identity(),
    ) {
        paint.shader = sh;
    }
    pm.fill_path(path, &paint, FillRule::Winding, tf, None);
}

pub struct UiCtx<'a> {
    pub pm: &'a mut Pixmap,
    pub st: &'a InstallerState,
    pub scale: f32,
    pub texts: Vec<TextCommand>,
    pub hits: Vec<HitRect>,
}

impl<'a> UiCtx<'a> {
    pub fn new(pm: &'a mut Pixmap, st: &'a InstallerState, scale: f32) -> Self {
        Self { pm, st, scale, texts: Vec::with_capacity(32), hits: Vec::with_capacity(12) }
    }

    fn tf(&self) -> Transform { Transform::from_scale(self.scale, self.scale) }

    fn fill(&mut self, path: &Path, color: Color) {
        self.pm.fill_path(path, &solid_paint(color), FillRule::Winding, self.tf(), None);
    }

    fn stroke(&mut self, path: &Path, color: Color, width: f32, round: bool) {
        let stroke = Stroke {
            width,
            line_cap: if round { LineCap::Round } else { LineCap::Butt },
            line_join: if round { LineJoin::Round } else { LineJoin::Miter },
            ..Stroke::default()
        };
        self.pm.stroke_path(path, &solid_paint(color), &stroke, self.tf(), None);
    }

    pub fn fill_rect(&mut self, rect: [f32; 4], r: f32, color: Color) {
        if let Some(p) = rounded_rect_path(rect, r) { self.fill(&p, color); }
    }

    pub fn stroke_rect(&mut self, rect: [f32; 4], r: f32, color: Color, width: f32) {
        if let Some(p) = rounded_rect_path(rect, r) { self.stroke(&p, color, width, true); }
    }

    pub fn card(&mut self, rect: [f32; 4], r: f32, fill: Color, border: Color) {
        if let Some(p) = rounded_rect_path(rect, r) {
            self.fill(&p, fill);
            self.stroke(&p, border, 1.0, true);
        }
    }

    pub fn grad_rect(&mut self, rect: [f32; 4], r: f32, c0: Color, c1: Color) {
        let [x, y, w, h] = rect;
        if let Some(p) = rounded_rect_path(rect, r) {
            fill_linear_grad(self.pm, &p, (x, y), (x + w, y + h * 0.25),
                vec![GradientStop::new(0.0, c0), GradientStop::new(1.0, c1)], self.tf());
        }
    }

    pub fn shimmer(&mut self, rect: [f32; 4], r: f32, peak_alpha: u8) {
        let [x, y, w, _] = rect;
        if let Some(p) = rounded_rect_path(rect, r) {
            fill_linear_grad(self.pm, &p, (x, y), (x + w, y), vec![
                GradientStop::new(0.0, rgba(255, 255, 255, 0)),
                GradientStop::new(0.5, rgba(255, 255, 255, peak_alpha)),
                GradientStop::new(1.0, rgba(255, 255, 255, 0)),
            ], self.tf());
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, color: Color) {
        if let Some(p) = PathBuilder::from_circle(cx, cy, r) { self.fill(&p, color); }
    }

    pub fn stroke_circle(&mut self, cx: f32, cy: f32, r: f32, color: Color, width: f32) {
        if let Some(p) = PathBuilder::from_circle(cx, cy, r) { self.stroke(&p, color, width, false); }
    }

    pub fn glow(&mut self, cx: f32, cy: f32, radius: f32, inner: Color) {
        if let Some(p) = PathBuilder::from_circle(cx, cy, radius) {
            let mid = Color::from_rgba(inner.red(), inner.green(), inner.blue(), inner.alpha() * 0.25)
                .unwrap_or(rgba(0, 0, 0, 0));
            fill_radial_grad(self.pm, &p, (cx, cy), radius, vec![
                GradientStop::new(0.0, inner),
                GradientStop::new(0.55, mid),
                GradientStop::new(1.0, rgba(0, 0, 0, 0)),
            ], self.tf());
        }
    }

    pub fn line(&mut self, p0: (f32, f32), p1: (f32, f32), color: Color, width: f32) {
        let mut pb = PathBuilder::new();
        pb.move_to(p0.0, p0.1);
        pb.line_to(p1.0, p1.1);
        if let Some(p) = pb.finish() { self.stroke(&p, color, width, true); }
    }

    pub fn checkmark(&mut self, cx: f32, cy: f32, size: f32, color: Color, width: f32) {
        let mut pb = PathBuilder::new();
        pb.move_to(cx - size * 0.42, cy + size * 0.02);
        pb.line_to(cx - size * 0.10, cy + size * 0.34);
        pb.line_to(cx + size * 0.44, cy - size * 0.30);
        if let Some(p) = pb.finish() { self.stroke(&p, color, width, true); }
    }

    pub fn text(
        &mut self, [x, y, w, h]: [f32; 4], text: impl Into<String>, size_px: f32,
        bold: bool, color: (u8, u8, u8), align: TextAlign,
    ) -> &mut TextCommand {
        self.texts.push(TextCommand {
            x, y, w, h, text: text.into(), size_px, bold, color, align, wrap: false, path_ellipsis: false,
        });
        self.texts.last_mut().unwrap()
    }

    pub fn push_hit(&mut self, id: ControlId, [x, y, w, h]: [f32; 4]) {
        self.hits.push(HitRect { id, x, y, w, h });
    }

    pub fn primary_btn(&mut self, id: ControlId, [x, y, w, h]: [f32; 4], label: &str, danger: bool) {
        let hovered = self.st.hover == Some(id);
        let dy = if self.st.pressed == Some(id) { 1.0 } else { 0.0 };
        let (c0, c1) = match (danger, hovered) {
            (true, true) => (rgb(239, 68, 68), rgb(220, 38, 38)),
            (true, false) => (rgb(220, 38, 38), rgb(185, 28, 28)),
            (false, true) => (rgb(96, 165, 250), rgb(59, 130, 246)),
            (false, false) => (rgb(59, 130, 246), rgb(37, 99, 235)),
        };
        let r = [x, y + dy, w, h];
        self.grad_rect(r, 8.0, c0, c1);
        self.stroke_rect(r, 8.0, rgba(255, 255, 255, 34), 1.0);
        self.text(r, label, 13.5, true, (255, 255, 255), TextAlign::Center);
        self.push_hit(id, [x, y, w, h]);
    }

    pub fn secondary_btn(&mut self, id: ControlId, rect: [f32; 4], label: &str) {
        let hovered = self.st.hover == Some(id);
        let (bg, bd) = if hovered { (rgb(46, 46, 46), rgb(74, 74, 74)) } else { (rgb(34, 34, 34), rgb(54, 54, 54)) };
        self.card(rect, 8.0, bg, bd);
        self.text(rect, label, 13.0, false, (226, 226, 226), TextAlign::Center);
        self.push_hit(id, rect);
    }

    pub fn checkbox(&mut self, id: ControlId, x: f32, y: f32, w: f32, checked: bool, label: &str) {
        let hovered = self.st.hover == Some(id);
        let hit = [x - 6.0, y - 4.0, w + 12.0, 28.0];
        if hovered { self.fill_rect(hit, 6.0, rgb(28, 28, 28)); }
        let by = y + 2.0;
        if checked {
            self.fill_rect([x, by, 16.0, 16.0], 4.0, rgb(59, 130, 246));
            self.checkmark(x + 8.0, by + 8.0, 9.5, rgb(255, 255, 255), 1.8);
        } else {
            let bc = if hovered { rgb(100, 100, 100) } else { rgb(66, 66, 66) };
            self.fill_rect([x, by, 16.0, 16.0], 4.0, rgb(24, 24, 24));
            self.stroke_rect([x, by, 16.0, 16.0], 4.0, bc, 1.2);
        }
        self.text([x + 26.0, y, w - 26.0, 20.0], label, 13.0, false, (218, 218, 218), TextAlign::Left);
        self.push_hit(id, hit);
    }
}
