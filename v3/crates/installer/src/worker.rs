//! 后台安装与卸载工作线程调度（从 `window.rs` 拆出，单文件 ≤ 400 行）。

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

use crate::archive::{extract_payload, verify_payload_crc, ArchiveTrailer};
use crate::state::{InstallStep, APP_VERSION};
use crate::win_sys::{
    create_shortcuts, delete_uninstall_registry, remove_shortcuts, write_uninstall_registry,
};

pub enum WorkerEvent {
    Step(InstallStep, f32, String),
    Progress {
        progress: f32,
        extracted_bytes: u64,
        total_bytes: u64,
        extracted_files: u32,
        total_files: u32,
        current_file: String,
    },
    DoneInstall,
    DoneUninstall,
    Failed(String),
}

pub fn spawn_install_worker(
    exe_path: PathBuf,
    trailer: ArchiveTrailer,
    dest_dir: PathBuf,
    desktop: bool,
    start_menu: bool,
    cancel: Arc<AtomicBool>,
) -> Receiver<WorkerEvent> {
    let (tx, rx): (Sender<WorkerEvent>, Receiver<WorkerEvent>) = mpsc::channel();
    thread::spawn(move || {
        let run = || -> Result<(), String> {
            verify_payload_crc(&exe_path, &trailer, &cancel, |r| {
                let _ = tx.send(WorkerEvent::Step(
                    InstallStep::Verify,
                    0.02 + r * 0.10,
                    format!("正在校验安装包完整性... {:.0}%", r * 100.0),
                ));
            })?;

            let _ = tx.send(WorkerEvent::Step(
                InstallStep::Extract,
                0.12,
                "准备释放 MiaoPic 核心文件...".into(),
            ));
            extract_payload(&exe_path, &trailer, &dest_dir, &cancel, |p| {
                let ratio = if p.total_bytes > 0 {
                    (p.extracted_bytes as f32 / p.total_bytes as f32).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let _ = tx.send(WorkerEvent::Progress {
                    progress: 0.12 + ratio * 0.78,
                    extracted_bytes: p.extracted_bytes,
                    total_bytes: p.total_bytes,
                    extracted_files: p.extracted_files,
                    total_files: p.total_files,
                    current_file: p.current_file,
                });
            })?;

            let _ = tx.send(WorkerEvent::Step(
                InstallStep::Shortcuts,
                0.92,
                "正在创建桌面与开始菜单快捷方式...".into(),
            ));
            create_shortcuts(&dest_dir, desktop, start_menu)?;

            let _ = tx.send(WorkerEvent::Step(
                InstallStep::Register,
                0.97,
                "正在写入系统应用与卸载信息...".into(),
            ));
            let size_kb = (trailer.raw_total_bytes / 1024).min(u32::MAX as u64) as u32;
            write_uninstall_registry(&dest_dir, APP_VERSION, size_kb)?;
            Ok(())
        };

        match run() {
            Ok(()) => {
                let _ = tx.send(WorkerEvent::DoneInstall);
            }
            Err(msg) => {
                let _ = tx.send(WorkerEvent::Failed(msg));
            }
        }
    });
    rx
}

pub fn spawn_uninstall_worker(dir: PathBuf) -> Receiver<WorkerEvent> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        remove_shortcuts();
        let _ = tx.send(WorkerEvent::Step(
            InstallStep::Register,
            0.55,
            "正在清理系统卸载注册表项...".into(),
        ));
        delete_uninstall_registry();
        let _ = tx.send(WorkerEvent::Step(
            InstallStep::Extract,
            0.85,
            "正在清理程序文件...".into(),
        ));
        if let Ok(read) = std::fs::read_dir(&dir) {
            for entry in read.flatten() {
                let p = entry.path();
                if p.file_name().and_then(|n| n.to_str()) == Some("Uninstall MiaoPic.exe") {
                    continue;
                }
                if p.is_dir() {
                    let _ = std::fs::remove_dir_all(&p);
                } else {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        let _ = tx.send(WorkerEvent::DoneUninstall);
    });
    rx
}
