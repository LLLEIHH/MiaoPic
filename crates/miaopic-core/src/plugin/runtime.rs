//! 插件运行时类型识别与可执行入口解析（Native / Python / Node.js）。
//!
//! 脱离 Electron/Node.js 强依赖的同时，仍允许第三方开发者用任意语言
//! （Rust/Go/C++ 原生可执行文件、Python 脚本、Node.js ESM/CJS 脚本）
//! 编写标准 stdio NDJSON JSON-RPC 2.0 Sidecar 插件。

use std::env;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 插件运行时类型（Sidecar 可执行程序 / 脚本解释器 / 进程内原生动态库组件）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginRuntime {
    Native,
    #[serde(rename = "native-library")]
    NativeLibrary,
    Python,
    Node,
}

impl PluginRuntime {
    /// 根据 `manifest.runtime`（优先）或 `manifest.main` 后缀自动推断运行时类型。
    pub fn resolve(declared: Option<Self>, main: &str) -> Self {
        if let Some(rt) = declared {
            return rt;
        }
        let lower = main.trim().to_ascii_lowercase();
        if lower.ends_with(".dll") || lower.ends_with(".dylib") || lower.ends_with(".so") {
            Self::NativeLibrary
        } else if lower.ends_with(".py") {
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
            Self::NativeLibrary => "native-library",
            Self::Python => "python",
            Self::Node => "node",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::Native => "Native",
            Self::NativeLibrary => "Native Library",
            Self::Python => "Python",
            Self::Node => "Node.js",
        }
    }
}

/// 已解析的 Sidecar 入口执行信息。
#[derive(Debug, Clone)]
pub struct ResolvedEntry {
    pub runtime: PluginRuntime,
    pub entry_file: Option<PathBuf>,
    pub launch_exe: Option<PathBuf>,
    pub launch_prefix_args: Vec<String>,
    pub error: Option<String>,
}

/// 探测指定运行时解释器在当前系统上是否可用（Native / NativeLibrary 恒返回 `true`）。
pub fn is_runtime_available(rt: PluginRuntime) -> bool {
    match rt {
        PluginRuntime::Native | PluginRuntime::NativeLibrary => true,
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
            let extra = if allow_extra_bin_dirs { extra_bin_dirs } else { &[] };
            let exe = resolve_native_exe(plugin_dir, main, extra);
            let error = exe.is_none().then(|| format!("未找到可执行入口文件：{main}"));
            ResolvedEntry {
                runtime,
                entry_file: exe.clone(),
                launch_exe: exe,
                launch_prefix_args: Vec::new(),
                error,
            }
        }
        PluginRuntime::NativeLibrary => {
            // 进程内原生动态库组件严禁借助 extra_bin_dirs 逃逸插件目录，且绝不作为子进程启动（launch_exe = None）
            let direct = plugin_dir.join(main);
            let entry_file = direct.is_file().then_some(direct);
            let error = entry_file.is_none().then(|| format!("未找到原生动态库入口：{main}"));
            ResolvedEntry {
                runtime,
                entry_file,
                launch_exe: None,
                launch_prefix_args: Vec::new(),
                error,
            }
        }
        PluginRuntime::Python => resolve_script_entry(
            plugin_dir,
            main,
            runtime,
            find_python_interpreter(),
            "系统 PATH 中未检测到 Python 3 解释器（python / py）",
        ),
        PluginRuntime::Node => resolve_script_entry(
            plugin_dir,
            main,
            runtime,
            find_in_path(&["node"]).map(|p| (p, Vec::new())),
            "系统 PATH 中未检测到 Node.js 运行时（node）",
        ),
    }
}

fn resolve_script_entry(
    plugin_dir: &Path,
    main: &str,
    runtime: PluginRuntime,
    interp: Option<(PathBuf, Vec<String>)>,
    missing_interp: &str,
) -> ResolvedEntry {
    let direct = plugin_dir.join(main);
    let entry_file = direct.is_file().then_some(direct);
    if entry_file.is_none() {
        return ResolvedEntry {
            runtime,
            entry_file: None,
            launch_exe: None,
            launch_prefix_args: Vec::new(),
            error: Some(format!("未找到 {} 入口脚本：{main}", runtime.display_label())),
        };
    }
    match interp {
        Some((exe, prefix)) => ResolvedEntry {
            runtime,
            entry_file,
            launch_exe: Some(exe),
            launch_prefix_args: prefix,
            error: None,
        },
        None => ResolvedEntry {
            runtime,
            entry_file,
            launch_exe: None,
            launch_prefix_args: Vec::new(),
            error: Some(missing_interp.into()),
        },
    }
}

fn find_exe_in_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    #[cfg(windows)]
    if !name.to_ascii_lowercase().ends_with(".exe") {
        let with_exe = dir.join(format!("{name}.exe"));
        if with_exe.is_file() {
            return Some(with_exe);
        }
    }
    None
}

