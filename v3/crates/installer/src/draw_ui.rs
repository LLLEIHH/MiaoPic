//! MiaoPic 自绘无边框高定暗黑安装界面（740×476 逻辑坐标系，零饱和度纯中性灰 + 电光蓝）。
#![allow(clippy::too_many_arguments)]

use tiny_skia::Pixmap;

use crate::draw_logo::draw_brand_logo;
use crate::draw_pages::{
    draw_complete, draw_error, draw_installing, draw_uninstall_confirm, draw_uninstalled,
    draw_uninstalling,
};
use crate::draw_primitives::{
    draw_checkmark, draw_line, fill_circle, fill_radial_glow, fill_rounded_gradient_h,
    fill_rounded_rect, rgb, rgba, stroke_rounded_rect,
};
use crate::state::{format_bytes, ControlId, InstallerState, Page, APP_VERSION, WINDOW_H, WINDOW_W};
use crate::text_gdi::{TextAlign, TextCommand};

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

pub struct FrameOutput {
    pub texts: Vec<TextCommand>,
    pub hits: Vec<HitRect>,
}

const RAIL_W: f32 = 248.0;

#[allow(clippy::too_many_arguments)]
pub fn push_text(
    texts: &mut Vec<TextCommand>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    text: impl Into<String>,
    size_px: f32,
    bold: bool,
    color: (u8, u8, u8),
    align: TextAlign,
) {
    texts.push(TextCommand {
        x,
        y,
        w,
        h,
        text: text.into(),
        size_px,
        bold,
        color,
        align,
        wrap: false,
        path_ellipsis: false,
    });
}

