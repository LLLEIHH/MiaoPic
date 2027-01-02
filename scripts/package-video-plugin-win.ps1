<#
.SYNOPSIS
    打包 MiaoPic 插件商店官方视频引擎插件 `miaopic-video-ffmpeg` (.mplugin) 并生成 registry.json 片段。
.DESCRIPTION
    流水线：
      1. 编译 Release 版 `miaopic_video.dll`（纯 C ABI v2 + Sonic + WASAPI，链接本地 FFmpeg 8.1 LGPL SDK）
      2. 组装干净的插件目录（manifest.json + miaopic_video.dll + 5 个 LGPL FFmpeg DLL + LICENSE + THIRD_PARTY_NOTICES.md）
      3. 使用标准 Deflate ZIP 打包为 `dist/miaopic-video-ffmpeg-v<Version>-win-x64.mplugin`
      4. 校验压缩包（<= 128 MB）与解压总体积（<= 256 MB），计算 SHA-256 并输出可直接并入
         `LLLEIHH/MiaoPic-Plugins/registry.json` 的 JSON 片段。
#>
[CmdletBinding()]
param(
    [string]$Version = "1.1.0",
    [string]$ReleaseTag = "",
    [string]$MinAppVersion = ">=1.0.3",
    [string]$OutDir = "",
    [switch]$SkipBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$global:LASTEXITCODE = 0

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$V3Root = (Resolve-Path (Join-Path $ScriptDir "..")).Path
$ParentRoot = (Resolve-Path (Join-Path $V3Root "..")).Path
$RepoRoot = if (Test-Path -LiteralPath (Join-Path $V3Root "LICENSE")) { $V3Root } else { $ParentRoot }

$PluginId = "miaopic-video-ffmpeg"
if ([string]::IsNullOrWhiteSpace($ReleaseTag)) {
    $ReleaseTag = "$PluginId-v$Version"
}
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $V3Root "dist"
}
$StageRoot = Join-Path $OutDir "video-plugin-stage"
$StagePluginDir = Join-Path $StageRoot $PluginId
$PackageFileName = "$PluginId-v$Version-win-x64.mplugin"
$PackagePath = Join-Path $OutDir $PackageFileName
$PackageShaPath = "$PackagePath.sha256"
$RegistrySnippetPath = Join-Path $OutDir "$PluginId-registry-entry.json"
$FfmpegRoot = Join-Path $V3Root "third_party\ffmpeg-win64"
$FfmpegBinDir = Join-Path $FfmpegRoot "bin"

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
    foreach ($r in @("C:\Program Files\Microsoft Visual Studio", "C:\Program Files (x86)\Microsoft Visual Studio")) {
        foreach ($y in @("18", "2026", "2022", "2019")) {
            foreach ($e in @("Enterprise", "Professional", "Community", "BuildTools")) {
                $cand = Join-Path $r "$y\$e"
                if (Test-Path (Join-Path $cand "VC\Auxiliary\Build\vcvars64.bat")) {
                    return $cand
                }
            }
        }
    }
    return $null
}

if (-not (Test-Path (Join-Path $FfmpegRoot "include\libavformat\avformat.h"))) {
    throw "未找到 FFmpeg LGPL SDK：$FfmpegRoot，请先运行 scripts/fetch-ffmpeg-win.ps1"
}

if (-not $SkipBuild) {
    $vsPath = Find-VsInstallPath
    if ([string]::IsNullOrWhiteSpace($vsPath)) {
        throw "未检测到 Visual Studio VC++ 工具链。"
    }
    $vcvars = Join-Path $vsPath "VC\Auxiliary\Build\vcvars64.bat"
    Write-Host "==> 构建 Release 版 miaopic_video.dll" -ForegroundColor Cyan
    $cmdLine = "set VSLANG=1033 && call `"$vcvars`" && cd /d `"$V3Root`" && cmake --preset windows-msvc-release -DMIAOPIC_BUILD_TESTS=OFF -DMIAOPIC_SKIP_CARGO_BUILD=ON && cmake --build --preset windows-msvc-release --target miaopic_video"
    & cmd.exe /c $cmdLine
    if ($LASTEXITCODE -ne 0) {
        throw "构建 miaopic_video.dll 失败（退出码 $LASTEXITCODE）。"
    }
}

$VideoDllSrc = Join-Path $V3Root "build\windows-msvc-release\apps\desktop-qt\miaopic_video.dll"
if (-not (Test-Path $VideoDllSrc)) {
    throw "缺少构建产物：$VideoDllSrc"
}

Write-Host "==> 组装插件暂存目录: $StagePluginDir" -ForegroundColor Cyan
if (Test-Path $StageRoot) {
    Remove-Item -Recurse -Force $StageRoot
}
New-Item -ItemType Directory -Force -Path $StagePluginDir | Out-Null
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

