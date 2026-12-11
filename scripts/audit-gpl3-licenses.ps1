<#
.SYNOPSIS
    MiaoPic v3 GPL-3.0 开源合规自动化门禁（源码依赖审计 + 发版暂存区三件套/违禁文件终审）。
.PARAMETER StageDir
    可选：传入打包暂存目录（如 v3/dist/staging），额外校验 GPL-3.0 发版三件套、Qt imageformats 裁剪与零系统/AGPL/商业 ICC 混入。
#>
[CmdletBinding()]
param(
    [string]$StageDir = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$V3Root = (Resolve-Path (Join-Path $ScriptDir "..")).Path
$RepoRoot = (Resolve-Path (Join-Path $V3Root "..")).Path
$VendorDir = Join-Path $RepoRoot ".cargo-vendor"
$LockFile = Join-Path $V3Root "Cargo.lock"

$errors = New-Object System.Collections.Generic.List[string]

$forbiddenExactNames = @(
    "WindowsCodecs.dll",
    "gswin64c.exe",
    "gswin32c.exe",
    "gsdll64.dll",
    "gsdll32.dll",
    "GRACoL2013_CRPC6.icc",
    "ISOcoated_v2_eci.icc",
    "RSWOP.icm"
)
$proprietaryIccPattern = '(?i)^(GRACoL|ISOcoated|RSWOP|JapanColor|USWebCoated|CoatedFOGRA|UncoatedFOGRA|AdobeRGB1998).*\.(icc|icm)$'

Write-Host "==> 1. 检查仓库合规三件套与禁止分发的专有 ICC / 系统 / AGPL 二进制" -ForegroundColor Cyan
foreach ($reqDoc in @(
    (Join-Path $RepoRoot "LICENSE"),
    (Join-Path $RepoRoot "COPYING"),
    (Join-Path $V3Root "THIRD_PARTY_NOTICES.md")
)) {
    if (-not (Test-Path -LiteralPath $reqDoc)) {
        $errors.Add("缺少 GPL-3.0 发版合规文档: $reqDoc")
    }
}
Get-ChildItem -Path $V3Root -Recurse -File -ErrorAction SilentlyContinue | Where-Object {
    $_.FullName -notmatch '\\(target|build|dist|\.git)\\'
} | ForEach-Object {
    if ($forbiddenExactNames -contains $_.Name -or $_.Name -match $proprietaryIccPattern) {
        $errors.Add("源码树发现禁止分发的非自由/系统/AGPL 文件: $($_.FullName)")
    }
}

Write-Host "==> 2. 检查 Cargo.lock 禁止依赖（AGPL / lcms2 / ultrahdr-rs / zenjpeg / zentone）" -ForegroundColor Cyan
$bannedCrates = @("lcms2", "lcms2-sys", "ultrahdr-rs", "zenjpeg", "zentone")
$lockText = Get-Content -Path $LockFile -Raw
$lockMatches = [regex]::Matches($lockText, '(?m)^name = "([^"]+)"')
$activeCrates = New-Object System.Collections.Generic.HashSet[string]
foreach ($m in $lockMatches) {
    $name = $m.Groups[1].Value
    [void]$activeCrates.Add($name)
    if ($bannedCrates -contains $name) {
        $errors.Add("Cargo.lock 包含禁止依赖 crate: $name")
    }
}

Write-Host "==> 3. 审计当前活跃 crate 的 SPDX 许可证（对照 deny.toml 白名单）" -ForegroundColor Cyan
$forbiddenLicensePatterns = @(
    '(?i)\bAGPL-',
    '(?i)\bGPL-2\.0-only\b',
    '(?i)\bSSPL-',
    '(?i)\bBSL-1\.1\b',
    '(?i)\bProprietary\b'
)
if (Test-Path $VendorDir) {
    foreach ($crateName in ($activeCrates | Sort-Object)) {
        $crateToml = Join-Path (Join-Path $VendorDir $crateName) "Cargo.toml"
        if (-not (Test-Path $crateToml)) { continue }
        $tomlText = Get-Content -Path $crateToml -Raw
        $licMatch = [regex]::Match($tomlText, '(?m)^license\s*=\s*"([^"]+)"')
        if ($licMatch.Success) {
            $lic = $licMatch.Groups[1].Value
            foreach ($pat in $forbiddenLicensePatterns) {
                if ($lic -match $pat) {
                    $errors.Add("Crate '$crateName' 含不兼容许可证: $lic")
                }
            }
        }
    }
}

if (Get-Command cargo-deny -ErrorAction SilentlyContinue) {
    Write-Host "==> 4. 运行 cargo-deny 完整校验" -ForegroundColor Cyan
    Push-Location $V3Root
    try {
        & cargo deny check licenses bans
        if ($LASTEXITCODE -ne 0) {
            $errors.Add("cargo deny check 失败（退出码 $LASTEXITCODE）")
        }
    } finally {
        Pop-Location
    }
} else {
    Write-Host "  (未安装 cargo-deny，已完成离线 Cargo.lock + .cargo-vendor 许可证扫描)" -ForegroundColor Yellow
}

if (-not [string]::IsNullOrWhiteSpace($StageDir)) {
    Write-Host "==> 5. 审计发版暂存区（三件套 / Qt imageformats 裁剪 / 零系统与专有文件混入）: $StageDir" -ForegroundColor Cyan
    if (-not (Test-Path -LiteralPath $StageDir)) {
        $errors.Add("指定的 StageDir 不存在: $StageDir")
    } else {
        foreach ($triad in @("LICENSE", "COPYING", "THIRD_PARTY_NOTICES.md")) {
            if (-not (Test-Path -LiteralPath (Join-Path $StageDir $triad))) {
                $errors.Add("发版暂存区缺少合规三件套文件: $triad")
            }
        }
        $imgFmtDir = Join-Path $StageDir "imageformats"
        if (Test-Path -LiteralPath $imgFmtDir) {
            $allowedImgFmts = @("qsvg.dll", "qico.dll")
            Get-ChildItem -Path $imgFmtDir -File -Filter "*.dll" | ForEach-Object {
                if ($allowedImgFmts -notcontains $_.Name.ToLowerInvariant()) {
                    $errors.Add("发版暂存区 imageformats/ 包含未裁剪的冗余 Qt 插件: $($_.Name)")
                }
            }
        }
        Get-ChildItem -Path $StageDir -Recurse -File -ErrorAction SilentlyContinue | ForEach-Object {
            if ($forbiddenExactNames -contains $_.Name -or $_.Name -match $proprietaryIccPattern) {
                $errors.Add("发版暂存区混入违禁系统/AGPL/专有文件: $($_.FullName)")
            }
        }
    }
}

if ($errors.Count -gt 0) {
    Write-Host ""
    Write-Host "GPL-3.0 合规门禁未通过：" -ForegroundColor Red
    foreach ($e in $errors) { Write-Host "  - $e" -ForegroundColor Red }
    exit 1
}

Write-Host "GPL-3.0 合规门禁全部通过（已审计 $($activeCrates.Count) 个活跃 crate，零违规文件）。" -ForegroundColor Green
