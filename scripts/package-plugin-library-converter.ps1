<#
.SYNOPSIS
    构建并打包独立的 MiaoPic 素材库转换器插件压缩包（.mplugin）。
.DESCRIPTION
    1. 编译 Release 版原生插件二进制 miaopic-plugin-library-converter.exe（支持离线 .cargo-vendor）
    2. 组装独立插件目录（manifest.json + README.md + bin/miaopic-plugin-library-converter.exe）
    3. 调用 sdk/tools/miaopic_plugin_cli.py pack 输出标准 .mplugin（ZIP 格式）并生成 .sha256
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [string]$OutDir = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$global:LASTEXITCODE = 0

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$V3Root = (Resolve-Path (Join-Path $ScriptDir "..")).Path
$ParentRoot = (Resolve-Path (Join-Path $V3Root "..")).Path
$RepoRoot = if (Test-Path -LiteralPath (Join-Path $V3Root "LICENSE")) { $V3Root } else { $ParentRoot }

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $V3Root "dist\plugins"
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

if (-not $SkipBuild) {
    $vsPath = Find-VsInstallPath
    if ([string]::IsNullOrWhiteSpace($vsPath)) {
        throw "未检测到包含 VC++ 工具链的 Visual Studio 安装路径。"
    }
    $vcVars = Join-Path $vsPath "VC\Auxiliary\Build\vcvars64.bat"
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

    Write-Host "==> 构建独立插件原生二进制 (miaopic-plugin-library-converter Release)" -ForegroundColor Cyan
    $cargoCmd = "set VSLANG=1033 && call `"$vcVars`" && cd /d `"$V3Root`" && cargo build --release -p miaopic-plugin-library-converter$cargoVendorCmd"
    & cmd.exe /c $cargoCmd
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release -p miaopic-plugin-library-converter 失败（退出码 $LASTEXITCODE）。"
    }
}

$PluginSrcDir = Join-Path $V3Root "plugins\miaopic.library-converter"
$ManifestPath = Join-Path $PluginSrcDir "manifest.json"
$PluginExeSrc = Join-Path $V3Root "target\release\miaopic-plugin-library-converter.exe"

foreach ($req in @($ManifestPath, $PluginExeSrc)) {
    if (-not (Test-Path -LiteralPath $req)) {
        throw "缺少必需文件：$req"
    }
}

$manifest = Get-Content -LiteralPath $ManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
$pluginId = [string]$manifest.id
$pluginVer = [string]$manifest.version

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path -LiteralPath $OutDir).Path
$StageDir = Join-Path $OutDir ".stage-$pluginId"
if (Test-Path -LiteralPath $StageDir) {
    Remove-Item -Recurse -Force -LiteralPath $StageDir
}
New-Item -ItemType Directory -Force -Path (Join-Path $StageDir "bin") | Out-Null

Copy-Item -LiteralPath $ManifestPath -Destination (Join-Path $StageDir "manifest.json") -Force
$readmeSrc = Join-Path $PluginSrcDir "README.md"
if (Test-Path -LiteralPath $readmeSrc) {
    Copy-Item -LiteralPath $readmeSrc -Destination (Join-Path $StageDir "README.md") -Force
}
Copy-Item -LiteralPath $PluginExeSrc -Destination (Join-Path $StageDir "bin\miaopic-plugin-library-converter.exe") -Force

$OutArchive = Join-Path $OutDir "$pluginId-v$pluginVer-win-x64.mplugin"
$CliPath = Join-Path $V3Root "sdk\tools\miaopic_plugin_cli.py"

Write-Host "==> 打包独立插件压缩包：$OutArchive" -ForegroundColor Cyan
& python -X utf8 $CliPath pack $StageDir --output $OutArchive
if ($LASTEXITCODE -ne 0) {
    throw "miaopic_plugin_cli.py pack 失败（退出码 $LASTEXITCODE）。"
}

$hash = (Get-FileHash -LiteralPath $OutArchive -Algorithm SHA256).Hash.ToLowerInvariant()
$OutSha256 = "$OutArchive.sha256"
$archiveName = Split-Path -Leaf $OutArchive
[System.IO.File]::WriteAllText($OutSha256, "$hash  $archiveName`n", [System.Text.UTF8Encoding]::new($false))

Remove-Item -Recurse -Force -LiteralPath $StageDir
$sizeKb = [math]::Round((Get-Item -LiteralPath $OutArchive).Length / 1KB, 1)
Write-Host ("  独立插件包已生成: {0} ({1} KB, SHA256={2})" -f $OutArchive, $sizeKb, $hash.Substring(0, 16)) -ForegroundColor Green