/// 绘制整帧安装界面，返回文本叠加指令与可点击热区。
pub fn render_frame(pm: &mut Pixmap, st: &InstallerState, scale: f32) -> FrameOutput {
    let mut texts = Vec::with_capacity(32);
    let mut hits = Vec::with_capacity(12);
    let w = WINDOW_W as f32;
    let h = WINDOW_H as f32;

    // 1. 纯中性灰主画布与左侧品牌展示栏
    pm.fill(rgb(18, 18, 18));
    fill_rounded_rect(pm, 0.0, 0.0, RAIL_W, h, 0.0, rgb(22, 22, 22), scale);

    // 柔和品牌氛围光晕（安装中呼吸律动）
    let pulse = (st.anim_t * 2.2).sin() * 0.5 + 0.5;
    let glow_a = match st.page {
        Page::Complete => (34.0 + 10.0 * pulse) as u8,
        Page::Error | Page::UninstallConfirm | Page::Uninstalling => 34,
        _ => (28.0 + 14.0 * pulse) as u8,
    };
    let glow_col = match st.page {
        Page::Complete => rgba(16, 185, 129, glow_a),
        Page::Error | Page::UninstallConfirm | Page::Uninstalling => rgba(245, 158, 11, glow_a),
        _ => rgba(59, 130, 246, glow_a),
    };
    fill_radial_glow(pm, RAIL_W * 0.5, 148.0, 150.0, glow_col, scale);
    fill_radial_glow(pm, w - 120.0, 70.0, 180.0, rgba(59, 130, 246, 14), scale);

    // 左侧与右侧分割线
    draw_line(pm, RAIL_W, 0.0, RAIL_W, h, rgb(38, 38, 38), 1.0, scale);

    // 左侧栏内容：版本徽章 + 猫耳光圈 Logo + 品牌宣言 + 三大卖点
    fill_rounded_rect(pm, 24.0, 22.0, 108.0, 22.0, 11.0, rgb(32, 32, 32), scale);
    stroke_rounded_rect(pm, 24.0, 22.0, 108.0, 22.0, 11.0, rgb(48, 48, 48), 1.0, scale);
    push_text(
        &mut texts,
        24.0,
        22.0,
        108.0,
        22.0,
        format!("v{APP_VERSION} · Win64"),
        11.0,
        false,
        (165, 165, 165),
        TextAlign::Center,
    );

    draw_brand_logo(pm, (RAIL_W - 94.0) * 0.5, 92.0, 94.0, scale, pulse);

    push_text(&mut texts, 20.0, 198.0, RAIL_W - 40.0, 32.0, "MiaoPic", 25.0, true, (245, 245, 245), TextAlign::Center);
    push_text(
        &mut texts,
        20.0,
        232.0,
        RAIL_W - 40.0,
        20.0,
        "桌面视觉素材与白板工作台",
        12.5,
        false,
        (138, 138, 138),
        TextAlign::Center,
    );

    // 左侧底部三项架构亮点
    let pillars = [
        ("Rust 引擎", "10 万级 60fps 零漂移画廊"),
        ("Omni-Bar", "指令胶囊与 CIELAB 色彩直查"),
        ("自由白板", "Frame 画板与离线增量同步"),
    ];
    for (i, (k, v)) in pillars.iter().enumerate() {
        let py = 296.0 + (i as f32) * 52.0;
        fill_rounded_rect(pm, 20.0, py, RAIL_W - 40.0, 42.0, 8.0, rgb(28, 28, 28), scale);
        stroke_rounded_rect(pm, 20.0, py, RAIL_W - 40.0, 42.0, 8.0, rgb(42, 42, 42), 1.0, scale);
        fill_circle(pm, 34.0, py + 21.0, 3.2, rgb(59, 130, 246), scale);
        push_text(&mut texts, 45.0, py + 5.0, RAIL_W - 72.0, 16.0, *k, 11.5, true, (226, 226, 226), TextAlign::Left);
        push_text(&mut texts, 45.0, py + 21.0, RAIL_W - 72.0, 16.0, *v, 10.5, false, (132, 132, 132), TextAlign::Left);
    }

    // 2. 顶部自定义窗口控制按钮（最小化 / 关闭）
    draw_window_buttons(pm, st, w, scale, &mut hits);

    // 3. 右侧主内容区按状态分页绘制
    let rx = RAIL_W + 32.0;
    let rw = w - RAIL_W - 64.0;
    match st.page {
        Page::Welcome => draw_welcome(pm, st, rx, rw, scale, &mut texts, &mut hits),
        Page::Installing => draw_installing(pm, st, rx, rw, scale, &mut texts, &mut hits),
        Page::Complete => draw_complete(pm, st, rx, rw, scale, &mut texts, &mut hits),
        Page::Error => draw_error(pm, st, rx, rw, scale, &mut texts, &mut hits),
        Page::UninstallConfirm => draw_uninstall_confirm(pm, st, rx, rw, scale, &mut texts, &mut hits),
        Page::Uninstalling => draw_uninstalling(pm, st, rx, rw, scale, &mut texts),
        Page::Uninstalled => draw_uninstalled(pm, st, rx, rw, scale, &mut texts, &mut hits),
    }

    // 窗口 1px 外描边
    stroke_rounded_rect(pm, 0.5, 0.5, w - 1.0, h - 1.0, 0.0, rgb(46, 46, 46), 1.0, scale);
    FrameOutput { texts, hits }
}

fn draw_window_buttons(
    pm: &mut Pixmap,
    st: &InstallerState,
    w: f32,
    scale: f32,
    hits: &mut Vec<HitRect>,
) {
    let min_r = HitRect { id: ControlId::Minimize, x: w - 74.0, y: 12.0, w: 28.0, h: 26.0 };
    let cls_r = HitRect { id: ControlId::Close, x: w - 40.0, y: 12.0, w: 28.0, h: 26.0 };

    if st.hover == Some(ControlId::Minimize) {
        fill_rounded_rect(pm, min_r.x, min_r.y, min_r.w, min_r.h, 6.0, rgb(42, 42, 42), scale);
    }
    draw_line(pm, min_r.x + 9.0, min_r.y + 13.0, min_r.x + 19.0, min_r.y + 13.0, rgb(180, 180, 180), 1.5, scale);

    let cls_hover = st.hover == Some(ControlId::Close);
    if cls_hover {
        fill_rounded_rect(pm, cls_r.x, cls_r.y, cls_r.w, cls_r.h, 6.0, rgb(210, 48, 48), scale);
    }
    let xc = if cls_hover { rgb(255, 255, 255) } else { rgb(180, 180, 180) };
    draw_line(pm, cls_r.x + 9.5, cls_r.y + 8.5, cls_r.x + 18.5, cls_r.y + 17.5, xc, 1.5, scale);
    draw_line(pm, cls_r.x + 18.5, cls_r.y + 8.5, cls_r.x + 9.5, cls_r.y + 17.5, xc, 1.5, scale);

    hits.push(min_r);
    hits.push(cls_r);
}

