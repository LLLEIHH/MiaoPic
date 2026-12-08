//! 插件运行时类型识别与可执行入口解析（Native / Python / Node.js）。
//!
//! 脱离 Electron/Node.js 强依赖的同时，仍允许第三方开发者用任意语言
//! （Rust/Go/C++ 原生可执行文件、Python 脚本、Node.js ESM/CJS 脚本）
//! 编写标准 stdio NDJSON JSON-RPC 2.0 Sidecar 插件。

use std::env;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Sidecar 插件运行时类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginRuntime {
    /// 原生可执行二进制（Rust / C++ / Go / .exe）
    Native,
    /// Python 3 脚本（通过 `python` / `python3` / `py -3` 启动）
    Python,
    /// Node.js 脚本（通过 `node` 启动）
    Node,
}

impl PluginRuntime {
    /// 根据 `manifest.runtime`（优先）或 `manifest.main` 后缀自动推断运行时类型。
    pub fn resolve(declared: Option<Self>, main: &str) -> Self {
        if let Some(rt) = declared {
            return rt;
        }
        let lower = main.trim().to_ascii_lowercase();
        if lower.ends_with(".py") {
            Self::Python
        } else if lower.ends_with(".js") || lower.ends_with(".mjs") || lower.ends_with(".cjs") {
            Self::Node
        } else {
            Self::Native
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Python => "python",
            Self::Node => "node",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::Native => "Native",
            Self::Python => "Python",
            Self::Node => "Node.js",
        }
    }
}

/// 已解析的 Sidecar 入口执行信息。
#[derive(Debug, Clone)]
pub struct ResolvedEntry {
    pub runtime: PluginRuntime,
    /// 插件目录内（或共享 bin 目录内）的主入口文件路径
    pub entry_file: Option<PathBuf>,
    /// 实际拉起的可执行程序（Native = `entry_file`；Python/Node = 解释器路径）
    pub launch_exe: Option<PathBuf>,
    /// 解释器前置参数（如 Python 的 `["-u"]` 或 `py` 的 `["-3", "-u"]`）
    pub launch_prefix_args: Vec<String>,
    /// 未能就绪时的可读诊断信息
    pub error: Option<String>,
}

/// 探测指定运行时解释器在当前系统上是否可用（Native 恒返回 `true`）。
pub fn is_runtime_available(rt: PluginRuntime) -> bool {
    match rt {
        PluginRuntime::Native => true,
        PluginRuntime::Python => find_python_interpreter().is_some(),
        PluginRuntime::Node => find_in_path(&["node"]).is_some(),
    }
}

/// 解析插件的入口文件与运行时解释器路径。
///
/// 安全红线：`allow_extra_bin_dirs` 仅允许官方内置插件开启，杜绝第三方插件通过 `extra_bin_dirs`
/// 启动宿主安装目录下的任意可执行程序。
pub fn resolve_plugin_entry(
    plugin_dir: &Path,
    main: &str,
    declared_runtime: Option<PluginRuntime>,
    extra_bin_dirs: &[PathBuf],
    allow_extra_bin_dirs: bool,
) -> ResolvedEntry {
    let runtime = PluginRuntime::resolve(declared_runtime, main);
    match runtime {
        PluginRuntime::Native => {
            let effective_extra = if allow_extra_bin_dirs {
                extra_bin_dirs
            } else {
                &[]
            };
            let exe = resolve_native_exe(plugin_dir, main, effective_extra);
            let error = if exe.is_none() {
                Some(format!("未找到可执行入口文件：{main}"))
            } else {
                None
            };
            ResolvedEntry {
                runtime,
                entry_file: exe.clone(),
                launch_exe: exe,
                launch_prefix_args: Vec::new(),
                error,
            }
        }
        PluginRuntime::Python => {
            let script = resolve_script_file(plugin_dir, main);
            if script.is_none() {
                return ResolvedEntry {
                    runtime,
                    entry_file: None,
                    launch_exe: None,
                    launch_prefix_args: Vec::new(),
                    error: Some(format!("未找到 Python 入口脚本：{main}")),
                };
            }
            match find_python_interpreter() {
                Some((exe, prefix)) => ResolvedEntry {
                    runtime,
                    entry_file: script,
                    launch_exe: Some(exe),
                    launch_prefix_args: prefix,
                    error: None,
                },
                None => ResolvedEntry {
                    runtime,
                    entry_file: script,
                    launch_exe: None,
                    launch_prefix_args: Vec::new(),
                    error: Some("系统 PATH 中未检测到 Python 3 解释器（python / py）".into()),
                },
            }
        }
        PluginRuntime::Node => {
            let script = resolve_script_file(plugin_dir, main);
            if script.is_none() {
                return ResolvedEntry {
                    runtime,
                    entry_file: None,
                    launch_exe: None,
                    launch_prefix_args: Vec::new(),
                    error: Some(format!("未找到 Node.js 入口脚本：{main}")),
                };
            }
            match find_in_path(&["node"]) {
                Some(exe) => ResolvedEntry {
                    runtime,
                    entry_file: script,
                    launch_exe: Some(exe),
                    launch_prefix_args: Vec::new(),
                    error: None,
                },
                None => ResolvedEntry {
                    runtime,
                    entry_file: script,
                    launch_exe: None,
                    launch_prefix_args: Vec::new(),
                    error: Some("系统 PATH 中未检测到 Node.js 运行时（node）".into()),
                },
            }
        }
    }
}

