param(
    [string]$ObsDir = "C:\Program Files\obs-studio",
    [string]$BuildDir = "",
    [string]$ObsSourceDir = "",
    [switch]$HostTestsOnly,
    [switch]$StubObsImportLib
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
if (-not $BuildDir) { $BuildDir = Join-Path $env:TEMP "omm-plugin-build" }
New-Item -ItemType Directory -Force -Path $BuildDir | Out-Null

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
$ctest = Join-Path (Split-Path -Parent $cmake) "ctest.exe"
if (-not (Test-Path $ctest)) { $ctest = (Get-Command ctest -ErrorAction SilentlyContinue).Source }
if (-not $ctest) { throw "ctest not found (comes with CMake)" }

$cmakeBuild = Join-Path $BuildDir "cmake-build"

if ($HostTestsOnly) {
    # Host tests + plugin-tone need no OBS headers/import library.
    & $cmake -S $PSScriptRoot -B $cmakeBuild -G "Visual Studio 17 2022" -A x64 `
        "-DOMM_BUILD_OBS_PLUGIN=OFF"
    if ($LASTEXITCODE -ne 0) { throw "CMake configure failed" }
    & $cmake --build $cmakeBuild --config Release
    if ($LASTEXITCODE -ne 0) { throw "CMake build failed" }
    & $ctest --test-dir $cmakeBuild -C Release --output-on-failure
    if ($LASTEXITCODE -ne 0) { throw "Plugin host tests failed" }

    Write-Host ""
    Write-Host "Built (host only):"
    Write-Host "  host tests: $(Join-Path $cmakeBuild 'bin\Release\plugin-tests.exe')"
    Write-Host "  tone test:  $(Join-Path $cmakeBuild 'bin\Release\plugin-tone.exe')"
    exit 0
}

if (-not $libExe) { throw "lib.exe not found in Visual Studio" }
$ObsDll = Join-Path $ObsDir "bin\64bit\obs.dll"
if ($StubObsImportLib) {
    Write-Host "Generating stub obs.lib (compile/link check only; no OBS install required)"
} else {
    if (-not $dumpbin) { throw "dumpbin.exe not found in Visual Studio" }
    if (-not (Test-Path $ObsDll)) {
        throw "obs.dll not found at $ObsDll (pass -ObsDir pointing at your OBS install)"
    }
}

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
        if ($LASTEXITCODE -ne 0) { throw "Failed to clone OBS headers" }
        git -C $ObsSourceDir sparse-checkout set libobs
        if ($LASTEXITCODE -ne 0) { throw "Failed to sparse-checkout OBS libobs headers" }
    }
}
$ObsInclude = Join-Path $ObsSourceDir "libobs"
if (-not (Test-Path (Join-Path $ObsInclude "obs-module.h"))) {
    throw "OBS headers not found at $ObsInclude (pass -ObsSourceDir pointing at an OBS source checkout)"
}

# Generate obs.lib: either from the installed obs.dll exports, or (for CI
# compile/link checks without OBS) from a stub .def listing the libobs symbols
# the plugin imports. The real build must use the installed obs.dll path.
$defPath = Join-Path $BuildDir "obs.def"
$obsLib = Join-Path $BuildDir "obs.lib"
if ($StubObsImportLib) {
    $names = @(
        "blog",
        "bfree",
        "bmemdup",
        "os_gettime_ns",
        "obs_get_version_string",
        "obs_register_source_s",
        "obs_source_output_audio",
        "obs_properties_create",
        "obs_properties_add_text"
    )
} else {
    $exports = & $dumpbin /exports $ObsDll
    $names = New-Object System.Collections.Generic.List[string]
    foreach ($line in $exports) {
        if ($line -match '^\s*\d+\s+[0-9A-Fa-f]+\s+[0-9A-Fa-f]+\s+(\S+)') {
            $name = $Matches[1].Split('=')[0].Trim()
            if ($name -and -not $names.Contains($name)) { $names.Add($name) }
        }
    }
    if ($names.Count -eq 0) { throw "No exports parsed from $ObsDll" }
}
$defText = "LIBRARY obs.dll`nEXPORTS`n" + (($names | ForEach-Object { "    $_" }) -join "`n") + "`n"
Set-Content -Path $defPath -Value $defText -Encoding Ascii
& $libExe "/def:$defPath" "/machine:x64" "/out:$obsLib" | Out-Null
if ($LASTEXITCODE -ne 0) { throw "Failed to create import library" }

& $cmake -S $PSScriptRoot -B $cmakeBuild -G "Visual Studio 17 2022" -A x64 `
    "-DOMM_BUILD_OBS_PLUGIN=ON" "-DOBS_INCLUDE_DIR=$ObsInclude" "-DOBS_IMPORT_LIB=$obsLib"
if ($LASTEXITCODE -ne 0) { throw "CMake configure failed" }
& $cmake --build $cmakeBuild --config Release
if ($LASTEXITCODE -ne 0) { throw "CMake build failed" }
& $ctest --test-dir $cmakeBuild -C Release --output-on-failure
if ($LASTEXITCODE -ne 0) { throw "Plugin host tests failed" }

Write-Host ""
Write-Host "Built:"
Write-Host "  plugin:     $(Join-Path $cmakeBuild 'layout\obs-music-manager\obs-music-manager.dll')"
Write-Host "  tone test:  $(Join-Path $cmakeBuild 'bin\Release\plugin-tone.exe')"
Write-Host "  host tests: $(Join-Path $cmakeBuild 'bin\Release\plugin-tests.exe')"
Write-Host ""
Write-Host "Install for OBS 33+: copy layout\obs-music-manager to C:\ProgramData\obs-studio\plugins\obs-music-manager"
Write-Host "Install for portable OBS: copy layout\obs-music-manager to <OBS folder>\plugins\obs-music-manager"