fn resolve_native_exe(
    plugin_dir: &Path,
    main: &str,
    extra_bin_dirs: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(hit) = find_exe_in_dir(plugin_dir, main) {
        return Some(hit);
    }
    // 仅允许单段可执行文件名回退至宿主可执行目录/开发 target 目录（如官方共享 sidecar 二进制）
    let p = Path::new(main);
    if p.components().count() == 1 {
        let file_name = p.file_name()?.to_string_lossy();
        for dir in extra_bin_dirs {
            if let Some(hit) = find_exe_in_dir(dir, file_name.as_ref()) {
                return Some(hit);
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
    if let Some(p) = find_in_path(&["python3", "python"]) {
        return Some((p, vec!["-u".to_string()]));
    }
    None
}

fn is_winapps_python_stub(dir: &Path, name: &str) -> bool {
    let in_winapps = dir.to_string_lossy().to_ascii_lowercase().contains("windowsapps");
    in_winapps
        && matches!(
            name.to_ascii_lowercase().as_str(),
            "python" | "python3" | "python.exe" | "python3.exe"
        )
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    find_in_path_dirs(names, env::split_paths(&path_var))
}

fn find_in_path_dirs<I>(names: &[&str], dirs: I) -> Option<PathBuf>
where
    I: IntoIterator<Item = PathBuf>,
{
    let dir_list: Vec<PathBuf> = dirs.into_iter().collect();
    let mut fallback: Option<PathBuf> = None;
    for name in names {
        for dir in &dir_list {
            // 彻底拒绝 Microsoft Store App Execution Alias 占位桩（WindowsApps\python.exe / python3.exe）
            if is_winapps_python_stub(dir, name) {
                continue;
            }
            let is_winapps = dir.to_string_lossy().to_ascii_lowercase().contains("windowsapps");
            let mut check = |cand: PathBuf| -> Option<PathBuf> {
                if !cand.is_file() {
                    return None;
                }
                if is_winapps {
                    fallback.get_or_insert(cand);
                    return None;
                }
                Some(cand)
            };
            // Windows 下优先匹配 .exe/.cmd/.bat，避免同目录无扩展名 POSIX shell 脚本遮蔽真实可执行文件
            #[cfg(windows)]
            for ext in [".exe", ".cmd", ".bat"] {
                if let Some(hit) = check(dir.join(format!("{name}{ext}"))) {
                    return Some(hit);
                }
            }
            if let Some(hit) = check(dir.join(name)) {
                return Some(hit);
            }
        }
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn find_in_path_completely_rejects_windowsapps_python_stubs() {
        let tmp = TempDir::new().unwrap();
        let winapps = tmp.path().join("Microsoft").join("WindowsApps");
        fs::create_dir_all(&winapps).unwrap();
        fs::write(winapps.join("python"), b"").unwrap();
        fs::write(winapps.join("python.exe"), b"").unwrap();
        fs::write(winapps.join("python3"), b"").unwrap();
        fs::write(winapps.join("python3.exe"), b"").unwrap();

        // 仅存在 WindowsApps 占位桩时必须返回 None，不得回退返回占位桩
        assert_eq!(
            find_in_path_dirs(&["python", "python3"], [winapps.clone()]),
            None
        );

        // 真实 Python 目录位于其后时，应跳过占位桩并命中真实解释器
        let real_py = tmp.path().join("Python312");
        fs::create_dir_all(&real_py).unwrap();
        let real_exe = real_py.join(if cfg!(windows) { "python.exe" } else { "python" });
        fs::write(&real_exe, b"real").unwrap();
        assert_eq!(
            find_in_path_dirs(&["python", "python3"], [winapps, real_py]),
            Some(real_exe)
        );
    }

    #[test]
    fn native_library_runtime_resolves_only_inside_plugin_dir_without_launch_exe() {
        let tmp = TempDir::new().unwrap();
        let plugin_dir = tmp.path().join("miaopic-video-ffmpeg");
        let extra_dir = tmp.path().join("host-bin");
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::create_dir_all(&extra_dir).unwrap();
        fs::write(extra_dir.join("miaopic_video.dll"), b"host").unwrap();

        // 即使 allow_extra_bin_dirs=true，native-library 也不得逃逸插件目录
        let missing = resolve_plugin_entry(
            &plugin_dir,
            "miaopic_video.dll",
            Some(PluginRuntime::NativeLibrary),
            &[extra_dir.clone()],
            true,
        );
        assert_eq!(missing.runtime, PluginRuntime::NativeLibrary);
        assert!(missing.entry_file.is_none());
        assert!(missing.launch_exe.is_none());
        assert!(missing.error.is_some());

        // 插件目录内存在 DLL 时，entry_file 就绪且 launch_exe 仍保持 None
        let dll = plugin_dir.join("miaopic_video.dll");
        fs::write(&dll, b"plugin").unwrap();
        let ok = resolve_plugin_entry(&plugin_dir, "miaopic_video.dll", None, &[extra_dir], false);
        assert_eq!(ok.runtime, PluginRuntime::NativeLibrary);
        assert_eq!(ok.entry_file, Some(dll));
        assert!(ok.launch_exe.is_none());
        assert!(ok.error.is_none());
    }
}