# 1. 写入标准 manifest.json（runtime = native-library，零敏感权限，一键安装无需高危确认）
$manifestObj = [ordered]@{
    id               = $PluginId
    name             = "全格式视频播放引擎 (FFmpeg)"
    version          = $Version
    description      = "基于纯 LGPL FFmpeg 8.1 + Sonic 变速不变调 + WASAPI 音频输出的高精度视频解码引擎，支持 MP4/MOV/MKV/WebM/AVI/ProRes 等全格式与 10-bit HDR10 PQ/HLG（P010 零降级）视频播放、真彩 HDR 显示、UltraHDR JPG / OpenEXR HDR 截帧、0.25x–3.0x 倍速与 ±1 逐帧步进。"
    author           = "MiaoPic 官方"
    license          = "LGPL-2.1-or-later AND Apache-2.0"
    homepage         = "https://github.com/LLLEIHH/MiaoPic-Plugins"
    repository       = "https://github.com/LLLEIHH/MiaoPic-Plugins"
    apiVersion       = "1.0"
    minAppVersion    = $MinAppVersion
    runtime          = "native-library"
    main             = "miaopic_video.dll"
    permissions      = @()
    activationEvents = @("onVideo")
    contributes      = [ordered]@{}
}
$manifestJson = (($manifestObj | ConvertTo-Json -Depth 6) -replace '\\u003e', '>') + "`n"
[System.IO.File]::WriteAllText(
    (Join-Path $StagePluginDir "manifest.json"),
    $manifestJson,
    [System.Text.UTF8Encoding]::new($false)
)

# 2. 复制 miaopic_video.dll 与 5 个纯 LGPL FFmpeg 核心运行时 DLL
Copy-Item -Path $VideoDllSrc -Destination (Join-Path $StagePluginDir "miaopic_video.dll") -Force

$ffmpegPatterns = @("avcodec-*.dll", "avformat-*.dll", "avutil-*.dll", "swscale-*.dll", "swresample-*.dll")
$copiedDlls = @("miaopic_video.dll")
foreach ($pat in $ffmpegPatterns) {
    $hits = @(Get-ChildItem -Path $FfmpegBinDir -Filter $pat -File -ErrorAction SilentlyContinue)
    if ($hits.Count -eq 0) {
        throw "缺少 FFmpeg LGPL 运行时库 ($pat)：$FfmpegBinDir"
    }
    foreach ($dll in $hits) {
        Copy-Item -Path $dll.FullName -Destination (Join-Path $StagePluginDir $dll.Name) -Force
        $copiedDlls += $dll.Name
    }
}

# 3. 写入合规许可证与第三方版权声明（LGPL-2.1-or-later + Apache-2.0 + GPL-3.0 桥接源码）
$ffmpegLic = Join-Path $FfmpegRoot "LICENSE.txt"
if (Test-Path $ffmpegLic) {
    Copy-Item -Path $ffmpegLic -Destination (Join-Path $StagePluginDir "LICENSE-FFMPEG-LGPL.txt") -Force
}
$repoLic = Join-Path $RepoRoot "LICENSE"
if (Test-Path $repoLic) {
    Copy-Item -Path $repoLic -Destination (Join-Path $StagePluginDir "LICENSE") -Force
}

$pluginNotices = @"
# miaopic-video-ffmpeg Third-Party Notices

This optional MiaoPic plugin bundles the following open-source components:

1. **FFmpeg 8.1 Shared Libraries (LGPL-2.1-or-later)**
   - Binaries: avcodec-62.dll, avformat-62.dll, avutil-60.dll, swscale-9.dll, swresample-6.dll
   - Upstream source & build provenance: BtbN/FFmpeg-Builds (ffmpeg-n8.1-latest-win64-lgpl-shared-8.1)
   - License: GNU Lesser General Public License v2.1 or later (see LICENSE-FFMPEG-LGPL.txt)
   - Built strictly without GPL-only encoders (no x264/x265 GPL components).

2. **Sonic (waywardgeek/sonic)**
   - Embedded inside miaopic_video.dll for pitch-preserving 0.25x-3.0x audio playback.
   - License: Apache-2.0

3. **miaopic_video.dll Host Bridge**
   - Part of MiaoPic v3 (GNU GPL-3.0, see LICENSE).
"@
[System.IO.File]::WriteAllText(
    (Join-Path $StagePluginDir "THIRD_PARTY_NOTICES.md"),
    $pluginNotices,
    [System.Text.UTF8Encoding]::new($false)
)

