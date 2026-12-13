//! 安装进度页、完成页、错误页与卸载向导页面绘制（基于 `UiCtx`）。

use crate::draw_primitives::{rgb, rgba, UiCtx};
use crate::state::{format_bytes, ControlId, InstallStep, FEATURE_SLIDES};
use crate::text_gdi::TextAlign;

pub fn draw_installing(ui: &mut UiCtx<'_>, rx: f32, rw: f32) {
    let st = ui.st;
    let prog = st.display_progress.clamp(0.0, 1.0);
    let pct = (prog * 100.0).round() as u32;
    let anim_t = st.anim_t;
    let cur_idx = st.step.index();
    let cur_file = st.current_file.replace('/', "\\");
    let bytes_text = if st.total_bytes > 0 {
        format!("{} / {}", format_bytes(st.extracted_bytes), format_bytes(st.total_bytes))
    } else {
        String::new()
    };
    let slide = st.current_slide();
    let slide_idx = ((anim_t / 3.2) as usize) % FEATURE_SLIDES.len();

    ui.text([rx, 50.0, rw - 90.0, 30.0], "正在安装 MiaoPic", 22.0, true, (245, 245, 245), TextAlign::Left);
    ui.text([rx + rw - 90.0, 46.0, 90.0, 34.0], format!("{pct}%"), 26.0, true, (96, 165, 250), TextAlign::Right);

    let (bar_y, bar_h) = (94.0, 10.0);
    ui.fill_rect([rx, bar_y, rw, bar_h], 5.0, rgb(34, 34, 34));
    let fill_w = (rw * prog).max(12.0);
    ui.grad_rect([rx, bar_y, fill_w, bar_h], 5.0, rgb(37, 99, 235), rgb(96, 165, 250));
    let sweep = ((anim_t * 0.65) % 1.0) * (fill_w + 90.0) - 45.0;
    let (beam_x, beam_end) = (sweep.max(0.0), (sweep + 84.0).min(fill_w));
    if beam_end - beam_x > 10.0 {
        ui.shimmer([rx + beam_x, bar_y, beam_end - beam_x, bar_h], 5.0, 125);
    }

    ui.text([rx, 112.0, rw - 148.0, 18.0], cur_file, 11.5, false, (142, 142, 142), TextAlign::Left).path_ellipsis = true;
    ui.text([rx + rw - 142.0, 112.0, 142.0, 18.0], bytes_text, 11.5, false, (165, 165, 165), TextAlign::Right);

    let steps = [InstallStep::Verify, InstallStep::Extract, InstallStep::Shortcuts, InstallStep::Register];
    let list_y = 148.0;
    for i in 0..(steps.len() - 1) {
        let col = if i < cur_idx { rgba(16, 185, 129, 130) } else { rgb(46, 46, 46) };
        ui.line(
            (rx + 10.0, list_y + (i as f32) * 34.0 + 18.0),
            (rx + 10.0, list_y + ((i + 1) as f32) * 34.0 + 2.0),
            col,
            1.4,
        );
    }
    for (i, step) in steps.iter().enumerate() {
        let sy = list_y + (i as f32) * 34.0;
        let (cx, cy) = (rx + 10.0, sy + 10.0);
        let (size, bold, col) = if i < cur_idx {
            ui.circle(cx, cy, 8.5, rgba(16, 185, 129, 36));
            ui.circle(cx, cy, 7.0, rgb(16, 185, 129));
            ui.checkmark(cx, cy, 8.0, rgb(14, 14, 14), 1.8);
            (12.5, false, (162, 162, 162))
        } else if i == cur_idx {
            let pulse_r = 10.0 + ((anim_t * 4.0).sin() * 0.5 + 0.5) * 2.5;
            ui.circle(cx, cy, pulse_r, rgba(59, 130, 246, 48));
            ui.circle(cx, cy, 5.5, rgb(59, 130, 246));
            (13.0, true, (242, 242, 242))
        } else {
            ui.stroke_circle(cx, cy, 6.0, rgb(66, 66, 66), 1.4);
            (12.5, false, (102, 102, 102))
        };
        ui.text([rx + 28.0, sy, rw - 28.0, 20.0], step.label(), size, bold, col, TextAlign::Left);
    }

    let card_y = 304.0;
    ui.card([rx, card_y, rw, 124.0], 11.0, rgb(24, 24, 24), rgb(42, 42, 42));
    ui.fill_rect([rx + 18.0, card_y + 18.0, 74.0, 20.0], 10.0, rgba(59, 130, 246, 36));
    ui.text([rx + 18.0, card_y + 18.0, 74.0, 20.0], slide.badge, 10.5, true, (96, 165, 250), TextAlign::Center);
    ui.text([rx + 18.0, card_y + 46.0, rw - 36.0, 24.0], slide.title, 15.0, true, (242, 242, 242), TextAlign::Left);
    ui.text([rx + 18.0, card_y + 74.0, rw - 36.0, 36.0], slide.desc, 12.0, false, (148, 148, 148), TextAlign::Left).wrap = true;

    for i in 0..FEATURE_SLIDES.len() {
        let dx = rx + rw - 18.0 - ((FEATURE_SLIDES.len() - 1 - i) as f32) * 14.0;
        let (r, col) = if i == slide_idx { (3.5, rgb(59, 130, 246)) } else { (2.5, rgb(58, 58, 58)) };
        ui.circle(dx, card_y + 28.0, r, col);
    }
}

