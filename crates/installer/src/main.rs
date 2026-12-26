#![windows_subsystem = "windows"]
//! MiaoPic 自绘无边框 Windows 安装程序入口。
//!
//! 支持模式：双击安装向导 / `--uninstall` / `--pack` / `--preview-screenshots` /
//! `--silent-test` / `--silent-install` / `--silent-uninstall`。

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

#[cfg(feature = "dev-tools")]
use tiny_skia::Pixmap;

#[cfg(any(feature = "dev-tools", test))]
use crate::archive::pack_installer;
use crate::archive::{
    extract_payload, read_trailer, uninstall_by_manifest, validate_uninstall_dir,
    verify_payload_crc, INSTALL_MANIFEST_NAME, UNINSTALLER_EXE_NAME,
};
#[cfg(feature = "dev-tools")]
use crate::draw_ui::render_frame;
use crate::state::{InstallerState, Page, APP_VERSION};
#[cfg(feature = "dev-tools")]
use crate::state::{InstallStep, WINDOW_H, WINDOW_W};
#[cfg(feature = "dev-tools")]
use crate::text_gdi::DibCanvas;
use crate::win_sys::{
    create_shortcuts, default_install_dir, delete_uninstall_registry, free_space_bytes,
    remove_shortcuts, schedule_cleanup_dir, write_uninstall_registry,
};

fn arg_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

#[cfg(feature = "dev-tools")]
fn render_preview_screenshots(out_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(out_dir).map_err(|e| format!("创建截图目录失败: {e}"))?;
    let scale = 2.0_f32;
    let (pw, ph) = ((WINDOW_W as f32 * scale) as u32, (WINDOW_H as f32 * scale) as u32);
    let mut pixmap = Pixmap::new(pw, ph).ok_or("创建预览缓冲失败")?;
    let mut canvas = DibCanvas::new(pw, ph)?;
    let sample_dir = PathBuf::from(r"C:\Users\Designer\AppData\Local\Programs\MiaoPic");

    let mut snap = |state: &InstallerState, name: &str| -> Result<(), String> {
        let frame = render_frame(&mut pixmap, state, scale);
        canvas.compose(&pixmap, &frame.texts, scale);
        canvas.save_png(&out_dir.join(name))
    };

    let mut s1 = InstallerState::new_install(sample_dir.clone(), Some(186 * 1024 * 1024 * 1024), 78 * 1024 * 1024);
    s1.anim_t = 0.8;
    snap(&s1, "01-welcome.png")?;

    let mut s2 = InstallerState::new_install(sample_dir.clone(), None, 78 * 1024 * 1024);
    s2.page = Page::Installing;
    s2.step = InstallStep::Extract;
    s2.target_progress = 0.68;
    s2.display_progress = 0.68;
    s2.extracted_bytes = 53 * 1024 * 1024;
    s2.current_file = "assets/fonts/NotoSansSC-VariableFont_wght.ttf".into();
    s2.anim_t = 1.1;
    snap(&s2, "02-installing.png")?;

    let mut s3 = InstallerState::new_install(sample_dir.clone(), None, 78 * 1024 * 1024);
    s3.page = Page::Complete;
    s3.display_progress = 1.0;
    s3.anim_t = 1.5;
    snap(&s3, "03-complete.png")?;

    snap(&InstallerState::new_uninstall(sample_dir), "04-uninstall.png")
}

