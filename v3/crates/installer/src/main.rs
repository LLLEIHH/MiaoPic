#![windows_subsystem = "windows"]
//! MiaoPic 自绘无边框 Windows 安装程序入口。
//!
//! 支持四种运行模式：
//! 1. 直接双击：启动自绘暗黑安装向导
//! 2. `--uninstall`：启动自绘暗黑卸载向导（不删除用户素材库）
//! 3. `--pack <source_dir> <output_exe>`：将 `win-unpacked/` 打包为单文件自解压安装包
//! 4. `--preview-screenshots <out_dir>`：离线渲染 4 张高分安装界面 PNG 供视觉验收
//! 5. `--silent-test <dest_dir>`：静默校验并解压载荷到测试目录（供自动化验收）

mod archive;
mod draw_logo;
mod draw_pages;
mod draw_primitives;
mod draw_ui;
mod state;
mod text_gdi;
mod win_sys;
mod window;
mod worker;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use tiny_skia::Pixmap;

use crate::archive::{extract_payload, pack_installer, read_trailer, verify_payload_crc};
use crate::draw_ui::render_frame;
use crate::state::{InstallStep, InstallerState, Page, APP_VERSION, WINDOW_H, WINDOW_W};
use crate::text_gdi::DibCanvas;
use crate::win_sys::{
    create_shortcuts, default_install_dir, delete_uninstall_registry, free_space_bytes,
    remove_shortcuts, schedule_cleanup_dir, write_uninstall_registry,
};

fn render_preview_screenshots(out_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(out_dir).map_err(|e| format!("创建截图目录失败: {e}"))?;
    let scale = 2.0_f32; // 2x HiDPI 清晰呈现
    let pw = (WINDOW_W as f32 * scale) as u32;
    let ph = (WINDOW_H as f32 * scale) as u32;
    let mut pixmap = Pixmap::new(pw, ph).ok_or("创建预览缓冲失败")?;
    let mut canvas = DibCanvas::new(pw, ph)?;

    let sample_dir = PathBuf::from(r"C:\Users\Designer\AppData\Local\Programs\MiaoPic");

    // 1. 欢迎与自定义安装页
    let mut s1 = InstallerState::new_install(
        sample_dir.clone(),
        Some(186 * 1024 * 1024 * 1024),
        78 * 1024 * 1024,
    );
    s1.anim_t = 0.8;
    let f1 = render_frame(&mut pixmap, &s1, scale);
    canvas.compose(&pixmap, &f1.texts, scale);
    canvas.save_png(&out_dir.join("01-welcome.png"))?;

    // 2. 安装进行中（68% 流光进度 + 特性卡片）
    let mut s2 = InstallerState::new_install(sample_dir.clone(), None, 78 * 1024 * 1024);
    s2.page = Page::Installing;
    s2.step = InstallStep::Extract;
    s2.target_progress = 0.68;
    s2.display_progress = 0.68;
    s2.extracted_bytes = 53 * 1024 * 1024;
    s2.total_bytes = 78 * 1024 * 1024;
    s2.current_file = "assets/fonts/MiSansVF.ttf".into();
    s2.anim_t = 1.1;
    let f2 = render_frame(&mut pixmap, &s2, scale);
    canvas.compose(&pixmap, &f2.texts, scale);
    canvas.save_png(&out_dir.join("02-installing.png"))?;

    // 3. 安装完成页
    let mut s3 = InstallerState::new_install(sample_dir.clone(), None, 78 * 1024 * 1024);
    s3.page = Page::Complete;
    s3.display_progress = 1.0;
    s3.anim_t = 1.5;
    let f3 = render_frame(&mut pixmap, &s3, scale);
    canvas.compose(&pixmap, &f3.texts, scale);
    canvas.save_png(&out_dir.join("03-complete.png"))?;

    // 4. 卸载确认页
    let s4 = InstallerState::new_uninstall(sample_dir);
    let f4 = render_frame(&mut pixmap, &s4, scale);
    canvas.compose(&pixmap, &f4.texts, scale);
    canvas.save_png(&out_dir.join("04-uninstall.png"))?;

    Ok(())
}

