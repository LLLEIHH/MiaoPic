//! 安装与卸载界面的状态机与特性轮播数据。

use std::path::PathBuf;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const WINDOW_W: u32 = 740;
pub const WINDOW_H: u32 = 476;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Welcome,
    Installing,
    Complete,
    Error,
    UninstallConfirm,
    Uninstalling,
    Uninstalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallStep {
    Verify,
    Extract,
    Shortcuts,
    Register,
}

impl InstallStep {
    pub fn index(self) -> usize {
        match self {
            Self::Verify => 0,
            Self::Extract => 1,
            Self::Shortcuts => 2,
            Self::Register => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Verify => "校验安装包完整性",
            Self::Extract => "释放 Qt 6 界面、Rust 核心与字体资源",
            Self::Shortcuts => "创建桌面与开始菜单入口",
            Self::Register => "注册系统应用与卸载组件",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlId {
    Close,
    Minimize,
    BrowseDir,
    ToggleDesktop,
    ToggleStartMenu,
    PrimaryAction,
    SecondaryAction,
}

#[derive(Debug, Clone, Copy)]
pub struct FeatureSlide {
    pub badge: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
}

pub const FEATURE_SLIDES: &[FeatureSlide] = &[
    FeatureSlide {
        badge: "RUST 引擎",
        title: "十万级 60fps 确定性瀑布流",
        desc: "20 字节/项紧凑几何骨架 + 流式协议直出，拖拽滚动零漂移",
    },
    FeatureSlide {
        badge: "OMNI-BAR",
        title: "指令胶囊与 CIELAB 色彩直查",
        desc: "支持 W/H/R/F/T/*/C/D 组合检索、jieba 中文分词与智能文件夹",
    },
    FeatureSlide {
        badge: "自由白板",
        title: "Frame 小画板与 0ms 大图预览",
        desc: "PureRef 规格化排布、光标缩放、位图复制与 .mboard 打包导出",
    },
    FeatureSlide {
        badge: "QT 6 RHI",
        title: "硬件加速渲染与思源可变字体",
        desc: "Direct3D 11 原生渲染管线 + FreeType 无彩边渲染，多屏异构 DPI 清晰锐利",
    },
];

pub struct InstallerState {
    pub page: Page,
    pub install_dir: PathBuf,
    pub create_desktop: bool,
    pub create_start_menu: bool,
    pub free_space_bytes: Option<u64>,
    pub required_bytes: u64,
    pub target_progress: f32,
    pub display_progress: f32,
    pub step: InstallStep,
    pub current_file: String,
    pub extracted_bytes: u64,
    pub total_bytes: u64,
    pub extracted_files: u32,
    pub total_files: u32,
    pub error_message: String,
    pub anim_t: f32,
    pub hover: Option<ControlId>,
    pub pressed: Option<ControlId>,
}

impl InstallerState {
    pub fn new_install(install_dir: PathBuf, free_space_bytes: Option<u64>, required_bytes: u64) -> Self {
        Self {
            page: Page::Welcome,
            install_dir,
            create_desktop: true,
            create_start_menu: true,
            free_space_bytes,
            required_bytes,
            target_progress: 0.0,
            display_progress: 0.0,
            step: InstallStep::Verify,
            current_file: "准备开始安装...".into(),
            extracted_bytes: 0,
            total_bytes: required_bytes,
            extracted_files: 0,
            total_files: 0,
            error_message: String::new(),
            anim_t: 0.0,
            hover: None,
            pressed: None,
        }
    }

    pub fn new_uninstall(install_dir: PathBuf) -> Self {
        let mut s = Self::new_install(install_dir, None, 0);
        s.page = Page::UninstallConfirm;
        s.current_file = "等待确认卸载...".into();
        s
    }

    /// 60fps 帧推进：平滑插值进度条并推进流光与特性轮播时间。
    pub fn tick(&mut self, dt: f32) {
        self.anim_t += dt;
        let diff = self.target_progress - self.display_progress;
        if diff.abs() < 0.001 {
            self.display_progress = self.target_progress;
        } else {
            self.display_progress += diff * (dt * 10.0).min(0.35);
        }
    }

    /// 仅在安装/卸载动态进度页面启用 60fps 定时器，静态页面完全按事件重绘以实现零 CPU 空刷。
    pub fn needs_animation_timer(&self) -> bool {
        matches!(self.page, Page::Installing | Page::Uninstalling)
    }

    pub fn current_slide(&self) -> &'static FeatureSlide {
        let idx = ((self.anim_t / 3.2) as usize) % FEATURE_SLIDES.len();
        &FEATURE_SLIDES[idx]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animation_timer_disabled_on_static_pages() {
        let mut st = InstallerState::new_install(PathBuf::from(r"C:\Temp\MiaoPic"), None, 1024);
        for static_page in [
            Page::Welcome,
            Page::Complete,
            Page::Error,
            Page::UninstallConfirm,
            Page::Uninstalled,
        ] {
            st.page = static_page;
            assert!(!st.needs_animation_timer(), "静态页 {static_page:?} 不应空刷 60fps 定时器");
        }
        for active_page in [Page::Installing, Page::Uninstalling] {
            st.page = active_page;
            assert!(st.needs_animation_timer(), "动态页 {active_page:?} 应启用 60fps 定时器");
        }
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
