# GEMINI.md — MiaoPic 项目规则

## 构建阻塞时优雅关闭 MiaoPic.exe

- **允许自动关闭**：执行编译、拷贝 `miaopic_ffi.dll` 或链接 `MiaoPic.exe` 时，若因进程占用导致阻塞（如 `LNK1104` 或 `Permission denied`），可直接关闭当前工作区对应的运行中 `MiaoPic.exe` 后再重试构建，无需停下等待用户手动关闭。
- **必须优雅关闭（发送 `WM_CLOSE`）**：仅允许通过正常窗口关闭方式触发应用退出链路（`Main.qml::onClosing` → `AppCoordinator::teardown()`），确保白板脏补丁刷盘、SQLite WAL checkpoint 完成并正常释放 `.miaopic-lock`：
  - 优先使用 PowerShell `CloseMainWindow()` 并等待退出（最长等待约 10 秒）；也可使用**不带 `/F`** 的 `taskkill /PID <pid>`。
  - 若独立白板窗口（`BoardWindow`）处于打开状态，首次 `CloseMainWindow()` 可能仅关闭白板窗而主进程仍在运行；若短暂等待后进程未退出，可再调用一次 `CloseMainWindow()` 关闭主窗口并继续等待退出。
  - 参考命令（PowerShell 5.1）：
    ```powershell
    $procs = Get-Process MiaoPic -ErrorAction SilentlyContinue
    foreach ($p in $procs) {
        for ($i = 0; $i -lt 2 -and -not $p.HasExited; $i++) {
            $null = $p.CloseMainWindow()
            if ($p.WaitForExit(5000)) { break }
            $p.Refresh()
        }
    }
    ```
- **严禁强杀进程**：**绝对禁止**对 `MiaoPic.exe` 使用 `Stop-Process -Force`、`taskkill /F` 或其他强制终止手段，避免跳过清理流程导致素材库被 `.miaopic-lock` 锁定。
- **超时兜底**：若优雅关闭超时（约 10 秒内进程仍未退出，例如窗口无响应或无主窗口句柄），应立即停止构建并告知用户手动关闭，不可升级为强杀。
