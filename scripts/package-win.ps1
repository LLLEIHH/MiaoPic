<#
.SYNOPSIS
    MiaoPic v3 Windows x64 一键生产打包脚本。
.DESCRIPTION
    执行完整发布流水线：
      1. cargo build --release -p miaopic-ffi -p miaopic-mcp -p miaopic-ai-worker -p miaopic-installer
      2. cmake --preset windows-msvc-release && cmake --build --preset windows-msvc-release --target MiaoPic
      3. windeployqt 最小 Qt 6 Quick 运行时裁剪 + 按需 QML 模块部署（含 QtQuick.Shapes / Qt6Svg）+ 隔离 qt.conf
      4. 打包更纱黑体 UI 简体中文（Sarasa UI SC Regular + SemiBold）与浏览器采集插件（extensions/browser-capture）
      5. 调用 miaopic-installer.exe --pack 生成单文件 MiaoPic-Setup-win-x64.exe
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [string]$QtRoot = "",
    [string]$OutDir = "",
    [int]$MaxInstallerMb = 0
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$global:LASTEXITCODE = 0

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$V3Root = (Resolve-Path (Join-Path $ScriptDir "..")).Path
$ParentRoot = (Resolve-Path (Join-Path $V3Root "..")).Path
$RepoRoot = if (Test-Path -LiteralPath (Join-Path $V3Root "LICENSE")) { $V3Root } else { $ParentRoot }

if ([string]::IsNullOrWhiteSpace($QtRoot)) {
    if (-not [string]::IsNullOrWhiteSpace($env:QT_ROOT) -and (Test-Path $env:QT_ROOT)) {
        $QtRoot = $env:QT_ROOT
    } elseif (Test-Path "C:\Qt\6.8.3\msvc2022_64") {
        $QtRoot = "C:\Qt\6.8.3\msvc2022_64"
    } else {
        throw "未找到 Qt 6 SDK，请通过 -QtRoot 或环境变量 QT_ROOT 指定路径。"
    }
}
$QtBinDir = Join-Path $QtRoot "bin"
$QtQmlDir = Join-Path $QtRoot "qml"
$WinDeployQt = Join-Path $QtBinDir "windeployqt.exe"
if (-not (Test-Path $WinDeployQt)) {
    throw "未找到 windeployqt.exe：$WinDeployQt"
}

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $V3Root "dist"
}
$StageDir = Join-Path $OutDir "win-unpacked"
$SetupExe = Join-Path $OutDir "MiaoPic-Setup-win-x64.exe"
$SetupSha256File = "$SetupExe.sha256"
$PreviewDir = Join-Path $OutDir "installer-preview"

function Invoke-Step {
    param([string]$Title, [scriptblock]$Action)
    Write-Host ""
    Write-Host "==> $Title" -ForegroundColor Cyan
    & $Action
}

function Find-VsInstallPath {
    $vswhere = "C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) {
        foreach ($extra in @(@("-latest", "-prerelease"), @("-latest"))) {
            try {
                $candidate = (& $vswhere @extra -property installationPath 2>$null | Select-Object -First 1)
                if (-not [string]::IsNullOrWhiteSpace($candidate) -and (Test-Path (Join-Path $candidate "VC\Auxiliary\Build\vcvars64.bat"))) {
                    return $candidate.Trim()
                }
            } catch {}
        }
    }

    # 兼容 vswhere 在受限环境或新版 VS (18 / 2026) 返回空的场景
    $roots = @(
        "C:\Program Files\Microsoft Visual Studio",
        "C:\Program Files (x86)\Microsoft Visual Studio"
    )
    $years = @("18", "2026", "2022", "2019")
    $editions = @("Enterprise", "Professional", "Community", "BuildTools")
    foreach ($r in $roots) {
        foreach ($y in $years) {
            foreach ($e in $editions) {
                $cand = Join-Path $r "$y\$e"
                if (Test-Path (Join-Path $cand "VC\Auxiliary\Build\vcvars64.bat")) {
                    return $cand
                }
            }
        }
    }
    return $null
}