$stageFiles = @(Get-ChildItem -Path $StagePluginDir -Recurse -File)
$uncompressedBytes = ($stageFiles | Measure-Object Length -Sum).Sum
$maxUncompressedBytes = 256L * 1024L * 1024L
if ($uncompressedBytes -gt $maxUncompressedBytes) {
    throw ("插件解压总体积超限：{0:N2} MB > 256 MB" -f ($uncompressedBytes / 1MB))
}

# 4. 生成标准 Deflate .mplugin 压缩包（无顶层冗余目录，根目录直出 manifest.json）
Write-Host "==> 压缩打包: $PackagePath" -ForegroundColor Cyan
if (Test-Path $PackagePath) {
    Remove-Item -Force $PackagePath
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory(
    $StagePluginDir,
    $PackagePath,
    [System.IO.Compression.CompressionLevel]::Optimal,
    $false
)

$pkgBytes = (Get-Item -LiteralPath $PackagePath).Length
$maxPkgBytes = 128L * 1024L * 1024L
if ($pkgBytes -gt $maxPkgBytes) {
    throw ("插件压缩包体积超限：{0:N2} MB > 128 MB" -f ($pkgBytes / 1MB))
}

$sha256 = (Get-FileHash -LiteralPath $PackagePath -Algorithm SHA256).Hash.ToLowerInvariant()
[System.IO.File]::WriteAllText(
    $PackageShaPath,
    ("{0}  {1}`n" -f $sha256, $PackageFileName),
    [System.Text.UTF8Encoding]::new($false)
)

# 5. 生成可直接合入 LLLEIHH/MiaoPic-Plugins/registry.json 的官方插件商店条目片段
$downloadUrl = "https://github.com/LLLEIHH/MiaoPic-Plugins/releases/download/$ReleaseTag/$PackageFileName"
$publishedAt = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
$registryEntry = [ordered]@{
    id            = $PluginId
    name          = "全格式视频播放引擎 (FFmpeg)"
    summary       = "为 MiaoPic 解锁全格式与 10-bit HDR10/HLG 视频播放、真彩 HDR 显示、UltraHDR JPG / EXR 截帧入库、0.25x–3.0x 倍速与 ±1 逐帧步进（安装即生效）"
    description   = "官方纯 LGPL FFmpeg 8.1 全格式视频解码与音频播放引擎（支持 10-bit P010 零降级 HDR10 PQ/HLG 管线、MaxCLL/Mastering Display 解析、线性 scRGB RGBA16F 帧导出、D3D11VA 硬解自动降级、Sonic 变速不变调与 WASAPI 原生音频输出）。按需独立下载，主安装包保持轻量化。"
    author        = "MiaoPic 官方"
    official      = $true
    kind          = "native-library"
    category      = "media"
    tags          = @("video", "ffmpeg", "hdr", "hdr10", "hlg", "ultrahdr", "10bit", "playback", "mp4", "mov", "mkv", "webm", "prores")
    icon          = "video"
    runtime       = "native-library"
    license       = "LGPL-2.1-or-later AND Apache-2.0"
    homepage      = "https://github.com/LLLEIHH/MiaoPic-Plugins"
    repository    = "https://github.com/LLLEIHH/MiaoPic-Plugins"
    apiVersion    = "1.0"
    minAppVersion = $MinAppVersion
    permissions   = @()
    latest        = [ordered]@{
        version     = $Version
        publishedAt = $publishedAt
        changelog   = "v1.1.0：升级至 ABI v3（向后兼容 v2），新增 10-bit P010 零降级 HDR10 PQ/HLG 视频解码、MaxCLL/Mastering Display 元数据提取与线性 scRGB RGBA16F 帧导出，全面支持真彩 HDR 视频显示与默认 UltraHDR JPG / OpenEXR 16-bit HDR 截帧。"
        packages    = [ordered]@{
            "win-x64" = [ordered]@{
                url    = $downloadUrl
                sha256 = $sha256
                size   = $pkgBytes
            }
        }
    }
}
$registryJson = (($registryEntry | ConvertTo-Json -Depth 8) -replace '\\u003e', '>') + "`n"
[System.IO.File]::WriteAllText($RegistrySnippetPath, $registryJson, [System.Text.UTF8Encoding]::new($false))

Write-Host ""
Write-Host "================ 视频插件打包摘要 ================" -ForegroundColor Green
Write-Host ("  插件包路径   : {0} ({1:N2} MB)" -f $PackagePath, ($pkgBytes / 1MB))
Write-Host ("  解压总体积   : {0:N2} MB ({1} 文件: {2})" -f ($uncompressedBytes / 1MB), $stageFiles.Count, ($copiedDlls -join ", "))
Write-Host ("  SHA-256 摘要 : {0}" -f $sha256)
Write-Host ("  商店索引片段 : {0}" -f $RegistrySnippetPath)
Write-Host ("  Release URL  : {0}" -f $downloadUrl)
Write-Host "==================================================" -ForegroundColor Green
