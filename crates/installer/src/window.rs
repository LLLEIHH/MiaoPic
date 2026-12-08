//! Win32 无边框 DWM 圆角阴影窗口 + 60fps 动效定时器 + 后台安装/卸载线程调度。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use tiny_skia::Pixmap;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, KillTimer, LoadCursorW, LoadIconW, PostQuitMessage,
    RegisterClassW, SendMessageW, SetCursor, SetTimer, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HTCAPTION, ICON_BIG, ICON_SMALL,
    IDC_ARROW, IDC_HAND, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_MINIMIZE, SW_SHOW, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCLBUTTONDOWN,
    WM_PAINT, WM_SETCURSOR, WM_SETICON, WM_TIMER, WNDCLASSW, WS_MINIMIZEBOX, WS_POPUP, WS_VISIBLE,
};

use crate::archive::ArchiveTrailer;
use crate::draw_ui::{render_frame, HitRect};
use crate::state::{ControlId, InstallStep, InstallerState, Page, WINDOW_H, WINDOW_W};
use crate::text_gdi::DibCanvas;
use crate::win_sys::{
    free_space_bytes, is_process_elevated, launch_installed_app, pick_install_folder,
    probe_dir_writable, relaunch_elevated, schedule_cleanup_dir, to_wide_null,
};
use crate::worker::{spawn_install_worker, spawn_uninstall_worker, WorkerEvent};

const ANIM_TIMER_ID: usize = 1;

struct WindowApp {
    state: InstallerState,
    scale: f32,
    pixmap: Pixmap,
    canvas: DibCanvas,
    hits: Vec<HitRect>,
    last_tick: Instant,
    timer_running: bool,
    exe_path: PathBuf,
    trailer: Option<ArchiveTrailer>,
    rx: Option<Receiver<WorkerEvent>>,
    worker_handle: Option<JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    destroyed: bool,
    schedule_cleanup_on_exit: Option<PathBuf>,
}

impl WindowApp {
    fn sync_animation_timer(&mut self, hwnd: HWND) {
        let want = !self.destroyed && (self.rx.is_some() || self.state.needs_animation_timer());
        if want && !self.timer_running {
            self.last_tick = Instant::now();
            unsafe {
                SetTimer(hwnd, ANIM_TIMER_ID, 16, None);
            }
            self.timer_running = true;
        } else if !want && self.timer_running {
            unsafe {
                KillTimer(hwnd, ANIM_TIMER_ID);
            }
            self.timer_running = false;
        }
    }

    fn join_worker(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.rx = None;
        if let Some(h) = self.worker_handle.take() {
            let _ = h.join();
        }
    }

    fn destroy_window_safely(&mut self, hwnd: HWND) {
        if self.destroyed {
            return;
        }
        self.destroyed = true;
        self.cancel.store(true, Ordering::Relaxed);
        unsafe {
            DestroyWindow(hwnd);
        }
    }

    fn redraw(&mut self) {
        let frame = render_frame(&mut self.pixmap, &self.state, self.scale);
        self.canvas.compose(&self.pixmap, &frame.texts, self.scale);
        self.hits = frame.hits;
    }

    fn hit_at(&self, px_phys: i32, py_phys: i32) -> Option<ControlId> {
        let lx = px_phys as f32 / self.scale;
        let ly = py_phys as f32 / self.scale;
        self.hits.iter().rev().find(|h| h.contains(lx, ly)).map(|h| h.id)
    }

    fn start_install(&mut self, hwnd: HWND) {
        let Some(trailer) = self.trailer else {
            self.state.error_message = "当前安装程序缺少内置安装包数据，请重新获取完整安装包。".into();
            self.state.page = Page::Error;
            return;
        };

        // 预检目录写权限：若用户选择了 C:\Program Files 等受保护路径且尚未提权，按需自动触发 UAC
        if let Err(err) = probe_dir_writable(&self.state.install_dir) {
            if err.kind() == std::io::ErrorKind::PermissionDenied && !is_process_elevated() {
                let clean_dir = self
                    .state
                    .install_dir
                    .to_string_lossy()
                    .replace('"', "")
                    .trim_end_matches('\\')
                    .to_string();
                let args = format!(
                    "--autoinstall --dir \"{clean_dir}\" --desktop {} --startmenu {}",
                    if self.state.create_desktop { 1 } else { 0 },
                    if self.state.create_start_menu { 1 } else { 0 }
                );
                match relaunch_elevated(hwnd as isize, &self.exe_path, &args) {
                    Ok(()) => {
                        self.destroy_window_safely(hwnd);
                        return;
                    }
                    Err(msg) => {
                        self.state.error_message = msg;
                        self.state.page = Page::Error;
                        return;
                    }
                }
            }
        }

        self.join_worker();
        self.state.page = Page::Installing;
        self.state.step = InstallStep::Verify;
        self.state.target_progress = 0.02;
        self.state.display_progress = 0.02;
        self.state.extracted_bytes = 0;
        self.state.total_bytes = trailer.raw_total_bytes;
        self.state.total_files = trailer.file_count;
        self.state.current_file = "正在校验安装包 CRC32 完整性...".into();

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let (rx, handle) = spawn_install_worker(
            self.exe_path.clone(),
            trailer,
            self.state.install_dir.clone(),
            self.state.create_desktop,
            self.state.create_start_menu,
            cancel,
        );
        self.rx = Some(rx);
        self.worker_handle = Some(handle);
        self.sync_animation_timer(hwnd);
    }

