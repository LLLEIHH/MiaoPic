//! 完成页、错误页与卸载向导页面绘制（从 `draw_ui.rs` 拆出，单文件 ≤ 400 行）。
#![allow(clippy::too_many_arguments)]

use tiny_skia::Pixmap;

use crate::draw_primitives::{
    draw_checkmark, draw_line, fill_circle, fill_radial_glow, fill_rounded_gradient_h,
    fill_rounded_rect, fill_shimmer_beam, rgb, rgba, stroke_circle, stroke_rounded_rect,
};
use crate::draw_ui::{draw_primary_btn, draw_secondary_btn, push_text, HitRect};
use crate::state::{format_bytes, ControlId, InstallStep, InstallerState, FEATURE_SLIDES};
use crate::text_gdi::{TextAlign, TextCommand};

pub fn draw_installing(
    pm: &mut Pixmap,
    st: &InstallerState,
    rx: f32,
    rw: f32,
    scale: f32,
    texts: &mut Vec<TextCommand>,
    _hits: &mut Vec<HitRect>,
) {
    let pct = (st.display_progress.clamp(0.0, 1.0) * 100.0).round() as u32;
    push_text(texts, rx, 50.0, rw - 90.0, 30.0, "正在安装 MiaoPic", 22.0, true, (245, 245, 245), TextAlign::Left);
    push_text(texts, rx + rw - 90.0, 46.0, 90.0, 34.0, format!("{pct}%"), 26.0, true, (96, 165, 250), TextAlign::Right);

    let bar_y = 94.0;
    let bar_h = 10.0;
    fill_rounded_rect(pm, rx, bar_y, rw, bar_h, 5.0, rgb(34, 34, 34), scale);
    let fill_w = (rw * st.display_progress.clamp(0.0, 1.0)).max(12.0);
    fill_rounded_gradient_h(pm, rx, bar_y, fill_w, bar_h, 5.0, rgb(37, 99, 235), rgb(96, 165, 250), scale);
    let sweep = ((st.anim_t * 0.65) % 1.0) * (fill_w + 90.0) - 45.0;
    let beam_x = sweep.max(0.0);
    let beam_end = (sweep + 84.0).min(fill_w);
    if beam_end - beam_x > 10.0 {
        fill_shimmer_beam(pm, rx + beam_x, bar_y, beam_end - beam_x, bar_h, 5.0, 125, scale);
    }

    texts.push(TextCommand {
        x: rx,
        y: 112.0,
        w: rw - 148.0,
        h: 18.0,
        text: st.current_file.replace('/', "\\"),
        size_px: 11.5,
        bold: false,
        color: (142, 142, 142),
        align: TextAlign::Left,
        wrap: false,
        path_ellipsis: true,
    });
    let bytes_text = if st.total_bytes > 0 {
        format!("{} / {}", format_bytes(st.extracted_bytes), format_bytes(st.total_bytes))
    } else {
        String::new()
    };
    push_text(texts, rx + rw - 142.0, 112.0, 142.0, 18.0, bytes_text, 11.5, false, (165, 165, 165), TextAlign::Right);

    let steps = [
        InstallStep::Verify,
        InstallStep::Extract,
        InstallStep::Shortcuts,
        InstallStep::Register,
    ];
    let cur_idx = st.step.index();
    let list_y = 148.0;
    for i in 0..(steps.len() - 1) {
        let y0 = list_y + (i as f32) * 34.0 + 18.0;
        let y1 = list_y + ((i + 1) as f32) * 34.0 + 2.0;
        let col = if i < cur_idx { rgba(16, 185, 129, 130) } else { rgb(46, 46, 46) };
        draw_line(pm, rx + 10.0, y0, rx + 10.0, y1, col, 1.4, scale);
    }
    for (i, step) in steps.iter().enumerate() {
        let sy = list_y + (i as f32) * 34.0;
        let cx = rx + 10.0;
        let cy = sy + 10.0;
        if i < cur_idx {
            fill_circle(pm, cx, cy, 8.5, rgba(16, 185, 129, 36), scale);
            fill_circle(pm, cx, cy, 7.0, rgb(16, 185, 129), scale);
            draw_checkmark(pm, cx, cy, 8.0, rgb(14, 14, 14), 1.8, scale);
            push_text(texts, rx + 28.0, sy, rw - 28.0, 20.0, step.label(), 12.5, false, (162, 162, 162), TextAlign::Left);
        } else if i == cur_idx {
            let pulse_r = 10.0 + ((st.anim_t * 4.0).sin() * 0.5 + 0.5) * 2.5;
            fill_circle(pm, cx, cy, pulse_r, rgba(59, 130, 246, 48), scale);
            fill_circle(pm, cx, cy, 5.5, rgb(59, 130, 246), scale);
            push_text(texts, rx + 28.0, sy, rw - 28.0, 20.0, step.label(), 13.0, true, (242, 242, 242), TextAlign::Left);
        } else {
            stroke_circle(pm, cx, cy, 6.0, rgb(66, 66, 66), 1.4, scale);
            push_text(texts, rx + 28.0, sy, rw - 28.0, 20.0, step.label(), 12.5, false, (102, 102, 102), TextAlign::Left);
        }
    }

    let card_y = 304.0;
    fill_rounded_rect(pm, rx, card_y, rw, 124.0, 11.0, rgb(24, 24, 24), scale);
    stroke_rounded_rect(pm, rx, card_y, rw, 124.0, 11.0, rgb(42, 42, 42), 1.0, scale);
    let slide = st.current_slide();
    let slide_idx = ((st.anim_t / 3.2) as usize) % FEATURE_SLIDES.len();

    fill_rounded_rect(pm, rx + 18.0, card_y + 18.0, 74.0, 20.0, 10.0, rgba(59, 130, 246, 36), scale);
    push_text(texts, rx + 18.0, card_y + 18.0, 74.0, 20.0, slide.badge, 10.5, true, (96, 165, 250), TextAlign::Center);
    push_text(texts, rx + 18.0, card_y + 46.0, rw - 36.0, 24.0, slide.title, 15.0, true, (242, 242, 242), TextAlign::Left);
    texts.push(TextCommand {
        x: rx + 18.0,
        y: card_y + 74.0,
        w: rw - 36.0,
        h: 36.0,
        text: slide.desc.into(),
        size_px: 12.0,
        bold: false,
        color: (148, 148, 148),
        align: TextAlign::Left,
        wrap: true,
        path_ellipsis: false,
    });

    for i in 0..FEATURE_SLIDES.len() {
        let dx = rx + rw - 18.0 - ((FEATURE_SLIDES.len() - 1 - i) as f32) * 14.0;
        let col = if i == slide_idx { rgb(59, 130, 246) } else { rgb(58, 58, 58) };
        fill_circle(pm, dx, card_y + 28.0, if i == slide_idx { 3.5 } else { 2.5 }, col, scale);
    }
}