pub fn draw_complete(ui: &mut UiCtx<'_>, rx: f32, rw: f32) {
    ui.glow(rx + 26.0, 80.0, 44.0, rgba(16, 185, 129, 55));
    ui.circle(rx + 26.0, 80.0, 22.0, rgb(16, 185, 129));
    ui.checkmark(rx + 26.0, 80.0, 20.0, rgb(14, 14, 14), 3.0);

    ui.text([rx + 62.0, 56.0, rw - 62.0, 28.0], "MiaoPic 已准备就绪", 22.0, true, (245, 245, 245), TextAlign::Left);
    ui.text(
        [rx + 62.0, 88.0, rw - 62.0, 20.0],
        "Qt 6 界面、Rust 核心引擎与可变字体均已部署完成，随时开启整理之旅",
        12.5,
        false,
        (142, 142, 142),
        TextAlign::Left,
    );

    let cy = 136.0;
    ui.card([rx, cy, rw, 152.0], 11.0, rgb(24, 24, 24), rgb(42, 42, 42));
    let shortcut_desc = match (ui.st.create_desktop, ui.st.create_start_menu) {
        (true, true) => "已创建桌面快捷方式与开始菜单入口",
        (true, false) => "已创建桌面快捷方式",
        (false, true) => "已创建开始菜单入口",
        (false, false) => "未创建快捷方式（可从安装目录直接启动）",
    };
    let rows = [
        ("安装位置", ui.st.install_dir.to_string_lossy().into_owned(), true),
        ("核心组件", "Qt 6 Quick RHI · Rust 核心引擎 · 自由白板".into(), false),
        ("快捷方式", shortcut_desc.into(), false),
        ("数据安全", "您的素材库与缓存保存在独立目录，升级与卸载均不受影响".into(), false),
    ];
    for (i, (k, v, is_path)) in rows.into_iter().enumerate() {
        let ry = cy + 16.0 + (i as f32) * 32.0;
        let col = if i == 0 { (236, 236, 236) } else { (208, 208, 208) };
        ui.text([rx + 18.0, ry, 72.0, 22.0], k, 12.0, false, (132, 132, 132), TextAlign::Left);
        ui.text([rx + 92.0, ry, rw - 114.0, 22.0], v, 12.0, false, col, TextAlign::Left).path_ellipsis = is_path;
    }

    ui.line((rx, 396.0), (rx + rw, 396.0), rgb(34, 34, 34), 1.0);
    ui.secondary_btn(ControlId::SecondaryAction, [rx + rw - 266.0, 408.0, 96.0, 40.0], "完成");
    ui.primary_btn(ControlId::PrimaryAction, [rx + rw - 158.0, 408.0, 158.0, 40.0], "立即体验 MiaoPic", false);
}

