<#
.SYNOPSIS
    从本地打包好的 .mplugin 文件自动生成/更新 MiaoPic 插件商店 registry.json 条目。
.DESCRIPTION
    1. 读取 .mplugin（ZIP）内部的 manifest.json；
    2. 计算精确字节数与 64 位小写 SHA-256 摘要；
    3. 按锁定仓库 LLLEIHH/MiaoPic-Plugins 生成标准 GitHub Releases 下载地址；
    4. 创建或按插件 ID 合并更新目标 registry.json（UTF-8 无 BOM）。
.EXAMPLE
    .\scripts\generate-plugin-store-registry.ps1 `
        -PackagePath .\dist\plugins\miaopic.library-converter-v1.0.0-win-x64.mplugin `
        -ReleaseTag miaopic.library-converter-v1.0.0 `
        -Platform win-x64 `
        -Category import-export `
        -Official `
        -Changelog "首次发布，支持 Eagle 素材库转换为 MiaoPic 托管库/索引库" `
        -OutputPath .\dist\plugins\registry.json
#>
[CmdletBinding(PositionalBinding = $false)]
param(
    [Parameter(Mandatory = $true)]
    [string]$PackagePath,

    [Parameter(Mandatory = $true)]
    [string]$ReleaseTag,

    [ValidateSet("win-x64", "win-arm64", "macos-arm64", "macos-x64", "linux-x64", "linux-arm64", "any")]
    [string]$Platform = "win-x64",

    [string]$Category = "import-export",
    [string]$Summary = "",
    [string]$Changelog = "",
    [string]$Icon = "",
    [string]$Tags = "",
    [switch]$Official,
    [string]$OutputPath = "registry.json"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoSlug = "LLLEIHH/MiaoPic-Plugins"
$RepoUrl = "https://github.com/$RepoSlug"

if (-not (Test-Path -LiteralPath $PackagePath)) {
    throw "找不到插件包文件：$PackagePath"
}

$ResolvedPkg = (Resolve-Path -LiteralPath $PackagePath).Path
$FileName = Split-Path -Leaf $ResolvedPkg
if (-not $FileName.ToLowerInvariant().EndsWith(".mplugin")) {
    throw "插件商店仅支持 .mplugin 格式压缩包：$FileName"
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead($ResolvedPkg)
try {
    $manifestEntry = $zip.Entries | Where-Object {
        $norm = $_.FullName.Replace("\", "/")
        $norm -eq "manifest.json" -or $norm.EndsWith("/manifest.json")
    } | Select-Object -First 1

    if ($null -eq $manifestEntry) {
        throw "插件包中缺少 manifest.json：$ResolvedPkg"
    }

    $reader = New-Object System.IO.StreamReader($manifestEntry.Open(), [System.Text.Encoding]::UTF8)
    try {
        $manifestRaw = $reader.ReadToEnd()
    } finally {
        $reader.Dispose()
    }
} finally {
    $zip.Dispose()
}

$manifest = $manifestRaw | ConvertFrom-Json
$pluginId = [string]$manifest.id
$pluginName = [string]$manifest.name
$pluginVersion = [string]$manifest.version
$pluginDesc = if ($manifest.PSObject.Properties["description"]) { [string]$manifest.description } else { "" }
$pluginAuthor = if ($manifest.PSObject.Properties["author"] -and -not [string]::IsNullOrWhiteSpace([string]$manifest.author)) { [string]$manifest.author } else { "MiaoPic 官方" }
$pluginLicense = if ($manifest.PSObject.Properties["license"]) { [string]$manifest.license } else { "GPL-3.0" }
$pluginApiVer = if ($manifest.PSObject.Properties["apiVersion"]) { [string]$manifest.apiVersion } else { "1.0" }
$pluginMinApp = if ($manifest.PSObject.Properties["minAppVersion"]) { [string]$manifest.minAppVersion } else { ">=1.0.2" }
$pluginRuntime = if ($manifest.PSObject.Properties["runtime"] -and -not [string]::IsNullOrWhiteSpace([string]$manifest.runtime)) { [string]$manifest.runtime } else { "native" }
$pluginPerms = @()
if ($manifest.PSObject.Properties["permissions"] -and $null -ne $manifest.permissions) {
    $pluginPerms = @($manifest.permissions | ForEach-Object { [string]$_ })
}
$pluginHomepage = if ($manifest.PSObject.Properties["homepage"] -and -not [string]::IsNullOrWhiteSpace([string]$manifest.homepage)) { [string]$manifest.homepage } else { $RepoUrl }
$pluginRepo = if ($manifest.PSObject.Properties["repository"] -and -not [string]::IsNullOrWhiteSpace([string]$manifest.repository)) { [string]$manifest.repository } else { $RepoUrl }

$sizeBytes = (Get-Item -LiteralPath $ResolvedPkg).Length
$sha256 = (Get-FileHash -LiteralPath $ResolvedPkg -Algorithm SHA256).Hash.ToLowerInvariant()
$downloadUrl = "$RepoUrl/releases/download/$ReleaseTag/$FileName"
$nowIso = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")

$effectiveSummary = if (-not [string]::IsNullOrWhiteSpace($Summary)) { $Summary } else { $pluginDesc }

$packagesMap = [ordered]@{}
$existingPlugins = @()
if (Test-Path -LiteralPath $OutputPath) {
    $existingDoc = Get-Content -LiteralPath $OutputPath -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($existingDoc.PSObject.Properties["plugins"] -and $null -ne $existingDoc.plugins) {
        foreach ($p in $existingDoc.plugins) {
            if ([string]$p.id -eq $pluginId) {
                if ($p.latest -and [string]$p.latest.version -eq $pluginVersion -and $p.latest.packages) {
                    foreach ($prop in $p.latest.packages.PSObject.Properties) {
                        $packagesMap[$prop.Name] = $prop.Value
                    }
                }
            } else {
                $existingPlugins += $p
            }
        }
    }
}

$packagesMap[$Platform] = [ordered]@{
    url    = $downloadUrl
    sha256 = $sha256
    size   = $sizeBytes
}

$parsedTags = @()
if (-not [string]::IsNullOrWhiteSpace($Tags)) {
    $parsedTags = @($Tags.Split(@(',', ';')) | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne "" })
}

$entry = [ordered]@{
    id            = $pluginId
    name          = $pluginName
    summary       = $effectiveSummary
    description   = $pluginDesc
    author        = $pluginAuthor
    official      = [bool]$Official
    kind          = "sidecar"
    category      = $Category.Trim().ToLowerInvariant()
    tags          = @($parsedTags)
    icon          = $Icon
    runtime       = $pluginRuntime
    license       = $pluginLicense
    homepage      = $pluginHomepage
    repository    = $pluginRepo
    apiVersion    = $pluginApiVer
    minAppVersion = $pluginMinApp
    permissions   = @($pluginPerms)
    latest        = [ordered]@{
        version     = $pluginVersion
        publishedAt = $nowIso
        changelog   = $Changelog
        packages    = $packagesMap
    }
}

$allPlugins = @($existingPlugins) + @($entry)
$doc = [ordered]@{
    schemaVersion = 1
    updatedAt     = $nowIso
    plugins       = $allPlugins
}

$outParent = Split-Path -Parent $OutputPath
if (-not [string]::IsNullOrWhiteSpace($outParent)) {
    New-Item -ItemType Directory -Force -Path $outParent | Out-Null
}

$jsonText = ($doc | ConvertTo-Json -Depth 10).Replace("\u003e", ">").Replace("\u003c", "<").Replace("\u0026", "&") + "`n"
[System.IO.File]::WriteAllText($OutputPath, $jsonText, [System.Text.UTF8Encoding]::new($false))

Write-Host ("[OK] Registry written: {0}" -f $OutputPath) -ForegroundColor Green
Write-Host ("  Plugin: {0} v{1} ({2}, {3} bytes)" -f $pluginId, $pluginVersion, $Platform, $sizeBytes) -ForegroundColor Cyan
Write-Host ("  URL   : {0}" -f $downloadUrl) -ForegroundColor Cyan
Write-Host ("  SHA256: {0}" -f $sha256) -ForegroundColor Cyan
