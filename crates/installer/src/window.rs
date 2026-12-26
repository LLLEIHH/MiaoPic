//! Win32 无边框 DWM 圆角阴影窗口 + 60fps 动效定时器 + 后台安装/卸载线程调度。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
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
    WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY,
    WM_NCLBUTTONDOWN, WM_PAINT, WM_SETCURSOR, WM_SETICON, WM_TIMER, WNDCLASSW, WS_MINIMIZEBOX,
    WS_POPUP,
};

use crate::archive::{validate_uninstall_dir, ArchiveTrailer};
use crate::draw_ui::{render_frame, HitRect};
use crate::state::{ControlId, InstallStep, InstallerState, Page, WINDOW_H, WINDOW_W};
use crate::text_gdi::DibCanvas;
use crate::win_sys::{
    free_space_bytes, is_process_elevated, launch_installed_app, pick_install_folder,
    probe_dir_writable, relaunch_elevated, schedule_cleanup_dir, to_wide_null,
};
use crate::worker::{spawn_install_worker, spawn_uninstall_worker, WorkerEvent};

const ANIM_TIMER_ID: usize = 1;

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32)
}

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
    worker_started: bool,
    cancelled_by_user: bool,
    schedule_cleanup_on_exit: Option<PathBuf>,
}

pub(crate) fn should_exit_nonzero(
    page: Page,
    worker_started: bool,
    cancelled_by_user: bool,
) -> bool {
    cancelled_by_user
        || page == Page::Error
        || (worker_started && !matches!(page, Page::Complete | Page::Uninstalled))
}

impl WindowApp {
    fn sync_animation_timer(&mut self, hwnd: HWND) {
        let want = !self.destroyed && (self.rx.is_some() || self.state.needs_animation_timer());
        if want && !self.timer_running {
            self.last_tick = Instant::now();
            unsafe { SetTimer(hwnd, ANIM_TIMER_ID, 16, None); }
            self.timer_running = true;
        } else if !want && self.timer_running {
            unsafe { KillTimer(hwnd, ANIM_TIMER_ID); }
            self.timer_running = false;
        }
    }

    fn apply_terminal_worker_event(&mut self, ev: WorkerEvent) -> bool {
        match ev {
            WorkerEvent::Step(step, prog, msg) => {
                self.state.step = step;
                self.state.target_progress = prog;
                self.state.current_file = msg;
                false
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
                false
            }
            WorkerEvent::DoneInstall => {
                self.state.target_progress = 1.0;
                self.state.display_progress = 1.0;
                self.state.page = Page::Complete;
                true
            }
            WorkerEvent::DoneUninstall => {
                self.state.target_progress = 1.0;
                self.state.display_progress = 1.0;
                self.state.page = Page::Uninstalled;
                self.schedule_cleanup_on_exit = Some(self.state.install_dir.clone());
                true
            }
            WorkerEvent::Failed(msg) => {
                self.state.error_message = msg;
                self.state.page = Page::Error;
                true
            }
        }
    }

    fn join_worker(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        let rx_opt = self.rx.take();
        if let Some(h) = self.worker_handle.take() {
            let _ = h.join();
        }
        // 线程退出后排空剩余终态消息（尤其是 DoneUninstall），防止跳过 schedule_cleanup_on_exit 遗留卸载器自身文件
        if let Some(rx) = rx_opt {
            while let Ok(ev) = rx.try_recv() {
                let _ = self.apply_terminal_worker_event(ev);
            }
        }
    }

    fn redraw(&mut self) {
        let frame = render_frame(&mut self.pixmap, &self.state, self.scale);
        self.canvas.compose(&self.pixmap, &frame.texts, self.scale);
        self.hits = frame.hits;
    }