fn resolve_script_file(plugin_dir: &Path, main: &str) -> Option<PathBuf> {
    let direct = plugin_dir.join(main);
    direct.is_file().then_some(direct)
}

fn resolve_native_exe(
    plugin_dir: &Path,
    main: &str,
    extra_bin_dirs: &[PathBuf],
) -> Option<PathBuf> {
    let direct = plugin_dir.join(main);
    if direct.is_file() {
        return Some(direct);
    }
    #[cfg(windows)]
    {
        if !main.to_ascii_lowercase().ends_with(".exe") {
            let with_exe = plugin_dir.join(format!("{main}.exe"));
            if with_exe.is_file() {
                return Some(with_exe);
            }
        }
    }
    // 仅允许单段可执行文件名回退至宿主可执行目录/开发 target 目录（如官方共享 sidecar 二进制）
    let p = Path::new(main);
    if p.components().count() == 1 {
        let file_name = p.file_name()?.to_string_lossy();
        for dir in extra_bin_dirs {
            let cand = dir.join(file_name.as_ref());
            if cand.is_file() {
                return Some(cand);
            }
            #[cfg(windows)]
            {
                if !file_name.to_ascii_lowercase().ends_with(".exe") {
                    let cand_exe = dir.join(format!("{file_name}.exe"));
                    if cand_exe.is_file() {
                        return Some(cand_exe);
                    }
                }
            }
        }
    }
    None
}

fn find_python_interpreter() -> Option<(PathBuf, Vec<String>)> {
    if let Ok(explicit) = env::var("MIAOPIC_PYTHON") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Some((p, vec!["-u".to_string()]));
        }
    }
    #[cfg(windows)]
    {
        if let Some(p) = find_in_path(&["python", "python3"]) {
            return Some((p, vec!["-u".to_string()]));
        }
        if let Some(p) = find_in_path(&["py"]) {
            return Some((p, vec!["-3".to_string(), "-u".to_string()]));
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(p) = find_in_path(&["python3", "python"]) {
            return Some((p, vec!["-u".to_string()]));
        }
    }
    None
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    let mut fallback: Option<PathBuf> = None;
    for name in names {
        for dir in env::split_paths(&path_var) {
            let is_winapps = dir
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains("windowsapps");
            let mut check = |cand: PathBuf| -> Option<PathBuf> {
                if !cand.is_file() {
                    return None;
                }
                if is_winapps {
                    if fallback.is_none() {
                        fallback = Some(cand);
                    }
                    return None;
                }
                Some(cand)
            };
            if let Some(hit) = check(dir.join(name)) {
                return Some(hit);
            }
            #[cfg(windows)]
            {
                for ext in [".exe", ".cmd", ".bat"] {
                    if let Some(hit) = check(dir.join(format!("{name}{ext}"))) {
                        return Some(hit);
                    }
                }
            }
        }
    }
    fallback
}