fn draw_checkbox(
    pm: &mut Pixmap,
    st: &InstallerState,
    id: ControlId,
    x: f32,
    y: f32,
    w: f32,
    checked: bool,
    label: &str,
    scale: f32,
    texts: &mut Vec<TextCommand>,
    hits: &mut Vec<HitRect>,
) {
    let hovered = st.hover == Some(id);
    if hovered {
        fill_rounded_rect(pm, x - 6.0, y - 4.0, w + 12.0, 28.0, 6.0, rgb(28, 28, 28), scale);
    }
    let bx = x;
    let by = y + 2.0;
    if checked {
        fill_rounded_rect(pm, bx, by, 16.0, 16.0, 4.0, rgb(59, 130, 246), scale);
        draw_checkmark(pm, bx + 8.0, by + 8.0, 9.5, rgb(255, 255, 255), 1.8, scale);
    } else {
        fill_rounded_rect(pm, bx, by, 16.0, 16.0, 4.0, rgb(24, 24, 24), scale);
        let bc = if hovered { rgb(100, 100, 100) } else { rgb(66, 66, 66) };
        stroke_rounded_rect(pm, bx, by, 16.0, 16.0, 4.0, bc, 1.2, scale);
    }
    push_text(texts, x + 26.0, y, w - 26.0, 20.0, label, 13.0, false, (218, 218, 218), TextAlign::Left);
    hits.push(HitRect { id, x: x - 6.0, y: y - 4.0, w: w + 12.0, h: 28.0 });
}

pub fn draw_primary_btn(
    pm: &mut Pixmap,
    st: &InstallerState,
    id: ControlId,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    danger: bool,
    scale: f32,
    texts: &mut Vec<TextCommand>,
    hits: &mut Vec<HitRect>,
) {
    let hovered = st.hover == Some(id);
    let pressed = st.pressed == Some(id);
    let dy = if pressed { 1.0 } else { 0.0 };
    let (c0, c1) = if danger {
        if hovered { (rgb(239, 68, 68), rgb(220, 38, 38)) } else { (rgb(220, 38, 38), rgb(185, 28, 28)) }
    } else if hovered {
        (rgb(96, 165, 250), rgb(59, 130, 246))
    } else {
        (rgb(59, 130, 246), rgb(37, 99, 235))
    };
    fill_rounded_gradient_h(pm, x, y + dy, w, h, 8.0, c0, c1, scale);
    stroke_rounded_rect(pm, x, y + dy, w, h, 8.0, rgba(255, 255, 255, 34), 1.0, scale);
    push_text(texts, x, y + dy, w, h, label, 13.5, true, (255, 255, 255), TextAlign::Center);
    hits.push(HitRect { id, x, y, w, h });
}

pub fn draw_secondary_btn(
    pm: &mut Pixmap,
    st: &InstallerState,
    id: ControlId,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    scale: f32,
    texts: &mut Vec<TextCommand>,
    hits: &mut Vec<HitRect>,
) {
    let hovered = st.hover == Some(id);
    let bg = if hovered { rgb(46, 46, 46) } else { rgb(34, 34, 34) };
    let bd = if hovered { rgb(74, 74, 74) } else { rgb(54, 54, 54) };
    fill_rounded_rect(pm, x, y, w, h, 8.0, bg, scale);
    stroke_rounded_rect(pm, x, y, w, h, 8.0, bd, 1.0, scale);
    push_text(texts, x, y, w, h, label, 13.0, false, (226, 226, 226), TextAlign::Center);
    hits.push(HitRect { id, x, y, w, h });
}