    fn redraw_now(&mut self, hwnd: HWND) {
        self.redraw();
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 0); }
    }

    fn hit_at(&self, px_phys: i32, py_phys: i32) -> Option<ControlId> {
        let (lx, ly) = (px_phys as f32 / self.scale, py_phys as f32 / self.scale);
        self.hits.iter().rev().find(|h| h.contains(lx, ly)).map(|h| h.id)
    }

    fn poll_worker(&mut self, hwnd: HWND) {
        let mut finished = false;
        let mut pending = Vec::new();
        if let Some(rx) = &self.rx {
            while let Ok(ev) = rx.try_recv() {
                pending.push(ev);
            }
        }
        for ev in pending {
            if self.apply_terminal_worker_event(ev) {
                finished = true;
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
}

/// 处理关闭请求：卸载进行中禁止关闭；安装进行中弹窗二次确认（全程释放 `RefCell` 借用，防止模态循环重入冲突）。
fn request_close_window(app_rc: &Rc<RefCell<WindowApp>>, hwnd: HWND) {
    let page = {
        let app = app_rc.borrow();
        if app.destroyed {
            return;
        }
        app.state.page
    };
    match page {
        Page::Uninstalling => {
            // 卸载正在清理文件与注册表，屏蔽关闭直至完成并登记延迟自删除脚本
        }
        Page::Installing => {
            #[link(name = "user32")]
            extern "system" {
                fn MessageBoxW(
                    hwnd: HWND,
                    lp_text: *const u16,
                    lp_caption: *const u16,
                    u_type: u32,
                ) -> i32;
            }
            const MB_YESNO: u32 = 0x0000_0004;
            const MB_ICONWARNING: u32 = 0x0000_0030;
            const MB_DEFBUTTON2: u32 = 0x0000_0100;
            const IDYES: i32 = 6;

            let text = to_wide_null(
                "MiaoPic 正在释放程序文件，现在中止会导致安装未完成。\n确定要取消安装并退出吗？",
            );
            let title = to_wide_null("确认取消安装");
            let choice = unsafe {
                MessageBoxW(
                    hwnd,
                    text.as_ptr(),
                    title.as_ptr(),
                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                )
            };
            if choice != IDYES {
                return;
            }
            let still_installing = {
                let mut app = app_rc.borrow_mut();
                if app.state.page == Page::Installing {
                    app.cancelled_by_user = true;
                    true
                } else {
                    false
                }
            };
            if still_installing {
                destroy_window_safely(app_rc, hwnd);
            }
        }
        _ => destroy_window_safely(app_rc, hwnd),
    }
}

/// 销毁窗口前必须释放所有 `RefCell` 借用，因为 `DestroyWindow` 会同步重入 `wnd_proc(WM_DESTROY / WM_NCDESTROY)`。
fn destroy_window_safely(app_rc: &Rc<RefCell<WindowApp>>, hwnd: HWND) {
    let should_destroy = {
        let mut app = app_rc.borrow_mut();
        if app.destroyed {
            false
        } else {
            app.destroyed = true;
            app.cancel.store(true, Ordering::Relaxed);
            true
        }
    };
    if should_destroy {
        unsafe { DestroyWindow(hwnd); }
    }
}

/// 预检写权限并在需要时触发 UAC 提权重启；返回 `true` 表示已接管流程（重启或报错）。
/// 全程不跨 `ShellExecuteW` / `DestroyWindow` 持有 `RefCell` 借用，避免重入 `wnd_proc` 产生借用冲突或别名 UB。
fn try_elevate_if_needed(app_rc: &Rc<RefCell<WindowApp>>, hwnd: HWND, args: &str) -> bool {
    let (install_dir, exe_path) = {
        let app = app_rc.borrow();
        (app.state.install_dir.clone(), app.exe_path.clone())
    };
    let Err(err) = probe_dir_writable(&install_dir) else {
        return false;
    };
    if err.kind() != std::io::ErrorKind::PermissionDenied || is_process_elevated() {
        return false;
    }
    match relaunch_elevated(hwnd as isize, &exe_path, args) {
        Ok(()) => destroy_window_safely(app_rc, hwnd),
        Err(msg) => {
            let mut app = app_rc.borrow_mut();
            app.state.error_message = msg;
            app.state.page = Page::Error;
        }
    }
    true
}

/// 规范化安装目录字符串：裁掉普通目录尾部多余分隔符（`C:\Apps\` -> `C:\Apps`），
/// 同时保留 Windows 盘符根目录的尾部反斜杠（`D:\` 不得被截断为盘符相对路径 `D:`）。
pub(crate) fn normalize_install_dir_for_arg(dir: &Path) -> String {
    let clean = dir.to_string_lossy().replace('"', "");
    let trimmed = clean.trim_end_matches(['\\', '/']);
    let bytes = trimmed.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        format!("{trimmed}\\")
    } else {
        trimmed.to_string()
    }
}

/// 按 Windows `CommandLineToArgvW` 规则转义闭合引号前的尾部反斜杠（如 `D:\` -> `"D:\\"`）。
fn escape_win32_quoted_arg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    let mut backslashes = 0usize;
    for ch in raw.chars() {
        match ch {
            '\\' => {
                backslashes += 1;
                out.push('\\');
            }
            '"' => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push('\\');
                out.push('"');
            }
            _ => {
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..backslashes {
        out.push('\\');
    }
    out
}

/// 生成 UAC 提权重启后的 `--autoinstall` 命令行参数。
pub(crate) fn format_elevated_install_args(
    dir: &Path,
    create_desktop: bool,
    create_start_menu: bool,
) -> String {
    let normalized = normalize_install_dir_for_arg(dir);
    let escaped = escape_win32_quoted_arg(&normalized);
    format!(
        "--autoinstall --dir \"{escaped}\" --desktop {} --startmenu {}",
        u8::from(create_desktop),
        u8::from(create_start_menu),
    )
}

fn start_install(app_rc: &Rc<RefCell<WindowApp>>, hwnd: HWND) {
    let prep = {
        let mut app = app_rc.borrow_mut();
        let Some(trailer) = app.trailer else {
            app.state.error_message = "当前安装程序缺少内置安装包数据，请重新获取完整安装包。".into();
            app.state.page = Page::Error;
            return;
        };
        let args = format_elevated_install_args(
            &app.state.install_dir,
            app.state.create_desktop,
            app.state.create_start_menu,
        );
        (trailer, args)
    };
    let (trailer, args) = prep;
    if try_elevate_if_needed(app_rc, hwnd, &args) {
        return;
    }

    let mut app = app_rc.borrow_mut();
    if app.destroyed {
        return;
    }
    app.join_worker();
    app.worker_started = true;
    app.cancelled_by_user = false;
    app.state.page = Page::Installing;
    app.state.step = InstallStep::Verify;
    app.state.target_progress = 0.02;
    app.state.display_progress = 0.02;
    app.state.extracted_bytes = 0;
    app.state.total_bytes = trailer.raw_total_bytes;
    app.state.total_files = trailer.file_count;
    app.state.current_file = "正在校验安装包 CRC32 完整性...".into();

    let cancel = Arc::new(AtomicBool::new(false));
    app.cancel = cancel.clone();
    let (rx, handle) = spawn_install_worker(
        app.exe_path.clone(),
        trailer,
        app.state.install_dir.clone(),
        app.state.create_desktop,
        app.state.create_start_menu,
        cancel,
    );
    app.rx = Some(rx);
    app.worker_handle = Some(handle);
    app.sync_animation_timer(hwnd);
}

fn start_uninstall(app_rc: &Rc<RefCell<WindowApp>>, hwnd: HWND) {
    let invalid_msg = {
        let app = app_rc.borrow();
        validate_uninstall_dir(&app.state.install_dir).err()
    };
    if let Some(msg) = invalid_msg {
        let mut app = app_rc.borrow_mut();
        app.state.error_message = msg;
        app.state.page = Page::Error;
        return;
    }
    if try_elevate_if_needed(app_rc, hwnd, "--uninstall --autouninstall") {
        return;
    }
    let mut app = app_rc.borrow_mut();
    if app.destroyed {
        return;
    }
    app.join_worker();
    app.worker_started = true;
    app.cancelled_by_user = false;
    app.state.page = Page::Uninstalling;
    app.state.target_progress = 0.25;
    app.state.display_progress = 0.15;
    app.state.current_file = "正在按安装清单精准清理程序文件...".into();
    app.schedule_cleanup_on_exit = None;
    let dir = app.state.install_dir.clone();
    let (rx, handle) = spawn_uninstall_worker(dir);
    app.rx = Some(rx);
    app.worker_handle = Some(handle);
    app.sync_animation_timer(hwnd);
}

fn handle_click(app_rc: &Rc<RefCell<WindowApp>>, hwnd: HWND, id: ControlId) {
    match id {
        ControlId::Minimize => unsafe { ShowWindow(hwnd, SW_MINIMIZE); },
        ControlId::Close => request_close_window(app_rc, hwnd),
        ControlId::BrowseDir => {
            if let Some(dir) = pick_install_folder(hwnd as isize) {
                let free = free_space_bytes(&dir);
                let mut app = app_rc.borrow_mut();
                if !app.destroyed {
                    app.state.free_space_bytes = free;
                    app.state.install_dir = dir;
                }
            }
        }
        ControlId::ToggleDesktop => {
            let mut app = app_rc.borrow_mut();
            app.state.create_desktop = !app.state.create_desktop;
        }
        ControlId::ToggleStartMenu => {
            let mut app = app_rc.borrow_mut();
            app.state.create_start_menu = !app.state.create_start_menu;
        }
        ControlId::PrimaryAction => {
            let page = app_rc.borrow().state.page;
            match page {
                Page::Welcome => start_install(app_rc, hwnd),
                Page::Complete => {
                    let dir = app_rc.borrow().state.install_dir.clone();
                    let _ = launch_installed_app(&dir);
                    destroy_window_safely(app_rc, hwnd);
                }
                Page::Error => {
                    let mut app = app_rc.borrow_mut();
                    app.state.page = if app.state.is_uninstall {
                        Page::UninstallConfirm
                    } else {
                        Page::Welcome
                    };
                }
                Page::UninstallConfirm => start_uninstall(app_rc, hwnd),
                Page::Uninstalled => destroy_window_safely(app_rc, hwnd),
                _ => {}
            }
        }
        ControlId::SecondaryAction => {
            let page = app_rc.borrow().state.page;
            if matches!(page, Page::Complete | Page::Error | Page::UninstallConfirm) {
                destroy_window_safely(app_rc, hwnd);
            }
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<WindowApp>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = Rc::from_raw(ptr);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    // 临时增加 Rc 强引用计数，确保即便本消息同步触发 DestroyWindow/WM_NCDESTROY 也不会悬垂释放
    Rc::increment_strong_count(ptr);
    let app_rc = Rc::from_raw(ptr);

    match msg {
        WM_ERASEBKGND => 1,
        WM_TIMER => {
            let mut app = app_rc.borrow_mut();
            if !app.destroyed {
                let now = Instant::now();
                let dt = (now - app.last_tick).as_secs_f32().clamp(0.001, 0.1);
                app.last_tick = now;
                app.poll_worker(hwnd);
                if app.state.needs_animation_timer() {
                    app.state.tick(dt);
                } else {
                    app.sync_animation_timer(hwnd);
                }
                app.redraw_now(hwnd);
            }
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            app_rc.borrow().canvas.present(hdc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            let mut app = app_rc.borrow_mut();
            let next = app.hit_at(x, y);
            if next != app.state.hover {
                app.state.hover = next;
                app.redraw_now(hwnd);
            }
            0
        }
        WM_SETCURSOR => {
            let has_hover = app_rc.borrow().state.hover.is_some();
            let cursor_id = if has_hover { IDC_HAND } else { IDC_ARROW };
            SetCursor(LoadCursorW(std::ptr::null_mut(), cursor_id));
            1
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let should_drag = {
                let mut app = app_rc.borrow_mut();
                if let Some(id) = app.hit_at(x, y) {
                    app.state.pressed = Some(id);
                    app.redraw_now(hwnd);
                    false
                } else {
                    (y as f32 / app.scale) < 52.0 || (x as f32 / app.scale) < 248.0
                }
            };
            // 已释放 RefCell 借用后再发同步拖拽消息，允许 Windows 内部模态循环安全重入 wnd_proc
            if should_drag {
                ReleaseCapture();
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            let clicked = {
                let mut app = app_rc.borrow_mut();
                app.state
                    .pressed
                    .take()
                    .filter(|&id| app.hit_at(x, y) == Some(id))
            };
            if let Some(id) = clicked {
                handle_click(&app_rc, hwnd, id);
            }
            let mut app = app_rc.borrow_mut();
            if !app.destroyed {
                app.redraw_now(hwnd);
            }
            0
        }
        WM_CLOSE => {
            request_close_window(&app_rc, hwnd);
            0
        }
        WM_DESTROY => {
            {
                let mut app = app_rc.borrow_mut();
                app.destroyed = true;
                app.sync_animation_timer(hwnd);
                // 等待后台解压/卸载线程完全退出，防止进程退出强杀写盘中的文件或遗留半截状态
                app.join_worker();
                if let Some(dir) = app.schedule_cleanup_on_exit.take() {
                    schedule_cleanup_dir(&dir);
                }
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn set_dwm_attr<T>(hwnd: HWND, attr: u32, val: &T) {
    DwmSetWindowAttribute(hwnd, attr, val as *const _ as *const _, std::mem::size_of_val(val) as u32);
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
        let scale = GetDpiForSystem().max(96) as f32 / 96.0;
        let phys_w = (WINDOW_W as f32 * scale).round() as u32;
        let phys_h = (WINDOW_H as f32 * scale).round() as u32;

        let app = Rc::new(RefCell::new(WindowApp {
            state,
            scale,
            pixmap: Pixmap::new(phys_w, phys_h).ok_or("创建绘图缓冲区失败")?,
            canvas: DibCanvas::new(phys_w, phys_h)?,
            hits: Vec::new(),
            last_tick: Instant::now(),
            timer_running: false,
            exe_path,
            trailer,
            rx: None,
            worker_handle: None,
            cancel: Arc::new(AtomicBool::new(false)),
            destroyed: false,
            worker_started: false,
            cancelled_by_user: false,
            schedule_cleanup_on_exit: None,
        }));
        app.borrow_mut().redraw();

        let hinst = GetModuleHandleW(std::ptr::null());
        let (class_name, title) = (to_wide_null("MiaoPicCustomInstallerClass"), to_wide_null("MiaoPic 安装程序"));
        let icon = LoadIconW(hinst, std::ptr::without_provenance::<u16>(1));
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            hIcon: icon,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: class_name.as_ptr(),
            ..std::mem::zeroed()
        });

        let pos_x = ((GetSystemMetrics(SM_CXSCREEN) - phys_w as i32) / 2).max(0);
        let pos_y = ((GetSystemMetrics(SM_CYSCREEN) - phys_h as i32) / 2).max(0);
        // 延迟至挂载 GWLP_USERDATA 后再通过 ShowWindow 显示，避免首帧消息早于状态绑定
        let hwnd = CreateWindowExW(
            0, class_name.as_ptr(), title.as_ptr(), WS_POPUP | WS_MINIMIZEBOX,
            pos_x, pos_y, phys_w as i32, phys_h as i32,
            std::ptr::null_mut(), std::ptr::null_mut(), hinst, std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err("创建安装窗口失败".into());
        }

        // 启用 Win11 原生圆角、暗黑沉浸式与 DWM 阴影
        set_dwm_attr(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &DWMWCP_ROUND);
        set_dwm_attr(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &1i32);
        DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: 1, cxRightWidth: 1, cyTopHeight: 1, cyBottomHeight: 1 });
        if !icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, icon as LPARAM);
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, icon as LPARAM);
        }

        let app_raw = Rc::into_raw(Rc::clone(&app));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_raw as isize);
        if auto_start {
            let page = app.borrow().state.page;
            match page {
                Page::Welcome => start_install(&app, hwnd),
                Page::UninstallConfirm => start_uninstall(&app, hwnd),
                _ => {}
            }
            let mut app_ref = app.borrow_mut();
            if !app_ref.destroyed {
                app_ref.redraw();
            }
        }
        let still_alive = !app.borrow().destroyed;
        if still_alive {
            ShowWindow(hwnd, SW_SHOW);
            app.borrow_mut().sync_animation_timer(hwnd);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        app.borrow_mut().join_worker();
        let failed = {
            let a = app.borrow();
            should_exit_nonzero(a.state.page, a.worker_started, a.cancelled_by_user)
        };
        if failed {
            return Err("安装或卸载未成功完成".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_install_dir_preserves_windows_drive_root_backslash() {
        assert_eq!(normalize_install_dir_for_arg(Path::new(r"D:\")), r"D:\");
        assert_eq!(normalize_install_dir_for_arg(Path::new(r"d:///")), r"d:\");
        assert_eq!(normalize_install_dir_for_arg(Path::new(r"C:\Apps\")), r"C:\Apps");
        assert_eq!(
            normalize_install_dir_for_arg(Path::new(r"C:\Program Files\MiaoPic\\")),
            r"C:\Program Files\MiaoPic"
        );
    }

    #[test]
    fn format_elevated_install_args_preserves_drive_root_and_escapes_trailing_backslash() {
        assert_eq!(
            format_elevated_install_args(Path::new(r"D:\"), true, false),
            r#"--autoinstall --dir "D:\\" --desktop 1 --startmenu 0"#
        );
        assert_eq!(
            format_elevated_install_args(Path::new(r"C:\Apps\"), true, true),
            r#"--autoinstall --dir "C:\Apps" --desktop 1 --startmenu 1"#
        );
    }

    #[test]
    fn join_worker_drains_done_uninstall_and_schedules_self_cleanup() {
        let install_dir = PathBuf::from(r"C:\Temp\MiaoPicUninstallTest");
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _ = tx.send(WorkerEvent::DoneUninstall);
        });
        let mut app = WindowApp {
            state: InstallerState::new_uninstall(install_dir.clone()),
            scale: 1.0,
            pixmap: Pixmap::new(16, 16).unwrap(),
            canvas: DibCanvas::new(16, 16).unwrap(),
            hits: Vec::new(),
            last_tick: Instant::now(),
            timer_running: false,
            exe_path: install_dir.join("Uninstall MiaoPic.exe"),
            trailer: None,
            rx: Some(rx),
            worker_handle: Some(handle),
            cancel: Arc::new(AtomicBool::new(false)),
            destroyed: true,
            worker_started: true,
            cancelled_by_user: false,
            schedule_cleanup_on_exit: None,
        };
        app.state.page = Page::Uninstalling;
        // 模拟窗口提前进入 WM_DESTROY，未经过 poll_worker 直接调用 join_worker
        app.join_worker();
        assert_eq!(app.state.page, Page::Uninstalled);
        assert_eq!(app.schedule_cleanup_on_exit.as_deref(), Some(install_dir.as_path()));
        assert!(!should_exit_nonzero(
            app.state.page,
            app.worker_started,
            app.cancelled_by_user
        ));
    }

    #[test]
    fn should_exit_nonzero_reports_cancel_and_error_states() {
        assert!(!should_exit_nonzero(Page::Complete, true, false));
        assert!(!should_exit_nonzero(Page::Uninstalled, true, false));
        // UAC 提权移交阶段 worker_started 仍为 false，父窗口正常退出 0
        assert!(!should_exit_nonzero(Page::Welcome, false, false));
        // 取消或错误必须返回非零退出码
        assert!(should_exit_nonzero(Page::Installing, true, true));
        assert!(should_exit_nonzero(Page::Installing, true, false));
        assert!(should_exit_nonzero(Page::Error, true, false));
        assert!(should_exit_nonzero(Page::Error, false, false));
    }
}