pub fn draw_complete(
    pm: &mut Pixmap,
    st: &InstallerState,
    rx: f32,
    rw: f32,
    scale: f32,
    texts: &mut Vec<TextCommand>,
    hits: &mut Vec<HitRect>,
) {
    fill_radial_glow(pm, rx + 26.0, 80.0, 44.0, rgba(16, 185, 129, 55), scale);
    fill_circle(pm, rx + 26.0, 80.0, 22.0, rgb(16, 185, 129), scale);
    draw_checkmark(pm, rx + 26.0, 80.0, 20.0, rgb(14, 14, 14), 3.0, scale);

    push_text(texts, rx + 62.0, 56.0, rw - 62.0, 28.0, "MiaoPic 已准备就绪", 22.0, true, (245, 245, 245), TextAlign::Left);
    push_text(texts, rx + 62.0, 88.0, rw - 62.0, 20.0, "Qt 6 界面、Rust 核心引擎与可变字体均已部署完成，随时开启整理之旅", 12.5, false, (142, 142, 142), TextAlign::Left);

    let cy = 136.0;
    fill_rounded_rect(pm, rx, cy, rw, 152.0, 11.0, rgb(24, 24, 24), scale);
    stroke_rounded_rect(pm, rx, cy, rw, 152.0, 11.0, rgb(42, 42, 42), 1.0, scale);

    let rows = [
        ("安装位置", st.install_dir.to_string_lossy().to_string(), true),
        ("核心组件", "Qt 6 Quick RHI · Rust 核心引擎 · 自由白板".into(), false),
        (
            "快捷方式",
            match (st.create_desktop, st.create_start_menu) {
                (true, true) => "已创建桌面快捷方式与开始菜单入口".into(),
                (true, false) => "已创建桌面快捷方式".into(),
                (false, true) => "已创建开始菜单入口".into(),
                (false, false) => "未创建快捷方式（可从安装目录直接启动）".into(),
            },
            false,
        ),
        ("数据安全", "您的素材库与缓存保存在独立目录，升级与卸载均不受影响".into(), false),
    ];
    for (i, (k, v, is_path)) in rows.iter().enumerate() {
        let ry = cy + 16.0 + (i as f32) * 32.0;
        push_text(texts, rx + 18.0, ry, 72.0, 22.0, *k, 12.0, false, (132, 132, 132), TextAlign::Left);
        texts.push(TextCommand {
            x: rx + 92.0,
            y: ry,
            w: rw - 114.0,
            h: 22.0,
            text: v.clone(),
            size_px: 12.0,
            bold: false,
            color: if i == 0 { (236, 236, 236) } else { (208, 208, 208) },
            align: TextAlign::Left,
            wrap: false,
            path_ellipsis: *is_path,
        });
    }

    draw_line(pm, rx, 396.0, rx + rw, 396.0, rgb(34, 34, 34), 1.0, scale);
    draw_secondary_btn(pm, st, ControlId::SecondaryAction, rx + rw - 266.0, 408.0, 96.0, 40.0, "完成", scale, texts, hits);
    draw_primary_btn(pm, st, ControlId::PrimaryAction, rx + rw - 158.0, 408.0, 158.0, 40.0, "立即体验 MiaoPic", false, scale, texts, hits);
}

