# Packages the Obs Music Manager release assets for a GitHub Release:
#   dist\obs-music-manager-<version>-windows-x64.zip
#     obs-music-manager.exe
#     README.md
#     THIRD_PARTY_NOTICES.md
#     plugin\obs-music-manager.dll
#     plugin\LICENSE
#     plugin\README.txt
#   dist\obs-music-manager-plugin-<version>.zip
#     obs-music-manager\
#       obs-music-manager.dll
#       LICENSE
#       README.txt
#
# The app expects its bundled payload in a `plugin\` folder beside the exe containing
# exactly obs-music-manager.dll, LICENSE and README.txt (mirrored here as plugin\README.md).
# The standalone zip extracts its single `obs-music-manager\` folder into
# C:\ProgramData\obs-studio\plugins\ (regular OBS) or <OBS folder>\plugins\ (portable OBS).
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts\package-release.ps1 `
#     -Version 0.1.0 -ExePath target\release\obs-music-manager.exe `
#     -PluginDll <build dir>\cmake-build\layout\obs-music-manager\obs-music-manager.dll `
#     -DistDir dist

param(
    [Parameter(Mandatory = $true)]
    [string]$Version,
    [string]$ExePath = "target\release\obs-music-manager.exe",
    [Parameter(Mandatory = $true)]
    [string]$PluginDll,
    [string]$DistDir = "dist"
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.IO.Compression.FileSystem

if ($Version -notmatch '^[0-9A-Za-z][0-9A-Za-z._-]*$') {
    throw "Invalid release version '$Version'"
}

$repoRoot = Split-Path -Parent $PSScriptRoot
function Get-RepoFile([string]$Path) {
    if ([System.IO.Path]::IsPathRooted($Path)) { return $Path }
    return (Join-Path $repoRoot $Path)
}

$exeFull = (Resolve-Path -LiteralPath (Get-RepoFile $ExePath)).Path
$dllFull = (Resolve-Path -LiteralPath (Get-RepoFile $PluginDll)).Path
$readme = Get-RepoFile "README.md"
$notices = Get-RepoFile "THIRD_PARTY_NOTICES.md"
$pluginReadme = Get-RepoFile "plugin\README.md"
$pluginLicense = Get-RepoFile "plugin\LICENSE"

foreach ($inputFile in @($exeFull, $dllFull, $readme, $notices, $pluginReadme, $pluginLicense)) {
    if (-not (Test-Path -LiteralPath $inputFile -PathType Leaf)) {
        throw "Missing release input: $inputFile"
    }
}
if ((Get-Item -LiteralPath $dllFull).Length -eq 0) { throw "Plugin DLL is empty: $dllFull" }
if ((Get-Item -LiteralPath $exeFull).Length -eq 0) { throw "App exe is empty: $exeFull" }

$dist = Get-RepoFile $DistDir
[System.IO.Directory]::CreateDirectory($dist) | Out-Null

$stageRoot = Join-Path $dist "stage"
$appStage = Join-Path $stageRoot "obs-music-manager-$Version"
$pluginStage = Join-Path $stageRoot "obs-music-manager-plugin-$Version"
foreach ($stage in @($appStage, $pluginStage)) {
    if ([System.IO.Directory]::Exists($stage)) {
        [System.IO.Directory]::Delete($stage, $true)
    }
    [System.IO.Directory]::CreateDirectory($stage) | Out-Null
}

# --- App zip: exe + docs + bundled plugin payload folder -------------------
Copy-Item -LiteralPath $exeFull -Destination (Join-Path $appStage "obs-music-manager.exe")
Copy-Item -LiteralPath $readme -Destination (Join-Path $appStage "README.md")
Copy-Item -LiteralPath $notices -Destination (Join-Path $appStage "THIRD_PARTY_NOTICES.md")
$appPayload = Join-Path $appStage "plugin"
[System.IO.Directory]::CreateDirectory($appPayload) | Out-Null
Copy-Item -LiteralPath $dllFull -Destination (Join-Path $appPayload "obs-music-manager.dll")
Copy-Item -LiteralPath $pluginLicense -Destination (Join-Path $appPayload "LICENSE")
Copy-Item -LiteralPath $pluginReadme -Destination (Join-Path $appPayload "README.txt")

# The app validates the payload folder strictly: exactly these three regular files.
$payloadNames = @(Get-ChildItem -LiteralPath $appPayload -Force | ForEach-Object { $_.Name } | Sort-Object)
$expectedPayload = @("LICENSE", "README.txt", "obs-music-manager.dll") | Sort-Object
if (($payloadNames -join "|") -ne ($expectedPayload -join "|")) {
    throw "Bundled plugin payload must contain exactly LICENSE, README.txt and obs-music-manager.dll (got: $($payloadNames -join ', '))"
}

# --- Standalone plugin zip: obs-music-manager\<files> ----------------------
$pluginFolder = Join-Path $pluginStage "obs-music-manager"
[System.IO.Directory]::CreateDirectory($pluginFolder) | Out-Null
Copy-Item -LiteralPath $dllFull -Destination (Join-Path $pluginFolder "obs-music-manager.dll")
Copy-Item -LiteralPath $pluginLicense -Destination (Join-Path $pluginFolder "LICENSE")
Copy-Item -LiteralPath $pluginReadme -Destination (Join-Path $pluginFolder "README.txt")

# --- Zip both assets and verify their entry lists --------------------------
$zip = Join-Path $dist "obs-music-manager-$Version-windows-x64.zip"
$pluginZip = Join-Path $dist "obs-music-manager-plugin-$Version.zip"
if (Test-Path -LiteralPath $zip) { [System.IO.File]::Delete($zip) }
if (Test-Path -LiteralPath $pluginZip) { [System.IO.File]::Delete($pluginZip) }

$level = [System.IO.Compression.CompressionLevel]::Optimal
[System.IO.Compression.ZipFile]::CreateFromDirectory($appStage, $zip, $level, $false)
[System.IO.Compression.ZipFile]::CreateFromDirectory($pluginStage, $pluginZip, $level, $false)

function Get-ZipEntries([string]$Path) {
    $archive = [System.IO.Compression.ZipFile]::OpenRead($Path)
    try {
        return @($archive.Entries |
            ForEach-Object { $_.FullName.Replace('\', '/') } |
            Where-Object { $_ -and -not $_.EndsWith('/') } |
            Sort-Object)
    } finally {
        $archive.Dispose()
    }
}

$expectedAppEntries = @(
    "README.md",
    "THIRD_PARTY_NOTICES.md",
    "obs-music-manager.exe",
    "plugin/LICENSE",
    "plugin/README.txt",
    "plugin/obs-music-manager.dll"
) | Sort-Object
$actualAppEntries = Get-ZipEntries $zip
if (($actualAppEntries -join "|") -ne ($expectedAppEntries -join "|")) {
    throw "Unexpected app zip entries: $($actualAppEntries -join ', ')"
}

$expectedPluginEntries = @(
    "obs-music-manager/LICENSE",
    "obs-music-manager/README.txt",
    "obs-music-manager/obs-music-manager.dll"
) | Sort-Object
$actualPluginEntries = Get-ZipEntries $pluginZip
if (($actualPluginEntries -join "|") -ne ($expectedPluginEntries -join "|")) {
    throw "Unexpected plugin zip entries: $($actualPluginEntries -join ', ')"
}

Write-Host "Packaged release $Version"
Write-Host "  app zip:    $zip ($((Get-Item -LiteralPath $zip).Length) bytes)"
Write-Host "  plugin zip: $pluginZip ($((Get-Item -LiteralPath $pluginZip).Length) bytes)"