fn draw_welcome(
    pm: &mut Pixmap,
    st: &InstallerState,
    rx: f32,
    rw: f32,
    scale: f32,
    texts: &mut Vec<TextCommand>,
    hits: &mut Vec<HitRect>,
) {
    push_text(texts, rx, 50.0, rw, 30.0, "欢迎安装 MiaoPic", 22.0, true, (245, 245, 245), TextAlign::Left);
    push_text(
        texts,
        rx,
        84.0,
        rw,
        20.0,
        "免管理员权限快速部署，不会修改或移动您现有的本地素材库",
        12.5,
        false,
        (140, 140, 140),
        TextAlign::Left,
    );

    // 安装路径卡片
    let cy = 124.0;
    fill_rounded_rect(pm, rx, cy, rw, 92.0, 10.0, rgb(24, 24, 24), scale);
    stroke_rounded_rect(pm, rx, cy, rw, 92.0, 10.0, rgb(42, 42, 42), 1.0, scale);
    push_text(texts, rx + 16.0, cy + 12.0, 120.0, 18.0, "安装目录", 12.0, true, (205, 205, 205), TextAlign::Left);

    let req = format_bytes(st.required_bytes.max(1024 * 1024));
    let space_str = match st.free_space_bytes {
        Some(free) => format!("约需 {req} · 磁盘可用 {}", format_bytes(free)),
        None => format!("约需 {req}"),
    };
    push_text(texts, rx + 130.0, cy + 12.0, rw - 146.0, 18.0, space_str, 11.5, false, (132, 132, 132), TextAlign::Right);

    // 路径输入显示框 + 更改按钮
    let box_y = cy + 40.0;
    let btn_w = 78.0;
    let box_w = rw - 32.0 - btn_w - 10.0;
    fill_rounded_rect(pm, rx + 16.0, box_y, box_w, 36.0, 7.0, rgb(16, 16, 16), scale);
    stroke_rounded_rect(pm, rx + 16.0, box_y, box_w, 36.0, 7.0, rgb(48, 48, 48), 1.0, scale);
    texts.push(TextCommand {
        x: rx + 26.0,
        y: box_y,
        w: box_w - 20.0,
        h: 36.0,
        text: st.install_dir.to_string_lossy().to_string(),
        size_px: 12.5,
        bold: false,
        color: (224, 224, 224),
        align: TextAlign::Left,
        wrap: false,
        path_ellipsis: true,
    });
    draw_secondary_btn(pm, st, ControlId::BrowseDir, rx + 16.0 + box_w + 10.0, box_y, btn_w, 36.0, "更改...", scale, texts, hits);

    // 三个自绘选项框
    let opt_y = 238.0;
    draw_checkbox(pm, st, ControlId::ToggleDesktop, rx + 6.0, opt_y, rw - 12.0, st.create_desktop, "创建桌面快捷方式", scale, texts, hits);
    draw_checkbox(pm, st, ControlId::ToggleStartMenu, rx + 6.0, opt_y + 36.0, rw - 12.0, st.create_start_menu, "创建开始菜单程序入口", scale, texts, hits);
    draw_checkbox(pm, st, ControlId::ToggleLaunch, rx + 6.0, opt_y + 72.0, rw - 12.0, st.launch_after, "安装完成后立即启动 MiaoPic", scale, texts, hits);

    // 底部主操作栏
    draw_line(pm, rx, 396.0, rx + rw, 396.0, rgb(34, 34, 34), 1.0, scale);
    push_text(texts, rx, 416.0, 230.0, 22.0, "GPL-3.0 开源 · 纯本地零遥测", 11.5, false, (112, 112, 112), TextAlign::Left);
    draw_primary_btn(pm, st, ControlId::PrimaryAction, rx + rw - 154.0, 408.0, 154.0, 40.0, "立即安装", false, scale, texts, hits);
}