pub fn draw_error(
    pm: &mut Pixmap,
    st: &InstallerState,
    rx: f32,
    rw: f32,
    scale: f32,
    texts: &mut Vec<TextCommand>,
    hits: &mut Vec<HitRect>,
) {
    push_text(texts, rx, 56.0, rw, 30.0, "安装未能完成", 22.0, true, (245, 245, 245), TextAlign::Left);
    fill_rounded_rect(pm, rx, 108.0, rw, 150.0, 10.0, rgba(245, 158, 11, 20), scale);
    stroke_rounded_rect(pm, rx, 108.0, rw, 150.0, 10.0, rgba(245, 158, 11, 90), 1.0, scale);
    texts.push(TextCommand {
        x: rx + 18.0,
        y: 126.0,
        w: rw - 36.0,
        h: 114.0,
        text: st.error_message.clone(),
        size_px: 13.0,
        bold: false,
        color: (251, 191, 36),
        align: TextAlign::Left,
        wrap: true,
        path_ellipsis: false,
    });
    draw_secondary_btn(pm, st, ControlId::SecondaryAction, rx + rw - 240.0, 408.0, 106.0, 40.0, "关闭", scale, texts, hits);
    draw_primary_btn(pm, st, ControlId::PrimaryAction, rx + rw - 122.0, 408.0, 122.0, 40.0, "返回重试", false, scale, texts, hits);
}

