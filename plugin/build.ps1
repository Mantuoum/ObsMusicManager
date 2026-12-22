param(
    [string]$ObsDir = "C:\Program Files\obs-studio",
    [string]$BuildDir = "",
    [string]$ObsSourceDir = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
if (-not $BuildDir) { $BuildDir = Join-Path $env:TEMP "omm-plugin-build" }
New-Item -ItemType Directory -Force -Path $BuildDir | Out-Null

$ObsDll = Join-Path $ObsDir "bin\64bit\obs.dll"
if (-not (Test-Path $ObsDll)) {
    throw "obs.dll not found at $ObsDll (pass -ObsDir pointing at your OBS install)"
}

# Locate Visual Studio CMake/tools.
$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
$vsRoot = $null
if (Test-Path $vswhere) {
    $vsRoot = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
}
$cmake = $null
$dumpbin = $null
$libExe = $null
if ($vsRoot) {
    $candidate = Join-Path $vsRoot "Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe"
    if (Test-Path $candidate) { $cmake = $candidate }
    $msvc = Get-ChildItem (Join-Path $vsRoot "VC\Tools\MSVC") -Directory -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending | Select-Object -First 1
    if ($msvc) {
        $bin = Join-Path $msvc.FullName "bin\Hostx64\x64"
        if (Test-Path (Join-Path $bin "dumpbin.exe")) { $dumpbin = Join-Path $bin "dumpbin.exe" }
        if (Test-Path (Join-Path $bin "lib.exe")) { $libExe = Join-Path $bin "lib.exe" }
    }
}
if (-not $cmake) { $cmake = (Get-Command cmake -ErrorAction SilentlyContinue).Source }
if (-not $cmake) { throw "cmake not found (install Visual Studio C++ workload or CMake)" }
if (-not $dumpbin -or -not $libExe) { throw "dumpbin.exe/lib.exe not found in Visual Studio" }

# Fetch only the OBS 33.0.3 libobs headers unless the caller provided them.
if (-not $ObsSourceDir) {
    $ObsSourceDir = Join-Path $BuildDir "obs-33"
    if (-not (Test-Path (Join-Path $ObsSourceDir "libobs\obs-module.h"))) {
        if (Test-Path $ObsSourceDir) {
            throw "Incomplete OBS SDK folder at $ObsSourceDir; remove it with Python or pass -ObsSourceDir"
        }
        Write-Host "Fetching OBS 33.0.3 libobs headers..."
        git clone --depth 1 --branch 33.0.3 --filter=blob:none --sparse `
            https://github.com/obsproject/obs-studio.git $ObsSourceDir
        git -C $ObsSourceDir sparse-checkout set libobs
    }
}
$ObsInclude = Join-Path $ObsSourceDir "libobs"
if (-not (Test-Path (Join-Path $ObsInclude "obs-module.h"))) {
    throw "OBS headers not found at $ObsInclude (pass -ObsSourceDir pointing at an OBS source checkout)"
}

# Generate an import library from the installed obs.dll.
$defPath = Join-Path $BuildDir "obs.def"
$obsLib = Join-Path $BuildDir "obs.lib"
$exports = & $dumpbin /exports $ObsDll
$names = New-Object System.Collections.Generic.List[string]
foreach ($line in $exports) {
    if ($line -match '^\s*\d+\s+[0-9A-Fa-f]+\s+[0-9A-Fa-f]+\s+(\S+)') {
        $name = $Matches[1].Split('=')[0].Trim()
        if ($name -and -not $names.Contains($name)) { $names.Add($name) }
    }
}
if ($names.Count -eq 0) { throw "No exports parsed from $ObsDll" }
$defText = "LIBRARY obs.dll`nEXPORTS`n" + (($names | ForEach-Object { "    $_" }) -join "`n") + "`n"
Set-Content -Path $defPath -Value $defText -Encoding Ascii
& $libExe "/def:$defPath" "/machine:x64" "/out:$obsLib" | Out-Null
if ($LASTEXITCODE -ne 0) { throw "Failed to create import library" }

$cmakeBuild = Join-Path $BuildDir "cmake-build"
& $cmake -S $PSScriptRoot -B $cmakeBuild -G "Visual Studio 17 2022" -A x64 `
    "-DOBS_INCLUDE_DIR=$ObsInclude" "-DOBS_IMPORT_LIB=$obsLib"
if ($LASTEXITCODE -ne 0) { throw "CMake configure failed" }
& $cmake --build $cmakeBuild --config Release
if ($LASTEXITCODE -ne 0) { throw "CMake build failed" }

Write-Host ""
Write-Host "Built:"
Write-Host "  plugin:    $(Join-Path $cmakeBuild 'layout\obs-music-manager\obs-music-manager.dll')"
Write-Host "  tone test: $(Join-Path $cmakeBuild 'bin\Release\plugin-tone.exe')"
Write-Host ""
Write-Host "Install for OBS 33+: copy layout\obs-music-manager to C:\ProgramData\obs-studio\plugins\obs-music-manager"
Write-Host "Install for portable OBS: copy layout\obs-music-manager to <OBS folder>\plugins\obs-music-manager"
