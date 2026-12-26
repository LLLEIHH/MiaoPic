//! MiaoPic 自绘无边框高定暗黑安装界面（740×476 逻辑坐标系，零饱和度纯中性灰 + 电光蓝）。

use tiny_skia::Pixmap;

use crate::draw_logo::draw_brand_logo;
use crate::draw_pages::{
    draw_complete, draw_error, draw_installing, draw_uninstall_confirm, draw_uninstalled,
    draw_uninstalling,
};
pub use crate::draw_primitives::HitRect;
use crate::draw_primitives::{rgb, rgba, UiCtx};
use crate::state::{format_bytes, ControlId, InstallerState, Page, APP_VERSION, WINDOW_H, WINDOW_W};
use crate::text_gdi::{TextAlign, TextCommand};

pub struct FrameOutput {
    pub texts: Vec<TextCommand>,
    pub hits: Vec<HitRect>,
}

const RAIL_W: f32 = 248.0;

/// 绘制整帧安装界面，返回文本叠加指令与可点击热区。
pub fn render_frame(pm: &mut Pixmap, st: &InstallerState, scale: f32) -> FrameOutput {
    let (w, h) = (WINDOW_W as f32, WINDOW_H as f32);
    let mut ui = UiCtx::new(pm, st, scale);

    // 1. 纯中性灰主画布与左侧品牌展示栏
    ui.pm.fill(rgb(18, 18, 18));
    ui.fill_rect([0.0, 0.0, RAIL_W, h], 0.0, rgb(22, 22, 22));

    let pulse = (st.anim_t * 2.2).sin() * 0.5 + 0.5;
    let glow_col = match st.page {
        Page::Complete => rgba(16, 185, 129, (34.0 + 10.0 * pulse) as u8),
        Page::Error | Page::UninstallConfirm | Page::Uninstalling => rgba(245, 158, 11, 34),
        _ => rgba(59, 130, 246, (28.0 + 14.0 * pulse) as u8),
    };
    ui.glow(RAIL_W * 0.5, 148.0, 150.0, glow_col);
    ui.glow(w - 120.0, 70.0, 180.0, rgba(59, 130, 246, 14));
    ui.line((RAIL_W, 0.0), (RAIL_W, h), rgb(38, 38, 38), 1.0);

    // 左侧栏内容：版本徽章 + 猫耳光圈 Logo + 品牌宣言 + 三大卖点
    ui.card([24.0, 22.0, 108.0, 22.0], 11.0, rgb(32, 32, 32), rgb(48, 48, 48));
    ui.text([24.0, 22.0, 108.0, 22.0], format!("v{APP_VERSION} · Win64"), 11.0, false, (165, 165, 165), TextAlign::Center);

    draw_brand_logo(ui.pm, (RAIL_W - 94.0) * 0.5, 92.0, 94.0, scale, pulse);
    ui.text([20.0, 198.0, RAIL_W - 40.0, 32.0], "MiaoPic", 25.0, true, (245, 245, 245), TextAlign::Center);
    ui.text([20.0, 232.0, RAIL_W - 40.0, 20.0], "桌面视觉素材与白板工作台", 12.5, false, (138, 138, 138), TextAlign::Center);

    for (i, (k, v)) in [
        ("Rust 引擎", "10 万级 60fps 零漂移画廊"),
        ("Omni-Bar", "指令胶囊与 CIELAB 色彩直查"),
        ("自由白板", "Frame 画板与离线增量同步"),
    ]
    .iter()
    .enumerate()
    {
        let py = 296.0 + (i as f32) * 52.0;
        ui.card([20.0, py, RAIL_W - 40.0, 42.0], 8.0, rgb(28, 28, 28), rgb(42, 42, 42));
        ui.circle(34.0, py + 21.0, 3.2, rgb(59, 130, 246));
        ui.text([45.0, py + 5.0, RAIL_W - 72.0, 16.0], *k, 11.5, true, (226, 226, 226), TextAlign::Left);
        ui.text([45.0, py + 21.0, RAIL_W - 72.0, 16.0], *v, 10.5, false, (132, 132, 132), TextAlign::Left);
    }

    // 2. 顶部自定义窗口控制按钮（最小化 / 关闭）
    draw_window_buttons(&mut ui, w);

    // 3. 右侧主内容区按状态分页绘制
    let (rx, rw) = (RAIL_W + 32.0, w - RAIL_W - 64.0);
    match st.page {
        Page::Welcome => draw_welcome(&mut ui, rx, rw),
        Page::Installing => draw_installing(&mut ui, rx, rw),
        Page::Complete => draw_complete(&mut ui, rx, rw),
        Page::Error => draw_error(&mut ui, rx, rw),
        Page::UninstallConfirm => draw_uninstall_confirm(&mut ui, rx, rw),
        Page::Uninstalling => draw_uninstalling(&mut ui, rx, rw),
        Page::Uninstalled => draw_uninstalled(&mut ui, rx, rw),
    }

    ui.stroke_rect([0.5, 0.5, w - 1.0, h - 1.0], 0.0, rgb(46, 46, 46), 1.0);
    FrameOutput { texts: ui.texts, hits: ui.hits }
}