function Find-VsDevVars {
    $vsPath = Find-VsInstallPath
    if ([string]::IsNullOrWhiteSpace($vsPath)) {
        throw "未检测到包含 VC++ 工具链的 Visual Studio 安装路径。"
    }
    $vcvars = Join-Path $vsPath "VC\Auxiliary\Build\vcvars64.bat"
    if (-not (Test-Path $vcvars)) {
        throw "未找到 vcvars64.bat：$vcvars"
    }
    return @{ VsPath = $vsPath; VcVars = $vcvars }
}

function Copy-MsvcRuntimeDlls {
    param([string]$DestDir)
    $dllNames = @(
        "vcruntime140.dll",
        "vcruntime140_1.dll",
        "msvcp140.dll",
        "msvcp140_1.dll",
        "msvcp140_2.dll"
    )
    $searchDirs = @()
    $vsPath = Find-VsInstallPath
    if (-not [string]::IsNullOrWhiteSpace($vsPath)) {
        $redistBase = Join-Path $vsPath "VC\Redist\MSVC"
        if (Test-Path $redistBase) {
            $crtDirs = Get-ChildItem -Path $redistBase -Directory -ErrorAction SilentlyContinue |
                Sort-Object Name -Descending |
                ForEach-Object {
                    Get-ChildItem -Path (Join-Path $_.FullName "x64") -Directory -Filter "Microsoft.VC*.CRT" -ErrorAction SilentlyContinue
                }
            foreach ($d in $crtDirs) {
                $searchDirs += $d.FullName
            }
        }
    }
    $searchDirs += "$env:SystemRoot\System32"

    $copied = @()
    foreach ($name in $dllNames) {
        foreach ($dir in $searchDirs) {
            $src = Join-Path $dir $name
            if (Test-Path $src) {
                Copy-Item -Path $src -Destination (Join-Path $DestDir $name) -Force
                $copied += $name
                break
            }
        }
    }
    Write-Host ("  已内置 MSVC CRT 运行时 ({0} 项): {1}" -f $copied.Count, ($copied -join ", "))
}

function Deploy-MinimalQmlModules {
    param([string]$QtQmlRoot, [string]$DestQmlRoot)

    # 与 main.cpp（QQuickStyle::setStyle("Basic")）及所有 QML import 严格对齐，
    # 剔除未使用的 Material / Universal / Fusion / Imagine / FluentWinUI3 / Windows 风格与调试符号。
    $requiredModules = @(
        "QtQml",
        "QtQml\Models",
        "QtQml\WorkerScript",
        "QtQuick",
        "QtQuick\Effects",
        "QtQuick\Shapes",
        "QtQuick\Window",
        "QtQuick\Layouts",
        "QtQuick\Templates",
        "QtQuick\Controls",
        "QtQuick\Controls\impl",
        "QtQuick\Controls\Basic",
        "QtQuick\Controls\Basic\impl",
        "QtQuick\Dialogs",
        "QtQuick\Dialogs\quickimpl"
    )

    $deployedPlugins = @()
    foreach ($mod in $requiredModules) {
        $srcMod = Join-Path $QtQmlRoot $mod
        if (-not (Test-Path $srcMod)) {
            throw "缺少必需的 Qt QML 模块目录：$srcMod"
        }
        $dstMod = Join-Path $DestQmlRoot $mod
        New-Item -ItemType Directory -Force -Path $dstMod | Out-Null

        Get-ChildItem -Path $srcMod -File | ForEach-Object {
            $name = $_.Name
            $ext = $_.Extension.ToLowerInvariant()
            # 跳过 Debug DLL、PDB、静态类型元数据，仅保留 qmldir 与 Release 插件 DLL
            if ($ext -eq ".pdb" -or $ext -eq ".qmltypes" -or $ext -eq ".lib" -or $ext -eq ".prl") {
                return
            }
            if ($ext -eq ".dll" -and $name -cmatch 'd\.dll$') {
                # 仅跳过 Qt Debug DLL（同目录存在对应 Release 兄弟 DLL，或明确匹配 Qt6*/plugin Debug 后缀），
                # 避免误伤以 d 结尾的合法 Release DLL（如 *backend.dll / *shared.dll / Qt6Quick3D.dll）。
                $releaseSibling = Join-Path $srcMod ($name.Substring(0, $name.Length - 5) + ".dll")
                if ((Test-Path -LiteralPath $releaseSibling) -or ($name -cmatch '^(?:Qt6.*|.*plugin)d\.dll$')) {
                    return
                }
            }
            if ($ext -eq ".qml" -and $mod -eq "QtQuick\Controls\Basic") {
                # Qt6QuickControls2Basic.dll 已内置 QML 编译资源（prefer :/qt-project.org/imports/...）
                return
            }
            $dstFile = Join-Path $dstMod $name
            Copy-Item -Path $_.FullName -Destination $dstFile -Force
            if ($ext -eq ".dll") {
                $deployedPlugins += $dstFile
            }
        }
    }
    return $deployedPlugins
}