fn run_silent_install(
    exe_path: &Path,
    dest_dir: &Path,
    register_hkcu: bool,
    desktop_shortcut: bool,
    start_menu_shortcut: bool,
) -> Result<(), String> {
    let trailer = read_trailer(exe_path)?.ok_or_else(|| "当前可执行文件不含安装包载荷".to_string())?;
    let cancel = AtomicBool::new(false);
    verify_payload_crc(exe_path, &trailer, &cancel, |_| {})?;
    extract_payload(exe_path, &trailer, dest_dir, &cancel, |_| {})?;
    for req in ["MiaoPic.exe", UNINSTALLER_EXE_NAME] {
        if !dest_dir.join(req).is_file() {
            return Err(format!("解压校验失败：未找到 {req}"));
        }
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
    validate_uninstall_dir(install_dir)?;
    let running_inside = exe_path.parent().is_some_and(|p| paths_same_dir(p, install_dir));

    // 安全红线：与 GUI 卸载共用 install-manifest.json 精准清理，绝不盲目 remove_dir_all 误删用户库；
    // 先清理程序文件，若存在被占用文件则返回错误，不提前移除快捷方式与卸载注册表项
    uninstall_by_manifest(install_dir)?;
    remove_shortcuts();
    delete_uninstall_registry();

    if running_inside && schedule_self_cleanup {
        schedule_cleanup_dir(install_dir);
    } else if !running_inside {
        for name in [UNINSTALLER_EXE_NAME, INSTALL_MANIFEST_NAME] {
            let p = install_dir.join(name);
            if p.is_file() {
                let _ = fs::remove_file(&p);
            }
        }
        let _ = fs::remove_dir(install_dir);
    }
    Ok(())
}

fn build_gui_uninstall_state(install_dir: PathBuf, auto_uninstall: bool) -> (InstallerState, bool) {
    let mut state = InstallerState::new_uninstall(install_dir.clone());
    match validate_uninstall_dir(&install_dir) {
        Ok(()) => (state, auto_uninstall),
        Err(msg) => {
            state.page = Page::Error;
            state.error_message = msg;
            (state, false)
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(&args[0]));

    #[cfg(feature = "dev-tools")]
    if let Some(pos) = args.iter().position(|a| a == "--pack") {
        let (Some(src), Some(out)) = (args.get(pos + 1), args.get(pos + 2)) else {
            std::process::exit(2);
        };
        let stub = arg_after(&args, "--stub").map(PathBuf::from).unwrap_or_else(|| exe_path.clone());
        let log_path = PathBuf::from(out).with_extension("pack.txt");
        match pack_installer(&stub, Path::new(src), Path::new(out)) {
            Ok(s) => {
                let _ = fs::write(
                    &log_path,
                    format!("OK stub={} payload={} raw={} files={} total={}", s.stub_bytes, s.payload_bytes, s.raw_total_bytes, s.file_count, s.total_exe_bytes),
                );
                std::process::exit(0);
            }
            Err(e) => {
                let _ = fs::write(&log_path, format!("ERR {e}"));
                std::process::exit(1);
            }
        }
    }

    #[cfg(feature = "dev-tools")]
    if has_flag(&args, "--preview-screenshots") {
        let out = arg_after(&args, "--preview-screenshots").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".tmp-preview"));
        if render_preview_screenshots(&out).is_err() {
            std::process::exit(1);
        }
        return;
    }

    for (flag, reg, err_ext) in [("--silent-test", false, "test-err.txt"), ("--silent-install", true, "install-err.txt")] {
        if has_flag(&args, flag) {
            let Some(dest) = arg_after(&args, flag) else {
                std::process::exit(2);
            };
            let sc = reg && has_flag(&args, "--with-shortcuts");
            if let Err(e) = run_silent_install(&exe_path, Path::new(dest), reg, sc, sc) {
                let _ = fs::write(Path::new(dest).with_extension(err_ext), e);
                std::process::exit(1);
            }
            return;
        }
    }

    if has_flag(&args, "--silent-uninstall") {
        let install_dir = arg_after(&args, "--silent-uninstall")
            .filter(|a| !a.starts_with("--"))
            .map(PathBuf::from)
            .or_else(|| exe_path.parent().map(Path::to_path_buf))
            .unwrap_or_else(default_install_dir);
        if let Err(e) = run_silent_uninstall(&exe_path, &install_dir, !has_flag(&args, "--no-self-cleanup")) {
            let _ = fs::write(install_dir.with_extension("uninstall-err.txt"), e);
            std::process::exit(1);
        }
        return;
    }

    if has_flag(&args, "--uninstall") {
        let install_dir = exe_path.parent().map(Path::to_path_buf).unwrap_or_else(default_install_dir);
        let (state, auto_start) =
            build_gui_uninstall_state(install_dir, has_flag(&args, "--autouninstall"));
        if window::run_gui(state, exe_path, None, auto_start).is_err() {
            std::process::exit(1);
        }
        return;
    }

    let trailer = read_trailer(&exe_path).ok().flatten();
    let required = trailer.map_or(80 * 1024 * 1024, |t| t.raw_total_bytes);
    let install_dir = arg_after(&args, "--dir").map(PathBuf::from).unwrap_or_else(default_install_dir);
    let mut state = InstallerState::new_install(install_dir.clone(), free_space_bytes(&install_dir), required);
    if let Some(v) = arg_after(&args, "--desktop") {
        state.create_desktop = v != "0";
    }
    if let Some(v) = arg_after(&args, "--startmenu") {
        state.create_start_menu = v != "0";
    }
    if window::run_gui(state, exe_path, trailer, has_flag(&args, "--autoinstall")).is_err() {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn pack_verify_and_extract_roundtrip() {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("miaopic-inst-ut-{nonce}"));
        let (src_dir, dst_dir) = (root.join("src"), root.join("dst"));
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
        assert_eq!(fs::read(dst_dir.join("assets/fonts/MiSansVF.ttf")).unwrap(), b"FONT_BYTES");
        assert_eq!(fs::read(dst_dir.join("Uninstall MiaoPic.exe")).unwrap(), b"MZ_FAKE_STUB_PAYLOAD_0123456789");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn paths_same_dir_is_case_insensitive_on_windows() {
        assert!(paths_same_dir(Path::new(r"C:\Temp\MiaoPic"), Path::new(r"c:\temp\miaopic")));
    }

    #[test]
    fn silent_uninstall_refuses_non_install_directory_and_preserves_files() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let dir = std::env::temp_dir().join(format!("miaopic_non_install_guard_{nanos}"));
        fs::create_dir_all(dir.join("UserLibrary")).unwrap();
        let doc = dir.join("UserLibrary").join("photo.png");
        fs::write(&doc, b"precious-user-data").unwrap();

        let fake_exe = std::env::temp_dir().join("MiaoPic-Setup-fake.exe");
        assert!(
            run_silent_uninstall(&fake_exe, &dir, false).is_err(),
            "不含 install-manifest.json / MiaoPic.exe 的任意目录必须被拒绝卸载"
        );
        assert!(doc.is_file(), "被拒绝目录中的用户文件必须毫发无损");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gui_uninstall_refuses_non_install_directory_and_accepts_valid_marker() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let dir = std::env::temp_dir().join(format!("miaopic_gui_uninstall_guard_{nanos}"));
        fs::create_dir_all(&dir).unwrap();

        let (bad_state, bad_auto) = build_gui_uninstall_state(dir.clone(), true);
        assert_eq!(bad_state.page, Page::Error);
        assert!(!bad_auto, "非安装目录严禁进入自动卸载流程");
        assert!(bad_state.error_message.contains("MiaoPic.exe"));

        fs::write(dir.join("MiaoPic.exe"), b"MZ").unwrap();
        let (ok_state, ok_auto) = build_gui_uninstall_state(dir.clone(), true);
        assert_eq!(ok_state.page, Page::UninstallConfirm);
        assert!(ok_auto);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_mid_file_extraction_preserves_existing_target_binary_without_truncation() {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("miaopic-inst-atomic-{nonce}"));
        let (src_dir, dst_dir) = (root.join("src"), root.join("dst"));
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();

        let stub_path = root.join("stub.exe");
        fs::write(&stub_path, b"MZ_STUB").unwrap();
        // 大于单次 64 KiB 解压分块（256 KiB），使进度回调能在文件写出中途置位 cancel
        let new_payload: Vec<u8> = (0..262_144u32).map(|i| ((i * 31) % 251) as u8).collect();
        fs::write(src_dir.join("MiaoPic.exe"), &new_payload).unwrap();
        fs::write(dst_dir.join("MiaoPic.exe"), b"EXISTING_VALID_V1_BINARY").unwrap();

        let out_exe = root.join("Setup.exe");
        pack_installer(&stub_path, &src_dir, &out_exe).unwrap();
        let trailer = read_trailer(&out_exe).unwrap().unwrap();

        let cancel = AtomicBool::new(false);
        let res = extract_payload(&out_exe, &trailer, &dst_dir, &cancel, |p| {
            if p.extracted_bytes > 0 {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        });
        assert!(res.is_err(), "mid-file cancel must abort extraction");
        assert_eq!(
            fs::read(dst_dir.join("MiaoPic.exe")).unwrap(),
            b"EXISTING_VALID_V1_BINARY",
            "existing target binary must never be truncated on mid-file cancel"
        );
        assert!(
            !dst_dir.join(".MiaoPic.exe.miaopic-inst.tmp").exists(),
            "temporary staging file must be cleaned up on cancel"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