fn run_silent_install(
    exe_path: &Path,
    dest_dir: &Path,
    register_hkcu: bool,
    desktop_shortcut: bool,
    start_menu_shortcut: bool,
) -> Result<(), String> {
    let trailer = read_trailer(exe_path)?
        .ok_or_else(|| "当前可执行文件不含安装包载荷".to_string())?;
    let cancel = AtomicBool::new(false);
    verify_payload_crc(exe_path, &trailer, &cancel, |_| {})?;
    extract_payload(exe_path, &trailer, dest_dir, &cancel, |_| {})?;
    if !dest_dir.join("MiaoPic.exe").is_file() {
        return Err("解压校验失败：未找到 MiaoPic.exe".into());
    }
    if !dest_dir.join("Uninstall MiaoPic.exe").is_file() {
        return Err("解压校验失败：未生成 Uninstall MiaoPic.exe".into());
    }
    if desktop_shortcut || start_menu_shortcut {
        create_shortcuts(dest_dir, desktop_shortcut, start_menu_shortcut)?;
    }
    if register_hkcu {
        let size_kb = (trailer.raw_total_bytes / 1024).min(u32::MAX as u64) as u32;
        write_uninstall_registry(dest_dir, APP_VERSION, size_kb)?;
    }
    Ok(())
}