# -----------------------------------------------------------------------------
# 1. 编译 Release 产物（Rust FFI + 自绘安装器 + Qt 6 Desktop）
# -----------------------------------------------------------------------------
if (-not $SkipBuild) {
    $vs = Find-VsDevVars
    $vendorDir = if (Test-Path -LiteralPath (Join-Path $RepoRoot ".cargo-vendor")) {
        Join-Path $RepoRoot ".cargo-vendor"
    } else {
        Join-Path $ParentRoot ".cargo-vendor"
    }
    $cargoVendorCmd = ""
    if ((Test-Path $vendorDir) -and [string]::IsNullOrWhiteSpace($env:MIAOPIC_NO_VENDOR)) {
        $vendorNorm = $vendorDir.Replace("\", "/")
        $cargoVendorCmd = " --config `"source.crates-io.replace-with='vendored-sources'`" --config `"source.vendored-sources.directory='$vendorNorm'`""
    }

    Invoke-Step "构建 Rust Release (miaopic-ffi + miaopic-mcp + miaopic-ai-worker + 精简 miaopic-installer stub + dev-tools 打包器)" {
        # 通过 vcvars64.bat 初始化 link.exe 与 rc.exe，确保 VS 2026 / 受限环境下均可正常链接并嵌入安装器图标清单
        $cargoCmd = "set VSLANG=1033 && call `"$($vs.VcVars)`" && cd /d `"$V3Root`" && cargo build --release -p miaopic-ffi -p miaopic-mcp -p miaopic-ai-worker -p miaopic-installer$cargoVendorCmd"
        & cmd.exe /c $cargoCmd
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release 失败（退出码 $LASTEXITCODE）。"
        }
        New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
        Copy-Item -Path (Join-Path $V3Root "target\release\miaopic-installer.exe") -Destination (Join-Path $OutDir "miaopic-installer-stub.exe") -Force

        # 启用 dev-tools 特性单独构建打包器/预览截图工具，使随安装包分发的 stub 与卸载程序零 png/walkdir 依赖
        $packerCmd = "set VSLANG=1033 && call `"$($vs.VcVars)`" && cd /d `"$V3Root`" && cargo build --release -p miaopic-installer --features dev-tools$cargoVendorCmd"
        & cmd.exe /c $packerCmd
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release -p miaopic-installer --features dev-tools 失败（退出码 $LASTEXITCODE）。"
        }
        Copy-Item -Path (Join-Path $V3Root "target\release\miaopic-installer.exe") -Destination (Join-Path $OutDir "miaopic-installer-packer.exe") -Force
        Copy-Item -Path (Join-Path $OutDir "miaopic-installer-stub.exe") -Destination (Join-Path $V3Root "target\release\miaopic-installer.exe") -Force
    }

    Invoke-Step "构建 Qt 6 Release (windows-msvc-release / MiaoPic.exe)" {
        # 强制英文 VSLANG=1033 并执行 --clean-first，避免中文 MSVC /showIncludes 导致头文件变更后增量 .obj ABI 错配
        $cmdLine = "set VSLANG=1033 && call `"$($vs.VcVars)`" && cd /d `"$V3Root`" && cmake --preset windows-msvc-release -DMIAOPIC_BUILD_TESTS=OFF -DMIAOPIC_SKIP_CARGO_BUILD=ON && cmake --build --preset windows-msvc-release --clean-first --target MiaoPic"
        & cmd.exe /c $cmdLine
        if ($LASTEXITCODE -ne 0) {
            throw "cmake Release 构建失败（退出码 $LASTEXITCODE）。"
        }
    }
}

