# 构建环境说明

本机开发时的**必需**环境约束。CI 与其它机器同样适用。

## Rust / C 编译链

`rusqlite` 的 `bundled` 特性需要编译 `sqlite3.c`（约 900 万行预处理输出），
同时 `zstd-sys` / `libwebp-sys` 在 MSVC `lib.exe` 下易触发 `LNK1104`（或 `cl.exe` `D8050`）。
因此 Windows x64 MSVC 统一使用 `clang-cl` + `llvm-lib` + `-msse4.1 -mssse3`。

> 已在仓库根 `.cargo/config.toml` 通过 `*_x86_64_pc_windows_msvc` 自动配置，
> 新开 PowerShell 直接执行 `pnpm --filter @miaopic/core-engine build` 即可，无需每次手输环境变量。
> 如需临时覆盖（如 CI 矩阵），仍可显式设置环境变量：

```powershell
$env:CC = "clang-cl"
$env:AR = "llvm-lib"
$env:CFLAGS = "-msse4.1 -mssse3"
cargo build --manifest-path crates/core-engine/Cargo.toml
```

前置条件：LLVM 已加入 PATH（本机为 `C:\Users\<user>\AppData\Local\Programs\LLVM\bin`）。

## 测试临时目录

DSH 沙箱下 Rust 子进程无法在系统 `%TEMP%` 创建目录（`PermissionDenied`），
`tempfile` 会失败。跑测试时把临时目录指向工作区内：

```powershell
$env:TMP  = "$PWD\.tmp-test"
$env:TEMP = $env:TMP
cargo test --manifest-path crates/core-engine/Cargo.toml
```

##启动脚本见 `apps/desktop/启动-MiaoPic.bat`。

## Windows 自绘安装包构建（v2 Qt 6 + Rust）

项目内置纯 Rust 自绘无边框安装与卸载程序（`v2-qt/crates/installer`，基于 `tiny-skia` + Win32 ClearType + DWM 圆角阴影 + `MIAOPIC_PKG_V1` 单文件自解压载荷）：

```powershell
# 一键完成 Release miaopic-ffi + miaopic-installer + MiaoPic.exe → windeployqt 最小裁剪 → 单文件封装
powershell -NoProfile -ExecutionPolicy Bypass -File v2-qt/scripts/package-win.ps1

# 洁净环境安装、剥离开发变量启动（校验双可变字体 mmap 与引擎心跳）及零残留卸载回归
powershell -NoProfile -ExecutionPolicy Bypass -File v2-qt/scripts/verify-clean-package.ps1
```

输出产物：`v2-qt/dist/MiaoPic-Setup-win-x64.exe`（目标 ≤ 45 MB，免管理员权限安装、随包分发独立 `assets/fonts/` 双可变字体供运行期零拷贝 `mmap`、自带 `Uninstall MiaoPic.exe` 与 HKCU Windows「应用和功能」注册）。

## 已知的风格约定

- 单个 `.rs` / `.ts` / `.vue` 文件不超过 400 行（AGENTS.md 红线 8）。
  测试代码量大时，拆到独立的 `<mod>_tests.rs` 并用
  `#[cfg(test)] #[path = "<mod>_tests.rs"] mod tests;` 引入。
- `#[deny(clippy::all)]` 已开启，测试代码也必须零警告。