pub fn draw_uninstall_confirm(
    pm: &mut Pixmap,
    st: &InstallerState,
    rx: f32,
    rw: f32,
    scale: f32,
    texts: &mut Vec<TextCommand>,
    hits: &mut Vec<HitRect>,
) {
    push_text(texts, rx, 54.0, rw, 30.0, "卸载 MiaoPic", 22.0, true, (245, 245, 245), TextAlign::Left);
    push_text(texts, rx, 88.0, rw, 20.0, "将从您的电脑中移除 MiaoPic 桌面客户端与系统快捷方式", 12.5, false, (142, 142, 142), TextAlign::Left);

    fill_rounded_rect(pm, rx, 132.0, rw, 124.0, 10.0, rgb(24, 24, 24), scale);
    stroke_rounded_rect(pm, rx, 132.0, rw, 124.0, 10.0, rgb(44, 44, 44), 1.0, scale);
    push_text(texts, rx + 18.0, 148.0, rw - 36.0, 20.0, "将移除的程序目录", 12.0, true, (205, 205, 205), TextAlign::Left);
    texts.push(TextCommand {
        x: rx + 18.0,
        y: 172.0,
        w: rw - 36.0,
        h: 22.0,
        text: st.install_dir.to_string_lossy().to_string(),
        size_px: 12.0,
        bold: false,
        color: (165, 165, 165),
        align: TextAlign::Left,
        wrap: false,
        path_ellipsis: true,
    });
    texts.push(TextCommand {
        x: rx + 18.0,
        y: 204.0,
        w: rw - 36.0,
        h: 40.0,
        text: "数据保护承诺：本操作绝不会删除您的素材库、图片原图、标签数据库或自由白板文件。".into(),
        size_px: 12.0,
        bold: false,
        color: (110, 231, 183),
        align: TextAlign::Left,
        wrap: true,
        path_ellipsis: false,
    });

    draw_line(pm, rx, 396.0, rx + rw, 396.0, rgb(34, 34, 34), 1.0, scale);
    draw_secondary_btn(pm, st, ControlId::SecondaryAction, rx + rw - 252.0, 408.0, 108.0, 40.0, "取消", scale, texts, hits);
    draw_primary_btn(pm, st, ControlId::PrimaryAction, rx + rw - 132.0, 408.0, 132.0, 40.0, "确认卸载", true, scale, texts, hits);
}

pub fn draw_uninstalling(
    pm: &mut Pixmap,
    st: &InstallerState,
    rx: f32,
    rw: f32,
    scale: f32,
    texts: &mut Vec<TextCommand>,
) {
    push_text(texts, rx, 54.0, rw, 30.0, "正在卸载 MiaoPic...", 22.0, true, (245, 245, 245), TextAlign::Left);
    fill_rounded_rect(pm, rx, 104.0, rw, 10.0, 5.0, rgb(34, 34, 34), scale);
    let fill_w = (rw * st.display_progress.clamp(0.1, 1.0)).max(16.0);
    fill_rounded_gradient_h(pm, rx, 104.0, fill_w, 10.0, 5.0, rgb(220, 38, 38), rgb(248, 113, 113), scale);
    push_text(texts, rx, 126.0, rw, 22.0, st.current_file.clone(), 12.5, false, (150, 150, 150), TextAlign::Left);
}

pub fn draw_uninstalled(
    pm: &mut Pixmap,
    st: &InstallerState,
    rx: f32,
    rw: f32,
    scale: f32,
    texts: &mut Vec<TextCommand>,
    hits: &mut Vec<HitRect>,
) {
    fill_circle(pm, rx + 24.0, 78.0, 20.0, rgb(16, 185, 129), scale);
    draw_checkmark(pm, rx + 24.0, 78.0, 18.0, rgb(14, 14, 14), 2.8, scale);
    push_text(texts, rx + 58.0, 58.0, rw - 58.0, 28.0, "MiaoPic 已卸载", 22.0, true, (245, 245, 245), TextAlign::Left);
    push_text(texts, rx + 58.0, 88.0, rw - 58.0, 20.0, "程序文件与快捷方式已移除，您的本地素材库均完整保留", 12.5, false, (142, 142, 142), TextAlign::Left);
    draw_primary_btn(pm, st, ControlId::PrimaryAction, rx + rw - 132.0, 408.0, 132.0, 40.0, "完成并退出", false, scale, texts, hits);
}
