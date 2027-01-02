<#
.SYNOPSIS
    自动解析 v3/Cargo.lock 与 .cargo-vendor，生成满足 GPL-3.0 第 7 条义务的 v3/THIRD_PARTY_NOTICES.md。
#>
[CmdletBinding()]
param(
    [string]$OutPath = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$V3Root = (Resolve-Path (Join-Path $ScriptDir "..")).Path
$ParentRoot = (Resolve-Path (Join-Path $V3Root "..")).Path
$RepoRoot = if (Test-Path -LiteralPath (Join-Path $V3Root "LICENSE")) { $V3Root } else { $ParentRoot }
$VendorDir = if (Test-Path -LiteralPath (Join-Path $RepoRoot ".cargo-vendor")) {
    Join-Path $RepoRoot ".cargo-vendor"
} else {
    Join-Path $ParentRoot ".cargo-vendor"
}
$LockFile = Join-Path $V3Root "Cargo.lock"
if ([string]::IsNullOrWhiteSpace($OutPath)) {
    $OutPath = Join-Path $V3Root "THIRD_PARTY_NOTICES.md"
}

if (-not (Test-Path $LockFile)) {
    throw "未找到 Cargo.lock: $LockFile"
}

$workspaceCrates = @(
    "miaopic-codec-abi",
    "miaopic-codec-reference",
    "miaopic-core",
    "miaopic-ai",
    "miaopic-ai-worker",
    "miaopic-mcp",
    "miaopic-ffi",
    "miaopic-plugin-sdk",
    "miaopic-installer"
)

# 解析 Cargo.lock 中所有 [[package]] 区块
$lockText = Get-Content -Path $LockFile -Raw -Encoding UTF8
$pkgBlocks = [regex]::Split($lockText, '(?m)^\[\[package\]\]\s*$') | Select-Object -Skip 1

$crates = New-Object System.Collections.Generic.List[object]
$seenKeys = New-Object System.Collections.Generic.HashSet[string]
$cargoHome = if (-not [string]::IsNullOrWhiteSpace($env:CARGO_HOME)) {
    $env:CARGO_HOME
} else {
    Join-Path $env:USERPROFILE ".cargo"
}
$registrySrcRoot = Join-Path $cargoHome "registry\src"
$registryIndexDirs = @()
if (Test-Path -LiteralPath $registrySrcRoot) {
    $registryIndexDirs = @(Get-ChildItem -LiteralPath $registrySrcRoot -Directory -ErrorAction SilentlyContinue | Select-Object -ExpandProperty FullName)
}

foreach ($block in $pkgBlocks) {
    $nameM = [regex]::Match($block, '(?m)^name\s*=\s*"([^"]+)"')
    $verM  = [regex]::Match($block, '(?m)^version\s*=\s*"([^"]+)"')
    if (-not $nameM.Success -or -not $verM.Success) { continue }
    $name = $nameM.Groups[1].Value
    $ver  = $verM.Groups[1].Value
    $hasSource = [regex]::IsMatch($block, '(?m)^source\s*=\s*"')
    if (-not $hasSource -or ($workspaceCrates -contains $name)) { continue }
    $key = "$name@$ver"
    if (-not $seenKeys.Add($key)) { continue }

    # 优先匹配精确版本目录（vendor 多版本场景如 foo-1.2.3），其次校验 .cargo-vendor/foo 版本一致，最后回退本地 Cargo registry 源码缓存
    $crateDir = ""
    $versionedVendorDir = Join-Path $VendorDir "$name-$ver"
    $plainVendorDir = Join-Path $VendorDir $name
    if (Test-Path -LiteralPath (Join-Path $versionedVendorDir "Cargo.toml")) {
        $crateDir = $versionedVendorDir
    } elseif (Test-Path -LiteralPath (Join-Path $plainVendorDir "Cargo.toml")) {
        $plainText = Get-Content -Path (Join-Path $plainVendorDir "Cargo.toml") -Raw -Encoding UTF8
        $plainVerM = [regex]::Match($plainText, '(?m)^version\s*=\s*"([^"]+)"')
        if (-not $plainVerM.Success -or $plainVerM.Groups[1].Value -eq $ver) {
            $crateDir = $plainVendorDir
        }
    }
    if ([string]::IsNullOrEmpty($crateDir)) {
        foreach ($idxDir in $registryIndexDirs) {
            $candDir = Join-Path $idxDir "$name-$ver"
            if (Test-Path -LiteralPath (Join-Path $candDir "Cargo.toml")) {
                $crateDir = $candDir
                break
            }
        }
    }

    $license = "See upstream crate metadata"
    $repo = ""
    $noticeText = ""

    if (Test-Path $crateDir) {
        $tomlPath = Join-Path $crateDir "Cargo.toml"
        if (Test-Path $tomlPath) {
            $toml = Get-Content -Path $tomlPath -Raw -Encoding UTF8
            $licM = [regex]::Match($toml, '(?m)^license\s*=\s*"([^"]+)"')
            if ($licM.Success) {
                $license = $licM.Groups[1].Value.Trim()
            } else {
                $licFileM = [regex]::Match($toml, '(?m)^license-file\s*=\s*"([^"]+)"')
                if ($licFileM.Success) {
                    $license = "File: $($licFileM.Groups[1].Value.Trim())"
                }
            }
            $repoM = [regex]::Match($toml, '(?m)^repository\s*=\s*"([^"]+)"')
            if ($repoM.Success) {
                $repo = $repoM.Groups[1].Value.Trim()
            }
        }

        # 依据 GPL-3.0 §7 与 Apache-2.0 §4(d) 提取并保留上游 NOTICE 通知正文
        $noticeCandidates = @(
            "NOTICE", "NOTICE.txt", "NOTICE.md", "NOTICE-APACHE", "COPYRIGHT"
        )
        foreach ($cand in $noticeCandidates) {
            $np = Join-Path $crateDir $cand
            if (Test-Path -LiteralPath $np -PathType Leaf) {
                $rawNotice = (Get-Content -Path $np -Raw -Encoding UTF8).Trim()
                if (-not [string]::IsNullOrWhiteSpace($rawNotice)) {
                    $noticeText = $rawNotice
                    break
                }
            }
        }
    }

    $crates.Add([pscustomobject]@{
        Name    = $name
        Version = $ver
        License = $license
        Repo    = $repo
        Notice  = $noticeText
    })
}

$sortedCrates = $crates | Sort-Object Name, Version
$noticeCrates = @($sortedCrates | Where-Object { -not [string]::IsNullOrWhiteSpace($_.Notice) })

$sb = New-Object System.Text.StringBuilder
$null = $sb.AppendLine("# MiaoPic v3 Third-Party Notices & Open-Source Attribution")
$null = $sb.AppendLine()
$null = $sb.AppendLine("> 本文档由 ``v3/scripts/generate-third-party-notices.ps1`` 基于 ``v3/Cargo.lock`` 与 ``.cargo-vendor`` 自动生成，用于履行 **GNU GPL-3.0 第 7 条** 及上游 ``Apache-2.0``（含 ``NOTICE`` 保留）、``MIT``、``BSD``、``IJG``、``Zlib``、``MPL-2.0``、``CC0-1.0``、``SIL OFL-1.1`` 原始版权声明义务。")
$null = $sb.AppendLine()
$null = $sb.AppendLine("## 1. 主程序分发许可声明（GNU GPL-3.0）")
$null = $sb.AppendLine()
$null = $sb.AppendLine("- **主程序官方发布包**：完整遵循 **GNU General Public License v3.0**（见随包分发的 ``LICENSE`` 与 ``COPYING``）。当官方二进制组合链接了 Qt 6 中仅按 ``GPL-3.0-only`` 发布的模块（例如 ``Qt6ShaderTools``）时，组合二进制整体按 **``GPL-3.0-only``** 条款分发；MiaoPic 自研 Rust 核心 crate 源码保留 ``GPL-3.0-or-later`` 兼容性（全动态链接 ``LGPL-3.0`` Qt6 模块时可按 ``GPL-3.0-or-later`` 分发）。")
$null = $sb.AppendLine("- **GPL-3.0 合规红线**：本分发包**零** ``AGPL-3.0`` 与 ``GPL-2.0-only`` 内存级链接依赖，**零**非自由商业 ICC 文件（``GRACoL2013`` / ``ISOcoated_v2`` / ``RSWOP``），**零**微软 ``WindowsCodecs.dll`` 与 Ghostscript 二进制。")
$null = $sb.AppendLine()
$null = $sb.AppendLine("## 2. 框架、自由资产、系统豁免与外置扩展合规说明")
$null = $sb.AppendLine()
$null = $sb.AppendLine("| 组件 / 层级 | 许可证（SPDX） | 合规与分发边界说明 |")
$null = $sb.AppendLine("| :--- | :--- | :--- |")
$null = $sb.AppendLine("| **Qt 6 (Quick / Gui / Core / Svg / ShaderTools)** | ``LGPL-3.0-only`` / ``GPL-3.0-only`` | 动态链接最小裁剪运行时；仅保留 ``qsvg.dll`` 与 ``qico.dll``，已裁剪全部冗余 Qt 图像格式解码插件 |")
$null = $sb.AppendLine("| **FFmpeg (avcodec / avformat / avutil / swscale / swresample)** | ``LGPL-2.1-or-later`` | 不随主安装包分发；以插件商店独立可选包 ``miaopic-video-ffmpeg`` 按需热加载，纯 LGPL 共享运行时（不含 GPL-2.0-only 编码器），提供全格式视频解码、硬件加速、精确逐帧与缩略图抽帧 |")
$null = $sb.AppendLine("| **Sonic (waywardgeek/sonic)** | ``Apache-2.0`` | 随独立视频插件 ``miaopic-video-ffmpeg``（``miaopic_video.dll``）分发，用于 0.25x–3.0x 倍速播放时保持自然音高 |")
$null = $sb.AppendLine("| **CGATS001Compat-v2-micro.icc** | ``CC0-1.0`` | 唯一随包内置的公有领域自由 CMYK 兜底 ICC（约 8.3 KB）；商业印刷 ICC 仅在运行期只读扫描系统目录或由用户本地导入 |")
$null = $sb.AppendLine("| **Noto Sans SC (Variable Font)** | ``OFL-1.1`` | 内置开源中文字体（随包保留 ``assets/fonts/OFL.txt``） |")
$null = $sb.AppendLine("| **L2 系统原生硬解（Windows WIC / macOS ImageIO）** | System Library Exception (GPL-3.0 §1) | 仅调用操作系统自带接口（如 ``.jxr`` / 系统硬解 HEIC），绝不将系统 DLL 打包进安装程序 |")
$null = $sb.AppendLine("| **L3 可选常驻动态插件（``codecs-l3/``）** | ``GPL-3.0-or-later`` / ``BSD-*`` / ``LGPL-2.1-only`` / ``LGPL-3.0-or-later`` | 宿主内存托管 C ABI v2，加载前执行运行期 SPDX 门禁拒绝任何 AGPL/GPL-2.0-only 动态库；``libheif`` 作为独立可选专利隔离扩展包解耦提供构建脚本 |")
$null = $sb.AppendLine("| **L4 本机 Ghostscript（无预览纯文本 ``.eps``）** | 外部独立进程（不随包分发） | 严守 FSF 独立进程边界：不打包 ``gswin64c.exe`` / ``gsdll64.dll``，不链接 ``libgs``，仅通过 ``stdin/stdout`` CLI 管道调用用户本机已安装程序 |")
$null = $sb.AppendLine()
$null = $sb.AppendLine("## 3. 活跃 Rust 第三方依赖清单（共 $($sortedCrates.Count) 项，源自 ``v3/Cargo.lock``）")
$null = $sb.AppendLine()
$null = $sb.AppendLine("| Crate | Version | License (SPDX) |")
$null = $sb.AppendLine("| :--- | :--- | :--- |")
foreach ($c in $sortedCrates) {
    $licEsc = $c.License.Replace("|", "\|")
    $null = $sb.AppendLine("| ``$($c.Name)`` | ``$($c.Version)`` | ``$licEsc`` |")
}
$null = $sb.AppendLine()
$null = $sb.AppendLine("## 4. 上游 NOTICE / COPYRIGHT 原文保留（GPL-3.0 §7 / Apache-2.0 §4(d)，共 $($noticeCrates.Count) 项）")
$null = $sb.AppendLine()

foreach ($nc in $noticeCrates) {
    $null = $sb.AppendLine("### ``$($nc.Name)`` $($nc.Version) ($($nc.License))")
    $null = $sb.AppendLine()
    $null = $sb.AppendLine("``````text")
    $null = $sb.AppendLine($nc.Notice)
    $null = $sb.AppendLine("``````")
    $null = $sb.AppendLine()
}

[System.IO.File]::WriteAllText($OutPath, $sb.ToString(), [System.Text.UTF8Encoding]::new($false))
Write-Host "已生成 THIRD_PARTY_NOTICES.md: $OutPath（$($sortedCrates.Count) 个活跃 crate，保留 $($noticeCrates.Count) 份上游 NOTICE/COPYRIGHT 原文）" -ForegroundColor Green
