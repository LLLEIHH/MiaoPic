<#
.SYNOPSIS
    MiaoPic v3 L3 原生动态编解码插件构建与部署工具（严格遵循 GPL-3.0 合规门禁）。
.PARAMETER Target
    构建目标：
      - reference : 编译仓库内置纯 Rust L3 参考插件（TGA 编解码 + DDS RGBA8/DX10 RGBA16F HDR）
      - audit     : 校验输出目录内所有 L3 动态库的命名与非违禁文件检查
      - print-plan: 打印外部 C/C++ L3 插件（dav1d/SVT-AV1/rav1e/libjxl/PDFium/独立可选 libheif）的合规编译参数
.PARAMETER Profile
    Cargo 构建配置：debug 或 release（默认 release）。
.PARAMETER OutDir
    插件部署目录（`-Target reference` 默认部署到仅限测试的 `v3/codecs-l3-dev`；`-Target audit` 默认审计生产目录 `v3/codecs-l3`）。
#>
[CmdletBinding()]
param(
    [ValidateSet("reference", "audit", "print-plan")]
    [string]$Target = "reference",
    [ValidateSet("debug", "release")]
    [string]$Profile = "release",
    [string]$OutDir = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$V3Root = (Resolve-Path (Join-Path $ScriptDir "..")).Path
$RepoRoot = (Resolve-Path (Join-Path $V3Root "..")).Path
$VendorDir = Join-Path $RepoRoot ".cargo-vendor"
$ProdCodecDir = Join-Path $V3Root "codecs-l3"
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = if ($Target -eq "reference") {
        Join-Path $V3Root "codecs-l3-dev"
    } else {
        $ProdCodecDir
    }
}

function Invoke-BuildReference {
    $normOut = [System.IO.Path]::GetFullPath($OutDir).TrimEnd('\', '/')
    $normProd = [System.IO.Path]::GetFullPath($ProdCodecDir).TrimEnd('\', '/')
    if ($normOut.Equals($normProd, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "禁止将开发测试夹具 miaopic_codec_reference.dll 部署到生产目录 $ProdCodecDir，请改用 v3/codecs-l3-dev。"
    }
    Write-Host "==> 构建 MiaoPic L3 开发测试参考插件 (miaopic-codec-reference, $Profile)" -ForegroundColor Cyan
    $cargoArgs = @(
        "build",
        "--manifest-path", (Join-Path $V3Root "Cargo.toml"),
        "-p", "miaopic-codec-reference"
    )
    if ($Profile -eq "release") { $cargoArgs += "--release" }
    if (Test-Path $VendorDir) {
        $vendorNorm = $VendorDir.Replace("\", "/")
        $cargoArgs += @(
            "--offline",
            "--config", "source.crates-io.replace-with='vendored-sources'",
            "--config", "source.vendored-sources.directory='$vendorNorm'"
        )
    }

    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "编译 miaopic-codec-reference 失败（退出码 $LASTEXITCODE）"
    }

    $dllSrc = Join-Path (Join-Path (Join-Path $V3Root "target") $Profile) "miaopic_codec_reference.dll"
    if (-not (Test-Path $dllSrc)) {
        throw "未找到编译产物: $dllSrc"
    }
    New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
    $dllDst = Join-Path $OutDir "miaopic_codec_reference.dll"
    Copy-Item -Path $dllSrc -Destination $dllDst -Force
    $sizeKb = [math]::Round((Get-Item $dllDst).Length / 1KB, 1)
    Write-Host "  已部署 L3 插件: $dllDst ($sizeKb KB)" -ForegroundColor Green
}

function Invoke-AuditOutDir {
    param([switch]$AllowDevReference)
    Write-Host "==> 审计 L3 插件目录: $OutDir" -ForegroundColor Cyan
    if (-not (Test-Path $OutDir)) {
        Write-Host "  目录尚不存在，跳过（主程序内置 L1+L2 独立运行）" -ForegroundColor Yellow
        return
    }
    $forbidden = @("WindowsCodecs.dll", "gswin64c.exe", "gsdll64.dll", "gsdll32.dll")
    if (-not $AllowDevReference) {
        $forbidden += "miaopic_codec_reference.dll"
    }
    $dlls = Get-ChildItem -Path $OutDir -File -Filter "*.dll"
    foreach ($f in $dlls) {
        if ($forbidden -contains $f.Name) {
            throw "发版合规拦截：生产 L3 插件目录禁止混入测试夹具、系统库或 AGPL 动态库 $($f.Name)"
        }
        if ($f.Name -notmatch '^miaopic_codec_[a-z0-9_]+\.dll$') {
            Write-Host "  [警告] 非标准 L3 命名，宿主将自动忽略: $($f.Name)" -ForegroundColor Yellow
        } else {
            Write-Host "  [OK] $($f.Name) ($([math]::Round($f.Length / 1KB, 1)) KB)" -ForegroundColor Green
        }
    }
}

function Show-ExternalBuildPlan {
    Write-Host "==> MiaoPic L3 外部合规动态插件构建矩阵（详见 v3/docs/l3-codec-plugins-build.md）" -ForegroundColor Cyan
    @(
        "1. miaopic_codec_avif.dll         : dav1d (BSD-2-Clause) + SVT-AV1 4:2:0 (BSD-3-Clause-Clear) + rav1e 4:4:4 (BSD-2-Clause)",
        "2. miaopic_codec_jxl.dll          : libjxl (BSD-3-Clause, -DJPEGXL_ENABLE_TRANSCODE_JPEG=ON 支持 JPEG<->JXL 无损重打包)",
        "3. miaopic_codec_webp_mozjpeg.dll : libwebp (BSD-3-Clause) + 可选 mozjpeg (BSD-3-Clause AND IJG)",
        "4. miaopic_codec_raw_exr.dll      : rawler (LGPL-2.1-only, 16-bit 线性原片) + exr (BSD-3-Clause)",
        "5. miaopic_codec_pdfium.dll       : 裁剪版 PDFium (BSD-3-Clause/Apache-2.0, pdf_enable_v8=false pdf_enable_xfa=false)",
        "6. miaopic_codec_heif_opt.dll     : [独立可选专利隔离包] libheif + libde265 (LGPL-3.0-or-later, 不随官方主包分发)"
    ) | ForEach-Object { Write-Host "  $_" }
}

switch ($Target) {
    "reference"  { Invoke-BuildReference; Invoke-AuditOutDir -AllowDevReference }
    "audit"      { Invoke-AuditOutDir }
    "print-plan" { Show-ExternalBuildPlan }
}