$AppExeSrc = Join-Path $V3Root "build\windows-msvc-release\apps\desktop-qt\MiaoPic.exe"
$VideoDllSrc = Join-Path $V3Root "build\windows-msvc-release\apps\desktop-qt\miaopic_video.dll"
$FfmpegBinDir = Join-Path $V3Root "third_party\ffmpeg-win64\bin"
$FfiDllSrc = Join-Path $V3Root "target\release\miaopic_ffi.dll"
$McpExeSrc = Join-Path $V3Root "target\release\miaopic-mcp.exe"
$AiWorkerExeSrc = Join-Path $V3Root "target\release\miaopic-ai-worker.exe"
$InstallerStub = Join-Path $OutDir "miaopic-installer-stub.exe"
if (-not (Test-Path $InstallerStub)) {
    $InstallerStub = Join-Path $V3Root "target\release\miaopic-installer.exe"
}
$InstallerPacker = Join-Path $OutDir "miaopic-installer-packer.exe"
if (-not (Test-Path $InstallerPacker)) {
    $InstallerPacker = $InstallerStub
}

foreach ($req in @($AppExeSrc, $VideoDllSrc, $FfiDllSrc, $McpExeSrc, $AiWorkerExeSrc, $InstallerStub, $InstallerPacker)) {
    if (-not (Test-Path $req)) {
        throw "缺少必需构建产物：$req"
    }
}