pub fn draw_error(ui: &mut UiCtx<'_>, rx: f32, rw: f32) {
    let err_msg = ui.st.error_message.clone();
    let title = if ui.st.is_uninstall { "卸载未能完成" } else { "安装未能完成" };
    ui.text([rx, 56.0, rw, 30.0], title, 22.0, true, (245, 245, 245), TextAlign::Left);
    ui.card([rx, 108.0, rw, 150.0], 10.0, rgba(245, 158, 11, 20), rgba(245, 158, 11, 90));
    ui.text([rx + 18.0, 126.0, rw - 36.0, 114.0], err_msg, 13.0, false, (251, 191, 36), TextAlign::Left).wrap = true;
    ui.secondary_btn(ControlId::SecondaryAction, [rx + rw - 240.0, 408.0, 106.0, 40.0], "关闭");
    ui.primary_btn(ControlId::PrimaryAction, [rx + rw - 122.0, 408.0, 122.0, 40.0], "返回重试", false);
}

pub fn draw_uninstall_confirm(ui: &mut UiCtx<'_>, rx: f32, rw: f32) {
    let dir_str = ui.st.install_dir.to_string_lossy().into_owned();
    ui.text([rx, 54.0, rw, 30.0], "卸载 MiaoPic", 22.0, true, (245, 245, 245), TextAlign::Left);
    ui.text([rx, 88.0, rw, 20.0], "将从您的电脑中移除 MiaoPic 桌面客户端与系统快捷方式", 12.5, false, (142, 142, 142), TextAlign::Left);

    ui.card([rx, 132.0, rw, 124.0], 10.0, rgb(24, 24, 24), rgb(44, 44, 44));
    ui.text([rx + 18.0, 148.0, rw - 36.0, 20.0], "将移除的程序目录", 12.0, true, (205, 205, 205), TextAlign::Left);
    ui.text([rx + 18.0, 172.0, rw - 36.0, 22.0], dir_str, 12.0, false, (165, 165, 165), TextAlign::Left).path_ellipsis = true;
    ui.text(
        [rx + 18.0, 204.0, rw - 36.0, 40.0],
        "数据保护承诺：本操作绝不会删除您的素材库、图片原图、标签数据库或自由白板文件。",
        12.0,
        false,
        (110, 231, 183),
        TextAlign::Left,
    )
    .wrap = true;

    ui.line((rx, 396.0), (rx + rw, 396.0), rgb(34, 34, 34), 1.0);
    ui.secondary_btn(ControlId::SecondaryAction, [rx + rw - 252.0, 408.0, 108.0, 40.0], "取消");
    ui.primary_btn(ControlId::PrimaryAction, [rx + rw - 132.0, 408.0, 132.0, 40.0], "确认卸载", true);
}

pub fn draw_uninstalling(ui: &mut UiCtx<'_>, rx: f32, rw: f32) {
    let fill_w = (rw * ui.st.display_progress.clamp(0.1, 1.0)).max(16.0);
    let msg = ui.st.current_file.clone();
    ui.text([rx, 54.0, rw, 30.0], "正在卸载 MiaoPic...", 22.0, true, (245, 245, 245), TextAlign::Left);
    ui.fill_rect([rx, 104.0, rw, 10.0], 5.0, rgb(34, 34, 34));
    ui.grad_rect([rx, 104.0, fill_w, 10.0], 5.0, rgb(220, 38, 38), rgb(248, 113, 113));
    ui.text([rx, 126.0, rw, 22.0], msg, 12.5, false, (150, 150, 150), TextAlign::Left);
}

pub fn draw_uninstalled(ui: &mut UiCtx<'_>, rx: f32, rw: f32) {
    ui.circle(rx + 24.0, 78.0, 20.0, rgb(16, 185, 129));
    ui.checkmark(rx + 24.0, 78.0, 18.0, rgb(14, 14, 14), 2.8);
    ui.text([rx + 58.0, 58.0, rw - 58.0, 28.0], "MiaoPic 已卸载", 22.0, true, (245, 245, 245), TextAlign::Left);
    ui.text([rx + 58.0, 88.0, rw - 58.0, 20.0], "程序文件与快捷方式已移除，您的本地素材库均完整保留", 12.5, false, (142, 142, 142), TextAlign::Left);
    ui.primary_btn(ControlId::PrimaryAction, [rx + rw - 132.0, 408.0, 132.0, 40.0], "完成并退出", false);
}