fn draw_window_buttons(ui: &mut UiCtx<'_>, w: f32) {
    let min_r = [w - 74.0, 12.0, 28.0, 26.0];
    let cls_r = [w - 40.0, 12.0, 28.0, 26.0];

    if ui.st.hover == Some(ControlId::Minimize) {
        ui.fill_rect(min_r, 6.0, rgb(42, 42, 42));
    }
    ui.line((min_r[0] + 9.0, min_r[1] + 13.0), (min_r[0] + 19.0, min_r[1] + 13.0), rgb(180, 180, 180), 1.5);
    ui.push_hit(ControlId::Minimize, min_r);

    // 卸载执行期间屏蔽关闭按钮，防止删完卸载注册表后跳过延迟自清理脚本造成文件残留
    let close_disabled = ui.st.page == Page::Uninstalling;
    let cls_hover = !close_disabled && ui.st.hover == Some(ControlId::Close);
    if cls_hover {
        ui.fill_rect(cls_r, 6.0, rgb(210, 48, 48));
    }
    let xc = if close_disabled {
        rgb(76, 76, 76)
    } else if cls_hover {
        rgb(255, 255, 255)
    } else {
        rgb(180, 180, 180)
    };
    ui.line((cls_r[0] + 9.5, cls_r[1] + 8.5), (cls_r[0] + 18.5, cls_r[1] + 17.5), xc, 1.5);
    ui.line((cls_r[0] + 18.5, cls_r[1] + 8.5), (cls_r[0] + 9.5, cls_r[1] + 17.5), xc, 1.5);

    if !close_disabled {
        ui.push_hit(ControlId::Close, cls_r);
    }
}

fn draw_welcome(ui: &mut UiCtx<'_>, rx: f32, rw: f32) {
    ui.text([rx, 50.0, rw, 30.0], "欢迎安装 MiaoPic", 22.0, true, (245, 245, 245), TextAlign::Left);
    ui.text(
        [rx, 84.0, rw, 20.0],
        "免管理员权限快速部署，不会修改或移动您现有的本地素材库",
        12.5,
        false,
        (140, 140, 140),
        TextAlign::Left,
    );

    // 安装路径卡片
    let cy = 124.0;
    ui.card([rx, cy, rw, 92.0], 10.0, rgb(24, 24, 24), rgb(42, 42, 42));
    ui.text([rx + 16.0, cy + 12.0, 120.0, 18.0], "安装目录", 12.0, true, (205, 205, 205), TextAlign::Left);

    let req = format_bytes(ui.st.required_bytes.max(1024 * 1024));
    let space_str = match ui.st.free_space_bytes {
        Some(free) => format!("约需 {req} · 磁盘可用 {}", format_bytes(free)),
        None => format!("约需 {req}"),
    };
    ui.text([rx + 130.0, cy + 12.0, rw - 146.0, 18.0], space_str, 11.5, false, (132, 132, 132), TextAlign::Right);

    let (box_y, btn_w) = (cy + 40.0, 78.0);
    let box_w = rw - 32.0 - btn_w - 10.0;
    ui.card([rx + 16.0, box_y, box_w, 36.0], 7.0, rgb(16, 16, 16), rgb(48, 48, 48));
    let dir_str = ui.st.install_dir.to_string_lossy().to_string();
    ui.text([rx + 26.0, box_y, box_w - 20.0, 36.0], dir_str, 12.5, false, (224, 224, 224), TextAlign::Left).path_ellipsis = true;
    ui.secondary_btn(ControlId::BrowseDir, [rx + 16.0 + box_w + 10.0, box_y, btn_w, 36.0], "更改...");

    let (desktop, start_menu) = (ui.st.create_desktop, ui.st.create_start_menu);
    ui.checkbox(ControlId::ToggleDesktop, rx + 6.0, 244.0, rw - 12.0, desktop, "创建桌面快捷方式");
    ui.checkbox(ControlId::ToggleStartMenu, rx + 6.0, 282.0, rw - 12.0, start_menu, "创建开始菜单程序入口");

    ui.line((rx, 396.0), (rx + rw, 396.0), rgb(34, 34, 34), 1.0);
    ui.text([rx, 416.0, 230.0, 22.0], "GPL-3.0 开源 · 纯本地零遥测", 11.5, false, (112, 112, 112), TextAlign::Left);
    ui.primary_btn(ControlId::PrimaryAction, [rx + rw - 154.0, 408.0, 154.0, 40.0], "立即安装", false);
}