# -----------------------------------------------------------------------------
# 2. 组装干净的 staging 目录并执行 windeployqt 最小裁剪
# -----------------------------------------------------------------------------
Invoke-Step "准备部署目录并复制核心程序与外部资源" {
    if (Test-Path $StageDir) {
        Remove-Item -Recurse -Force $StageDir
    }
    New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

    Copy-Item -Path $AppExeSrc -Destination (Join-Path $StageDir "MiaoPic.exe") -Force
    Copy-Item -Path $VideoDllSrc -Destination (Join-Path $StageDir "miaopic_video.dll") -Force
    Copy-Item -Path $FfiDllSrc -Destination (Join-Path $StageDir "miaopic_ffi.dll") -Force
    Copy-Item -Path $McpExeSrc -Destination (Join-Path $StageDir "miaopic-mcp.exe") -Force
    Copy-Item -Path $AiWorkerExeSrc -Destination (Join-Path $StageDir "miaopic-ai-worker.exe") -Force

    # 部署 5 个纯 LGPL FFmpeg 核心运行时 DLL（全格式视频硬/软解、精确逐帧与缩略图抽帧）
    $ffmpegPatterns = @("avcodec-*.dll", "avformat-*.dll", "avutil-*.dll", "swscale-*.dll", "swresample-*.dll")
    $ffmpegCopied = @()
    foreach ($pat in $ffmpegPatterns) {
        $hits = @(Get-ChildItem -Path $FfmpegBinDir -Filter $pat -File -ErrorAction SilentlyContinue)
        if ($hits.Count -eq 0) {
            throw "缺少 FFmpeg LGPL 运行时库 ($pat)，请先运行 scripts/fetch-ffmpeg-win.ps1"
        }
        foreach ($dll in $hits) {
            Copy-Item -Path $dll.FullName -Destination (Join-Path $StageDir $dll.Name) -Force
            $ffmpegCopied += $dll.Name
        }
    }
    Write-Host ("  已内置 FFmpeg LGPL 运行时 ({0} 项): {1}" -f $ffmpegCopied.Count, ($ffmpegCopied -join ", "))

    # 部署浏览器采集插件（Chrome / Edge / Firefox MV3 源码与打包产物，供用户直接加载）
    $browserExtSrc = Join-Path $V3Root "extensions\browser-capture"
    if (Test-Path $browserExtSrc) {
        $extBuildScript = Join-Path $browserExtSrc "scripts\build.mjs"
        if ((Test-Path -LiteralPath $extBuildScript) -and (Get-Command node -ErrorAction SilentlyContinue)) {
            & node $extBuildScript
            if ($LASTEXITCODE -ne 0) {
                throw "浏览器采集插件构建脚本失败（退出码 $LASTEXITCODE）。"
            }
        }
        $dstExtParent = Join-Path $StageDir "extensions"
        $dstExtDir = Join-Path $dstExtParent "browser-capture"
        New-Item -ItemType Directory -Force -Path $dstExtParent | Out-Null
        Copy-Item -Path $browserExtSrc -Destination $dstExtDir -Recurse -Force
        $dstExtTests = Join-Path $dstExtDir "tests"
        if (Test-Path -LiteralPath $dstExtTests) {
            Remove-Item -Recurse -Force -LiteralPath $dstExtTests
        }
    }

    # 自动刷新第三方开源版权与 Apache NOTICE 保留声明（GPL-3.0 第 7 条义务）
    & (Join-Path $ScriptDir "generate-third-party-notices.ps1")
    if ($LASTEXITCODE -ne 0) {
        throw "generate-third-party-notices.ps1 执行失败。"
    }

    # 部署 GPL-3.0 发版合规三件套（LICENSE + COPYING + THIRD_PARTY_NOTICES.md）
    $licenseSrc = Join-Path $RepoRoot "LICENSE"
    if (-not (Test-Path $licenseSrc)) {
        throw "缺少根目录 LICENSE（GNU GPL-3.0 正文）！"
    }
    Copy-Item -Path $licenseSrc -Destination (Join-Path $StageDir "LICENSE") -Force

    $copyingSrc = Join-Path $RepoRoot "COPYING"
    if (Test-Path $copyingSrc) {
        Copy-Item -Path $copyingSrc -Destination (Join-Path $StageDir "COPYING") -Force
    } else {
        Copy-Item -Path $licenseSrc -Destination (Join-Path $StageDir "COPYING") -Force
    }

    $noticesSrc = Join-Path $V3Root "THIRD_PARTY_NOTICES.md"
    if (-not (Test-Path $noticesSrc)) {
        throw "缺少 v3/THIRD_PARTY_NOTICES.md！"
    }
    Copy-Item -Path $noticesSrc -Destination (Join-Path $StageDir "THIRD_PARTY_NOTICES.md") -Force

    # 若存在非空官方扩展插件目录则一并部署（EXIF/AI 已内置，不再依赖官方 sidecar 插件）
    $officialPluginsSrc = Join-Path $V3Root "plugins-official"
    if ((Test-Path $officialPluginsSrc) -and ((Get-ChildItem -Path $officialPluginsSrc -Force | Measure-Object).Count -gt 0)) {
        Copy-Item -Path $officialPluginsSrc -Destination (Join-Path $StageDir "plugins-official") -Recurse -Force
    }

    # 仅部署 v3 运行期核心使用的更纱黑体 UI 简体中文（Sarasa UI SC Regular + SemiBold）及 OFL 许可证
    $srcFontsDir = Join-Path $V3Root "assets\fonts"
    $srcSarasaDir = Join-Path $srcFontsDir "Sarasa UI"
    $dstFonts = Join-Path $StageDir "assets\fonts"
    $dstSarasa = Join-Path $dstFonts "Sarasa UI"
    New-Item -ItemType Directory -Force -Path $dstSarasa | Out-Null
    $requiredSarasaFonts = @("SarasaUiSC-Regular.ttf", "SarasaUiSC-SemiBold.ttf")
    $totalFontBytes = 0L
    foreach ($fontName in $requiredSarasaFonts) {
        $fontPath = Join-Path $srcSarasaDir $fontName
        if (-not (Test-Path -LiteralPath $fontPath)) {
            throw "未在 $srcSarasaDir 中找到必需的内置字体文件：$fontName"
        }
        Copy-Item -Path $fontPath -Destination (Join-Path $dstSarasa $fontName) -Force
        $totalFontBytes += (Get-Item -LiteralPath $fontPath).Length
    }
    $oflFile = Join-Path $srcFontsDir "OFL.txt"
    if (Test-Path $oflFile) {
        Copy-Item -Path $oflFile -Destination (Join-Path $dstFonts "OFL.txt") -Force
    }
    Write-Host ("  已打包内置字体: {0} ({1:N2} MB)" -f ($requiredSarasaFonts -join ", "), ($totalFontBytes / 1MB))

    Copy-MsvcRuntimeDlls -DestDir $StageDir
}