fn paths_same_dir(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

fn run_silent_uninstall(exe_path: &Path, install_dir: &Path, schedule_self_cleanup: bool) -> Result<(), String> {
    remove_shortcuts();
    delete_uninstall_registry();
    let self_name = exe_path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase());
    let running_inside = exe_path
        .parent()
        .is_some_and(|p| paths_same_dir(p, install_dir));
    if let Ok(read) = fs::read_dir(install_dir) {
        for entry in read.flatten() {
            let p = entry.path();
            let entry_name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase());
            if running_inside && entry_name == self_name {
                continue;
            }
            if p.is_dir() {
                if let Err(e) = fs::remove_dir_all(&p) {
                    if !(running_inside && schedule_self_cleanup) {
                        return Err(format!("移除目录失败 {}: {e}", p.display()));
                    }
                }
            } else if let Err(e) = fs::remove_file(&p) {
                // 运行期卸载器自身加载的同目录 CRT DLL（如 vcruntime140.dll）会在进程退出后由 schedule_cleanup_dir 彻底清除
                if !(running_inside && schedule_self_cleanup) {
                    return Err(format!("移除文件失败 {}: {e}", p.display()));
                }
            }
        }
    }
    if running_inside && schedule_self_cleanup {
        schedule_cleanup_dir(install_dir);
    } else if !running_inside && install_dir.exists() {
        let _ = fs::remove_dir_all(install_dir);
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(&args[0]));

    if let Some(pos) = args.iter().position(|a| a == "--pack") {
        let Some(src) = args.get(pos + 1) else {
            std::process::exit(2);
        };
        let Some(out) = args.get(pos + 2) else {
            std::process::exit(2);
        };
        let log_path = PathBuf::from(out).with_extension("pack.txt");
        match pack_installer(&exe_path, Path::new(src), Path::new(out)) {
            Ok(stats) => {
                let summary = format!(
                    "OK stub={} payload={} raw={} files={} total={}",
                    stats.stub_bytes,
                    stats.payload_bytes,
                    stats.raw_total_bytes,
                    stats.file_count,
                    stats.total_exe_bytes
                );
                let _ = fs::write(&log_path, summary);
                std::process::exit(0);
            }
            Err(e) => {
                let _ = fs::write(&log_path, format!("ERR {e}"));
                std::process::exit(1);
            }
        }
    }

    if let Some(pos) = args.iter().position(|a| a == "--preview-screenshots") {
        let out = args
            .get(pos + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(".tmp-preview"));
        if render_preview_screenshots(&out).is_err() {
            std::process::exit(1);
        }
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--silent-test") {
        let Some(dest) = args.get(pos + 1) else {
            std::process::exit(2);
        };
        if let Err(e) = run_silent_install(&exe_path, Path::new(dest), false, false, false) {
            let _ = fs::write(Path::new(dest).with_extension("test-err.txt"), e);
            std::process::exit(1);
        }
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--silent-install") {
        let Some(dest) = args.get(pos + 1) else {
            std::process::exit(2);
        };
        let shortcuts = args.iter().any(|a| a == "--with-shortcuts");
        if let Err(e) = run_silent_install(&exe_path, Path::new(dest), true, shortcuts, shortcuts) {
            let _ = fs::write(Path::new(dest).with_extension("install-err.txt"), e);
            std::process::exit(1);
        }
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--silent-uninstall") {
        let install_dir = args
            .get(pos + 1)
            .filter(|a| !a.starts_with("--"))
            .map(PathBuf::from)
            .or_else(|| exe_path.parent().map(Path::to_path_buf))
            .unwrap_or_else(default_install_dir);
        let cleanup = !args.iter().any(|a| a == "--no-self-cleanup");
        if let Err(e) = run_silent_uninstall(&exe_path, &install_dir, cleanup) {
            let _ = fs::write(install_dir.with_extension("uninstall-err.txt"), e);
            std::process::exit(1);
        }
        return;
    }

    if args.iter().any(|a| a == "--uninstall") {
        let install_dir = exe_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(default_install_dir);
        let state = InstallerState::new_uninstall(install_dir);
        let auto = args.iter().any(|a| a == "--autouninstall");
        let _ = window::run_gui(state, exe_path, None, auto);
        return;
    }

    let trailer = read_trailer(&exe_path).ok().flatten();
    let required = trailer.map(|t| t.raw_total_bytes).unwrap_or(80 * 1024 * 1024);
    let custom_dir = args
        .iter()
        .position(|a| a == "--dir")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let install_dir = custom_dir.unwrap_or_else(default_install_dir);
    let free = free_space_bytes(&install_dir);
    let mut state = InstallerState::new_install(install_dir, free, required);
    if let Some(v) = args.iter().position(|a| a == "--desktop").and_then(|i| args.get(i + 1)) {
        state.create_desktop = v != "0";
    }
    if let Some(v) = args.iter().position(|a| a == "--startmenu").and_then(|i| args.get(i + 1)) {
        state.create_start_menu = v != "0";
    }
    if let Some(v) = args.iter().position(|a| a == "--launch").and_then(|i| args.get(i + 1)) {
        state.launch_after = v != "0";
    }
    let auto_install = args.iter().any(|a| a == "--autoinstall");
    let _ = window::run_gui(state, exe_path, trailer, auto_install);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn pack_verify_and_extract_roundtrip() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("miaopic-inst-ut-{nonce}"));
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(src_dir.join("assets/fonts")).unwrap();

        let stub_path = root.join("stub.exe");
        fs::write(&stub_path, b"MZ_FAKE_STUB_PAYLOAD_0123456789").unwrap();
        fs::write(src_dir.join("MiaoPic.exe"), b"FAKE_APP_BINARY").unwrap();
        fs::write(src_dir.join("assets/fonts/MiSansVF.ttf"), b"FONT_BYTES").unwrap();

        let out_exe = root.join("MiaoPic-Setup-win-x64.exe");
        let stats = pack_installer(&stub_path, &src_dir, &out_exe).unwrap();
        assert_eq!(stats.file_count, 2);
        assert!(stats.total_exe_bytes > stats.stub_bytes);

        let trailer = read_trailer(&out_exe).unwrap().expect("trailer present");
        assert_eq!(trailer.file_count, 2);
        let cancel = AtomicBool::new(false);
        verify_payload_crc(&out_exe, &trailer, &cancel, |_| {}).unwrap();
        extract_payload(&out_exe, &trailer, &dst_dir, &cancel, |_| {}).unwrap();

        assert_eq!(fs::read(dst_dir.join("MiaoPic.exe")).unwrap(), b"FAKE_APP_BINARY");
        assert_eq!(
            fs::read(dst_dir.join("assets/fonts/MiSansVF.ttf")).unwrap(),
            b"FONT_BYTES"
        );
        assert_eq!(
            fs::read(dst_dir.join("Uninstall MiaoPic.exe")).unwrap(),
            b"MZ_FAKE_STUB_PAYLOAD_0123456789"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn paths_same_dir_is_case_insensitive_on_windows() {
        assert!(paths_same_dir(
            Path::new(r"C:\Temp\MiaoPic"),
            Path::new(r"c:\temp\miaopic")
        ));
    }
}
