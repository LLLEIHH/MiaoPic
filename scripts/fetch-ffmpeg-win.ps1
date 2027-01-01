<#
.SYNOPSIS
    下载并就地部署 Windows x64 FFmpeg LGPL-shared 开发套件（headers + .lib + 运行时 DLL）。
.DESCRIPTION
    从官方 BtbN/FFmpeg-Builds 拉取 ffmpeg-n8.1-latest-win64-lgpl-shared-8.1.zip
    （纯 LGPL-2.1-or-later，不含 GPL-2.0-only 编码器，100% 兼容 MiaoPic GPL-3.0-or-later 许可），
    解压至 third_party/ffmpeg-win64/ 供 CMake 编译 miaopic_video.dll 与打包分发。
#>
[CmdletBinding()]
param(
    [string]$DestDir = "",
    [string]$Url = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n8.1-latest-win64-lgpl-shared-8.1.zip",
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = (Resolve-Path (Join-Path $ScriptDir "..")).Path
if ([string]::IsNullOrWhiteSpace($DestDir)) {
    $DestDir = Join-Path $RepoRoot "third_party\ffmpeg-win64"
}

$MarkerHeader = Join-Path $DestDir "include\libavformat\avformat.h"
$MarkerLib = Join-Path $DestDir "lib\avcodec.lib"
if (-not $Force -and (Test-Path -LiteralPath $MarkerHeader) -and (Test-Path -LiteralPath $MarkerLib)) {
    $dlls = @(Get-ChildItem -Path (Join-Path $DestDir "bin") -Filter "avcodec-*.dll" -ErrorAction SilentlyContinue)
    if ($dlls.Count -gt 0) {
        Write-Host "FFmpeg LGPL-shared SDK 已就绪：$DestDir" -ForegroundColor Green
        exit 0
    }
}

$ParentDir = Split-Path -Parent $DestDir
New-Item -ItemType Directory -Force -Path $ParentDir | Out-Null

$ZipPath = Join-Path $ParentDir "ffmpeg-n8.1-win64-lgpl-shared.zip"
$ExtractTmp = Join-Path $ParentDir "_ffmpeg_extract_tmp"

Write-Host "==> 下载 FFmpeg 8.1 LGPL-shared SDK..." -ForegroundColor Cyan
Write-Host "    URL: $Url"
& curl.exe -fL --retry 3 --retry-delay 2 -o $ZipPath $Url
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $ZipPath)) {
    throw "下载 FFmpeg SDK 失败（curl 退出码 $LASTEXITCODE）"
}

Write-Host "==> 解压至 $DestDir..." -ForegroundColor Cyan
if (Test-Path -LiteralPath $ExtractTmp) {
    Remove-Item -Recurse -Force -LiteralPath $ExtractTmp
}
New-Item -ItemType Directory -Force -Path $ExtractTmp | Out-Null
Expand-Archive -Path $ZipPath -DestinationPath $ExtractTmp -Force

$InnerDir = Get-ChildItem -Path $ExtractTmp -Directory | Select-Object -First 1
if ($null -eq $InnerDir) {
    throw "压缩包结构异常：未找到顶层目录"
}

if (Test-Path -LiteralPath $DestDir) {
    Remove-Item -Recurse -Force -LiteralPath $DestDir
}
New-Item -ItemType Directory -Force -Path $DestDir | Out-Null

foreach ($sub in @("include", "lib", "bin")) {
    $srcSub = Join-Path $InnerDir.FullName $sub
    if (-not (Test-Path -LiteralPath $srcSub)) {
        throw "FFmpeg 压缩包缺少子目录：$sub"
    }
    Copy-Item -Path $srcSub -Destination (Join-Path $DestDir $sub) -Recurse -Force
}
foreach ($docFile in @("LICENSE.txt", "README.txt")) {
    $srcDoc = Join-Path $InnerDir.FullName $docFile
    if (Test-Path -LiteralPath $srcDoc) {
        Copy-Item -Path $srcDoc -Destination (Join-Path $DestDir $docFile) -Force
    }
}

# 清理不需要随运行时部署的 CLI 可执行文件与无关库，仅保留播放/抽帧必需核心 DLL 与导入库
Get-ChildItem -Path (Join-Path $DestDir "bin") -Filter "*.exe" -ErrorAction SilentlyContinue | Remove-Item -Force
Remove-Item -Recurse -Force -LiteralPath $ExtractTmp -ErrorAction SilentlyContinue
Remove-Item -Force -LiteralPath $ZipPath -ErrorAction SilentlyContinue

$runtimeDlls = Get-ChildItem -Path (Join-Path $DestDir "bin") -Filter "*.dll" | Sort-Object Name
Write-Host ("FFmpeg LGPL-shared SDK 部署完成：{0}（{1} 个 DLL）" -f $DestDir, $runtimeDlls.Count) -ForegroundColor Green
$runtimeDlls | ForEach-Object { Write-Host ("  - {0} ({1:N2} MB)" -f $_.Name, ($_.Length / 1MB)) }