Invoke-Step "运行 windeployqt 并按需裁剪最小 Qt 6 运行时" {
    $qmlPluginDlls = Deploy-MinimalQmlModules -QtQmlRoot $QtQmlDir -DestQmlRoot (Join-Path $StageDir "qml")

    $oldPath = $env:PATH
    $env:PATH = "$QtBinDir;$oldPath"
    try {
        # 对主程序与所有已部署的 QML 插件 DLL 执行 windeployqt，自动补全传递依赖 DLL
        $deployTargets = @((Join-Path $StageDir "MiaoPic.exe")) + $qmlPluginDlls
        & $WinDeployQt `
            --release `
            --no-translations `
            --no-opengl-sw `
            --no-system-d3d-compiler `
            --no-system-dxc-compiler `
            --no-compiler-runtime `
            --dir $StageDir `
            @deployTargets
        if ($LASTEXITCODE -ne 0) {
            throw "windeployqt 失败（退出码 $LASTEXITCODE）。"
        }
    } finally {
        $env:PATH = $oldPath
    }

    # 确保 MIcon.qml（data:image/svg+xml）所需的 SVG 图像插件与 Qt6Svg.dll 随包部署
    $dstImgFmt = Join-Path $StageDir "imageformats"
    New-Item -ItemType Directory -Force -Path $dstImgFmt | Out-Null
    $dstQsvg = Join-Path $dstImgFmt "qsvg.dll"
    $srcQsvg = Join-Path $QtRoot "plugins\imageformats\qsvg.dll"
    if (-not (Test-Path $dstQsvg)) {
        if (-not (Test-Path $srcQsvg)) {
            throw "缺少必需的 SVG 图像插件：$srcQsvg"
        }
        Copy-Item -Path $srcQsvg -Destination $dstQsvg -Force
    }
    $dstQt6Svg = Join-Path $StageDir "Qt6Svg.dll"
    $srcQt6Svg = Join-Path $QtBinDir "Qt6Svg.dll"
    if (-not (Test-Path $dstQt6Svg)) {
        if (-not (Test-Path $srcQt6Svg)) {
            throw "缺少必需的 Qt6Svg.dll：$srcQt6Svg"
        }
        Copy-Item -Path $srcQt6Svg -Destination $dstQt6Svg -Force
    }

    # 裁剪 Release 运行期不需要的调试、网络 TLS、触控台与多余图像解码插件
    # （全格式解码、白板超清 LOD、吸管与剪贴板均已迁移至 Rust miaopic-core 直出，仅保留 qsvg.dll 供 MIcon.qml）
    $pruneDirs = @(
        "qmltooling",
        "tls",
        "networkinformation",
        "generic",
        "iconengines"
    )
    foreach ($d in $pruneDirs) {
        $p = Join-Path $StageDir $d
        if (Test-Path $p) {
            Remove-Item -Recurse -Force $p
        }
    }
    $pruneFiles = @(
        "imageformats\qgif.dll",
        "imageformats\qicns.dll",
        "imageformats\qico.dll",
        "imageformats\qjpeg.dll",
        "imageformats\qtga.dll",
        "imageformats\qtiff.dll",
        "imageformats\qwbmp.dll",
        "imageformats\qwebp.dll"
    )
    foreach ($f in $pruneFiles) {
        $p = Join-Path $StageDir $f
        if (Test-Path $p) {
            Remove-Item -Force $p
        }
    }

    # 锁定运行期 Qt 查找路径至安装目录自身，彻底隔绝宿主机 Qt SDK 干扰
    $qtConf = "[Paths]`r`nPrefix = .`r`nPlugins = .`r`nQmlImports = qml`r`n"
    [System.IO.File]::WriteAllText((Join-Path $StageDir "qt.conf"), $qtConf, [System.Text.UTF8Encoding]::new($false))
}

