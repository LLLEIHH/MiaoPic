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
$ParentRoot = (Resolve-Path (Join-Path $V3Root "..")).Path
$RepoRoot = if (Test-Path -LiteralPath (Join-Path $V3Root "LICENSE")) { $V3Root } else { $ParentRoot }
$VendorDir = if (Test-Path -LiteralPath (Join-Path $RepoRoot ".cargo-vendor")) {
    Join-Path $RepoRoot ".cargo-vendor"
} else {
    Join-Path $ParentRoot ".cargo-vendor"
}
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
$lockText = Get-Content -Path $LockFile -Raw -Encoding UTF8
$pkgBlocks = [regex]::Split($lockText, '(?m)^\[\[package\]\]\s*$') | Select-Object -Skip 1
$activeCrates = New-Object System.Collections.Generic.HashSet[string]
$thirdPartyPackages = New-Object System.Collections.Generic.List[object]
$seenPkgKeys = New-Object System.Collections.Generic.HashSet[string]

foreach ($block in $pkgBlocks) {
    $nameM = [regex]::Match($block, '(?m)^name\s*=\s*"([^"]+)"')
    $verM  = [regex]::Match($block, '(?m)^version\s*=\s*"([^"]+)"')
    if (-not $nameM.Success -or -not $verM.Success) { continue }
    $name = $nameM.Groups[1].Value
    $ver  = $verM.Groups[1].Value
    $hasSource = [regex]::IsMatch($block, '(?m)^source\s*=\s*"')
    [void]$activeCrates.Add($name)
    if ($bannedCrates -contains $name) {
        $errors.Add("Cargo.lock 包含禁止依赖 crate: $name@$ver")
    }
    if (-not $hasSource -or ($workspaceCrates -contains $name)) {
        continue
    }
    $pkgKey = "$name@$ver"
    if ($seenPkgKeys.Add($pkgKey)) {
        $thirdPartyPackages.Add([pscustomobject]@{
            Name    = $name
            Version = $ver
            Key     = $pkgKey
        })
    }
}

Write-Host "==> 3. 审计当前活跃第三方 crate 的 SPDX 许可证（对照 deny.toml 白名单）" -ForegroundColor Cyan
$forbiddenLicensePatterns = @(
    '(?i)\bAGPL-',
    '(?i)\bGPL-2\.0-only\b',
    '(?i)\bSSPL-',
    '(?i)\bBSL-1\.1\b',
    '(?i)\bProprietary\b'
)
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

if ((Test-Path -LiteralPath $VendorDir) -or ($registryIndexDirs.Count -gt 0)) {
    foreach ($pkg in ($thirdPartyPackages | Sort-Object Name, Version)) {
        $crateToml = ""
        if (Test-Path -LiteralPath $VendorDir) {
            $versionedDir = Join-Path $VendorDir "$($pkg.Name)-$($pkg.Version)"
            $plainDir = Join-Path $VendorDir $pkg.Name
            if (Test-Path -LiteralPath (Join-Path $versionedDir "Cargo.toml")) {
                $crateToml = Join-Path $versionedDir "Cargo.toml"
            } elseif (Test-Path -LiteralPath (Join-Path $plainDir "Cargo.toml")) {
                $plainToml = Join-Path $plainDir "Cargo.toml"
                $plainText = Get-Content -Path $plainToml -Raw -Encoding UTF8
                $plainVerM = [regex]::Match($plainText, '(?m)^version\s*=\s*"([^"]+)"')
                if (-not $plainVerM.Success -or $plainVerM.Groups[1].Value -eq $pkg.Version) {
                    $crateToml = $plainToml
                }
            }
        }
        if ([string]::IsNullOrEmpty($crateToml)) {
            foreach ($idxDir in $registryIndexDirs) {
                $candToml = Join-Path (Join-Path $idxDir "$($pkg.Name)-$($pkg.Version)") "Cargo.toml"
                if (Test-Path -LiteralPath $candToml) {
                    $crateToml = $candToml
                    break
                }
            }
        }
        if ([string]::IsNullOrEmpty($crateToml)) {
            $errors.Add("未在 .cargo-vendor 或本地 Cargo registry 缓存中找到第三方依赖 '$($pkg.Key)' 对应版本的 Cargo.toml，拒绝跳过审计")
            continue
        }
        $tomlText = Get-Content -Path $crateToml -Raw -Encoding UTF8
        $licMatch = [regex]::Match($tomlText, '(?m)^license\s*=\s*"([^"]+)"')
        if ($licMatch.Success) {
            $lic = $licMatch.Groups[1].Value
            foreach ($pat in $forbiddenLicensePatterns) {
                if ($lic -match $pat) {
                    $errors.Add("Crate '$($pkg.Key)' 含不兼容许可证: $lic")
                }
            }
        } else {
            $licFileMatch = [regex]::Match($tomlText, '(?m)^license-file\s*=\s*"([^"]+)"')
            if (-not $licFileMatch.Success) {
                $errors.Add("Crate '$($pkg.Key)' 缺少 license 与 license-file 元数据声明")
            }
        }
    }
} elseif (-not (Get-Command cargo-deny -ErrorAction SilentlyContinue)) {
    $errors.Add("未找到 .cargo-vendor、本地 Cargo registry 缓存或 cargo-deny，无法完成离线许可证合规审计")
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
            $allowedImgFmts = @("qsvg.dll")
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