    fn start_uninstall(&mut self, hwnd: HWND) {
        if let Err(err) = probe_dir_writable(&self.state.install_dir) {
            if err.kind() == std::io::ErrorKind::PermissionDenied && !is_process_elevated() {
                match relaunch_elevated(hwnd as isize, &self.exe_path, "--uninstall --autouninstall") {
                    Ok(()) => {
                        self.destroy_window_safely(hwnd);
                        return;
                    }
                    Err(msg) => {
                        self.state.error_message = msg;
                        self.state.page = Page::Error;
                        return;
                    }
                }
            }
        }
        self.join_worker();
        self.state.page = Page::Uninstalling;
        self.state.target_progress = 0.25;
        self.state.display_progress = 0.15;
        self.state.current_file = "正在移除桌面与开始菜单快捷方式...".into();
        let dir = self.state.install_dir.clone();
        self.schedule_cleanup_on_exit = Some(dir.clone());
        let (rx, handle) = spawn_uninstall_worker(dir);
        self.rx = Some(rx);
        self.worker_handle = Some(handle);
        self.sync_animation_timer(hwnd);
    }

    fn poll_worker(&mut self, hwnd: HWND) {
        let mut finished = false;
        if let Some(rx) = &self.rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    WorkerEvent::Step(step, prog, msg) => {
                        self.state.step = step;
                        self.state.target_progress = prog;
                        self.state.current_file = msg;
                    }
                    WorkerEvent::Progress {
                        progress,
                        extracted_bytes,
                        total_bytes,
                        extracted_files,
                        total_files,
                        current_file,
                    } => {
                        self.state.step = InstallStep::Extract;
                        self.state.target_progress = progress;
                        self.state.extracted_bytes = extracted_bytes;
                        self.state.total_bytes = total_bytes;
                        self.state.extracted_files = extracted_files;
                        self.state.total_files = total_files;
                        self.state.current_file = current_file;
                    }
                    WorkerEvent::DoneInstall => {
                        self.state.target_progress = 1.0;
                        self.state.display_progress = 1.0;
                        self.state.page = Page::Complete;
                        finished = true;
                    }
                    WorkerEvent::DoneUninstall => {
                        self.state.target_progress = 1.0;
                        self.state.display_progress = 1.0;
                        self.state.page = Page::Uninstalled;
                        finished = true;
                    }
                    WorkerEvent::Failed(msg) => {
                        self.state.error_message = msg;
                        self.state.page = Page::Error;
                        finished = true;
                    }
                }
            }
        }
        if finished {
            self.rx = None;
            if let Some(h) = self.worker_handle.take() {
                let _ = h.join();
            }
            self.sync_animation_timer(hwnd);
        }
    }

    fn on_click(&mut self, hwnd: HWND, id: ControlId) {
        match id {
            ControlId::Minimize => unsafe {
                ShowWindow(hwnd, SW_MINIMIZE);
            },
            ControlId::Close => {
                self.destroy_window_safely(hwnd);
            }
            ControlId::BrowseDir => {
                if let Some(dir) = pick_install_folder(hwnd as isize) {
                    self.state.free_space_bytes = free_space_bytes(&dir);
                    self.state.install_dir = dir;
                }
            }
            ControlId::ToggleDesktop => self.state.create_desktop = !self.state.create_desktop,
            ControlId::ToggleStartMenu => self.state.create_start_menu = !self.state.create_start_menu,
            ControlId::PrimaryAction => match self.state.page {
                Page::Welcome => self.start_install(hwnd),
                Page::Complete => {
                    let _ = launch_installed_app(&self.state.install_dir);
                    self.destroy_window_safely(hwnd);
                }
                Page::Error => self.state.page = Page::Welcome,
                Page::UninstallConfirm => self.start_uninstall(hwnd),
                Page::Uninstalled => self.destroy_window_safely(hwnd),
                _ => {}
            },
            ControlId::SecondaryAction => match self.state.page {
                Page::Complete | Page::Error | Page::UninstallConfirm => {
                    self.destroy_window_safely(hwnd);
                }
                _ => {}
            },
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowApp;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *ptr;

    match msg {
        WM_ERASEBKGND => 1,
        WM_TIMER => {
            if app.destroyed {
                return 0;
            }
            let now = Instant::now();
            let dt = (now - app.last_tick).as_secs_f32().clamp(0.001, 0.1);
            app.last_tick = now;
            app.poll_worker(hwnd);
            if app.state.needs_animation_timer() {
                app.state.tick(dt);
            } else {
                app.sync_animation_timer(hwnd);
            }
            app.redraw();
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            app.canvas.present(hdc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let next = app.hit_at(x, y);
            if next != app.state.hover {
                app.state.hover = next;
                app.redraw();
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_SETCURSOR => {
            let cursor_id = if app.state.hover.is_some() { IDC_HAND } else { IDC_ARROW };
            SetCursor(LoadCursorW(std::ptr::null_mut(), cursor_id));
            1
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if let Some(id) = app.hit_at(x, y) {
                app.state.pressed = Some(id);
                app.redraw();
                InvalidateRect(hwnd, std::ptr::null(), 0);
            } else {
                let lx = x as f32 / app.scale;
                let ly = y as f32 / app.scale;
                if ly < 52.0 || lx < 248.0 {
                    ReleaseCapture();
                    SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let was = app.state.pressed.take();
            if let Some(id) = was {
                if app.hit_at(x, y) == Some(id) {
                    app.on_click(hwnd, id);
                }
            }
            if !app.destroyed {
                app.redraw();
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_CLOSE => {
            app.destroy_window_safely(hwnd);
            0
        }
        WM_DESTROY => {
            app.destroyed = true;
            app.sync_animation_timer(hwnd);
            // 等待后台解压/卸载线程完全退出，防止进程退出强杀写盘中的文件或遗留半截状态
            app.join_worker();
            if let Some(dir) = app.schedule_cleanup_on_exit.take() {
                schedule_cleanup_dir(&dir);
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 启动自绘无边框安装/卸载 GUI 窗口。
pub fn run_gui(
    state: InstallerState,
    exe_path: PathBuf,
    trailer: Option<ArchiveTrailer>,
    auto_start: bool,
) -> Result<(), String> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let dpi = GetDpiForSystem().max(96);
        let scale = dpi as f32 / 96.0;
        let phys_w = (WINDOW_W as f32 * scale).round() as u32;
        let phys_h = (WINDOW_H as f32 * scale).round() as u32;

        let pixmap = Pixmap::new(phys_w, phys_h).ok_or("创建绘图缓冲区失败")?;
        let canvas = DibCanvas::new(phys_w, phys_h)?;

        let mut app = Box::new(WindowApp {
            state,
            scale,
            pixmap,
            canvas,
            hits: Vec::new(),
            last_tick: Instant::now(),
            timer_running: false,
            exe_path,
            trailer,
            rx: None,
            worker_handle: None,
            cancel: Arc::new(AtomicBool::new(false)),
            destroyed: false,
            schedule_cleanup_on_exit: None,
        });
        app.redraw();

        let hinst = GetModuleHandleW(std::ptr::null());
        let class_name = to_wide_null("MiaoPicCustomInstallerClass");
        let title = to_wide_null("MiaoPic 安装程序");
        let icon = LoadIconW(hinst, std::ptr::without_provenance::<u16>(1));

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: icon,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let scr_w = GetSystemMetrics(SM_CXSCREEN);
        let scr_h = GetSystemMetrics(SM_CYSCREEN);
        let pos_x = ((scr_w - phys_w as i32) / 2).max(0);
        let pos_y = ((scr_h - phys_h as i32) / 2).max(0);

        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_MINIMIZEBOX | WS_VISIBLE,
            pos_x,
            pos_y,
            phys_w as i32,
            phys_h as i32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err("创建安装窗口失败".into());
        }

        // 启用 Win11 原生圆角、暗黑沉浸式与 DWM 阴影
        let corner = DWMWCP_ROUND;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );
        let dark: i32 = 1;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &dark as *const _ as *const _,
            std::mem::size_of_val(&dark) as u32,
        );
        let margins = MARGINS {
            cxLeftWidth: 1,
            cxRightWidth: 1,
            cyTopHeight: 1,
            cyBottomHeight: 1,
        };
        DwmExtendFrameIntoClientArea(hwnd, &margins);
        if !icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, icon as LPARAM);
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, icon as LPARAM);
        }

        let app_ptr = Box::into_raw(app);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        if auto_start {
            let app_ref = &mut *app_ptr;
            match app_ref.state.page {
                Page::Welcome => app_ref.start_install(hwnd),
                Page::UninstallConfirm => app_ref.start_uninstall(hwnd),
                _ => {}
            }
            if !app_ref.destroyed {
                app_ref.redraw();
            }
        }
        if !(&*app_ptr).destroyed {
            ShowWindow(hwnd, SW_SHOW);
            (&mut *app_ptr).sync_animation_timer(hwnd);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let mut owned = Box::from_raw(app_ptr);
        owned.join_worker();
    }
    Ok(())
}