Invoke-Step "执行 GPL-3.0 发版合规三件套与暂存区违禁文件终审" {
    # 严禁将仅用于开发/单测夹具的 miaopic_codec_reference.dll 打包进生产 staging / codecs-l3/
    $devRefHit = Get-ChildItem -Path $StageDir -Recurse -File -Filter "miaopic_codec_reference.dll" -ErrorAction SilentlyContinue
    if ($null -ne $devRefHit) {
        throw "发版暂存区禁止携带开发测试夹具 miaopic_codec_reference.dll：$($devRefHit.FullName)"
    }
    & (Join-Path $ScriptDir "audit-gpl3-licenses.ps1") -StageDir $StageDir
    if ($LASTEXITCODE -ne 0) {
        throw "发版暂存区 GPL-3.0 合规终审未通过，已阻断打包！"
    }
}

# -----------------------------------------------------------------------------
# 3. 封装单文件自绘安装包 MiaoPic-Setup-win-x64.exe
# -----------------------------------------------------------------------------
Invoke-Step "封装单文件自绘安装包 (miaopic-installer --pack)" {
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    if (Test-Path $SetupExe) {
        Remove-Item -Force $SetupExe
    }
    $proc = Start-Process -FilePath $InstallerPacker -ArgumentList @("--pack", "`"$StageDir`"", "`"$SetupExe`"", "--stub", "`"$InstallerStub`"") -Wait -PassThru
    $packLog = [System.IO.Path]::ChangeExtension($SetupExe, ".pack.txt")
    if (Test-Path $packLog) {
        Write-Host "  打包日志: $(Get-Content $packLog -Raw)"
    }
    if ($proc.ExitCode -ne 0 -or -not (Test-Path $SetupExe)) {
        throw "miaopic-installer --pack 失败（退出码 $($proc.ExitCode)）。"
    }

    # 计算单文件安装包 SHA-256 校验值并写出 .sha256 供 GitHub Releases 与自动更新器强校验
    $packSha256 = (Get-FileHash -LiteralPath $SetupExe -Algorithm SHA256).Hash.ToLowerInvariant()
    $sha256Line = "{0}  {1}`n" -f $packSha256, (Split-Path -Leaf $SetupExe)
    [System.IO.File]::WriteAllText($SetupSha256File, $sha256Line, [System.Text.UTF8Encoding]::new($false))
    Write-Host "  安装包 SHA-256: $packSha256 -> $SetupSha256File"

    # 生成 4 张高分安装界面预览图供视觉验收
    $prevProc = Start-Process -FilePath $InstallerPacker -ArgumentList @("--preview-screenshots", "`"$PreviewDir`"") -Wait -PassThru
    if ($prevProc.ExitCode -ne 0) {
        Write-Warning "生成安装器预览截图失败（退出码 $($prevProc.ExitCode)），跳过。"
    }
}

# -----------------------------------------------------------------------------
# 4. 体积报告与红线校验
# -----------------------------------------------------------------------------
$stageFiles = Get-ChildItem -Path $StageDir -Recurse -File
$stageBytes = ($stageFiles | Measure-Object Length -Sum).Sum
$setupBytes = (Get-Item $SetupExe).Length
$setupSha256 = (Get-FileHash -LiteralPath $SetupExe -Algorithm SHA256).Hash.ToLowerInvariant()
$setupMb = [math]::Round($setupBytes / 1MB, 2)
$stageMb = [math]::Round($stageBytes / 1MB, 2)

Write-Host ""
Write-Host "================ 打包摘要 ================" -ForegroundColor Green
Write-Host ("  Staging 目录 : {0} ({1} 文件, {2:N2} MB)" -f $StageDir, $stageFiles.Count, $stageMb)
Write-Host ("  单文件安装包 : {0} ({1:N2} MB)" -f $SetupExe, $setupMb)
Write-Host ("  SHA-256 摘要 : {0} ({1})" -f $setupSha256, $SetupSha256File)
if ($MaxInstallerMb -gt 0) {
    Write-Host ("  体积红线目标 : <= {0} MB" -f $MaxInstallerMb)
} else {
    Write-Host "  体积红线目标 : 不限（已启用内置全格式视频播放引擎）"
}
Write-Host "==========================================" -ForegroundColor Green

if ($MaxInstallerMb -gt 0 -and $setupMb -gt $MaxInstallerMb) {
    throw "安装包体积 ${setupMb} MB 超出目标上限 ${MaxInstallerMb} MB！"
}
