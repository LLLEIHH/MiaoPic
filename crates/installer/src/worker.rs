//! 后台安装与卸载工作线程调度。

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crate::archive::{
    extract_payload, uninstall_by_manifest, validate_uninstall_dir, verify_payload_crc,
    ArchiveTrailer,
};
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
) -> (Receiver<WorkerEvent>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let run = || -> Result<(), String> {
            verify_payload_crc(&exe_path, &trailer, &cancel, |r| {
                let _ = tx.send(WorkerEvent::Step(
                    InstallStep::Verify,
                    0.02 + r * 0.10,
                    format!("正在校验安装包完整性... {:.0}%", r * 100.0),
                ));
            })?;
            let _ = tx.send(WorkerEvent::Step(InstallStep::Extract, 0.12, "准备释放 MiaoPic 核心文件...".into()));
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
            let _ = tx.send(WorkerEvent::Step(InstallStep::Shortcuts, 0.92, "正在创建桌面与开始菜单快捷方式...".into()));
            create_shortcuts(&dest_dir, desktop, start_menu)?;
            let _ = tx.send(WorkerEvent::Step(InstallStep::Register, 0.97, "正在写入系统应用与卸载信息...".into()));
            let size_kb = (trailer.raw_total_bytes / 1024).min(u32::MAX as u64) as u32;
            write_uninstall_registry(&dest_dir, APP_VERSION, size_kb)
        };
        let _ = tx.send(match run() {
            Ok(()) => WorkerEvent::DoneInstall,
            Err(msg) => WorkerEvent::Failed(msg),
        });
    });
    (rx, handle)
}

pub fn spawn_uninstall_worker(dir: PathBuf) -> (Receiver<WorkerEvent>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        if let Err(msg) = validate_uninstall_dir(&dir) {
            let _ = tx.send(WorkerEvent::Failed(msg));
            return;
        }
        let _ = tx.send(WorkerEvent::Step(
            InstallStep::Extract,
            0.35,
            "正在按安装清单精准清理程序文件...".into(),
        ));
        if let Err(msg) = uninstall_by_manifest(&dir) {
            let _ = tx.send(WorkerEvent::Failed(msg));
            return;
        }
        let _ = tx.send(WorkerEvent::Step(
            InstallStep::Shortcuts,
            0.70,
            "正在移除桌面与开始菜单快捷方式...".into(),
        ));
        remove_shortcuts();
        let _ = tx.send(WorkerEvent::Step(
            InstallStep::Register,
            0.90,
            "正在清理系统卸载注册表项...".into(),
        ));
        delete_uninstall_registry();
        let _ = tx.send(WorkerEvent::DoneUninstall);
    });
    (rx, handle)
}
