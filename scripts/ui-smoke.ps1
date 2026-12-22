# Headless UI smoke test: launches the debug exe on demo scenes at 1280x800 and 960x600
# with a fresh temporary OMM_CONFIG_DIR, checks each snapshot is a non-empty PNG and that
# the accessibility tree contains the expected element keys (and not removed ones).
# Usage: powershell -ExecutionPolicy Bypass -File scripts\ui-smoke.ps1

param(
    [string]$Exe = ''
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($Exe)) {
    $Exe = Join-Path $repo 'target\debug\obs-music-manager.exe'
}
if (-not [System.IO.File]::Exists($Exe)) {
    Write-Host 'Debug exe not found; running cargo build...'
    Push-Location $repo
    try {
        & cargo build
    } finally {
        Pop-Location
    }
}
if (-not [System.IO.File]::Exists($Exe)) {
    throw "Debug exe not found after build: $Exe"
}
$Exe = (Resolve-Path -LiteralPath $Exe).Path

# Per-scene required tree keys (checked at both sizes). Absent keys guard removed UI.
$scenes = @(
    @{
        Scene = 'demo'
        Keys = @('scene-card-0', 'playlist-name', 'pl-item-0', 'lib-track-3', 'transport-play', 'open-log', 'library-import')
        Absent = @()
    },
    @{
        Scene = 'demo-box'
        Keys = @('pl-card-0', 'lib-card-1', 'library-import-folder', 'transport-play')
        Absent = @()
    },
    @{
        Scene = 'demo-scaled'
        Keys = @('scene-card-0', 'pl-item-0', 'lib-track-3', 'transport-play')
        Absent = @()
    },
    @{
        Scene = 'demo-box-scaled'
        Keys = @('pl-card-0', 'lib-card-1', 'transport-play')
        Absent = @()
    },
    @{
        Scene = 'demo-scaled-small'
        Keys = @('pl-item-0', 'lib-track-3', 'transport-play')
        Absent = @()
    },
    @{
        Scene = 'demo-toast-error'
        Keys = @('toast-close', 'toast-message')
        Absent = @()
    },
    @{
        Scene = 'demo-shortcuts'
        Keys = @('shortcut-row-play-pause', 'shortcut-row-quit', 'shortcut-global-enabled')
        Absent = @()
    },
    @{
        Scene = 'demo-settings-playback'
        Keys = @('settings-tab-playback', 'playback-onenter-fresh', 'playback-onenter-resume', 'playback-onenter-restart', 'settings-transition-mode', 'settings-pause-crossfade', 'settings-track-crossfade')
        Absent = @()
    },
    @{
        Scene = 'demo-settings-appearance'
        Keys = @('settings-tab-appearance', 'theme-card-graphite', 'settings-library-view', 'settings-playlist-view', 'settings-item-scale')
        Absent = @('settings-library-scale', 'settings-playlist-scale')
    },
    @{
        Scene = 'demo-offline'
        Keys = @('scenes-empty', 'playlist-empty', 'transport-play', 'open-log', 'scenes-open-settings')
        Absent = @()
    },
    @{
        Scene = 'demo-log'
        Keys = @('log-dialog-layer', 'log-dialog-dialog', 'log-lines')
        Absent = @()
    },
    @{
        Scene = 'demo-settings-audio'
        Keys = @('settings-tab-audio', 'settings-audio', 'audio-device-card', 'audio-volume-card', 'audio-preview-card', 'audio-refresh-devices', 'set-device-trigger', 'settings-preview-device-trigger', 'settings-volume-slider', 'settings-volume-label', 'settings-preview-volume-slider', 'settings-preview-volume-label')
        Absent = @()
    },
    @{
        Scene = 'demo-settings-about'
        Keys = @('settings-tab-about', 'settings-about', 'about-app-card', 'about-credits-card', 'about-repo-url', 'about-open-repo', 'about-open-help', 'about-open-obs')
        Absent = @()
    },
    @{
        Scene = 'demo-help'
        Keys = @('screen-help', 'help-scroll', 'help-open-shortcuts', 'help-open-settings')
        Absent = @('shortcut-rows', 'shortcuts-play-toggle')
    },
    @{
        Scene = 'demo-confirm'
        Keys = @('confirm-remove-tracks-dialog', 'confirm-remove-tracks-layer', 'confirm-remove-tracks-scrim', 'screen-main')
        Absent = @('confirm-delete-theme-dialog', 'confirm-delete-group-dialog')
    },
    @{
        Scene = 'demo-custom-theme'
        Keys = @('settings-tab-appearance', 'settings-appearance', 'theme-card-graphite', 'theme-card-ocean-custom', 'theme-custom-themes', 'theme-custom-row-ocean-custom', 'theme-delete-ocean-custom')
        Absent = @('theme-delete-graphite', 'theme-delete-latte')
    },
    @{
        Scene = 'demo-toast-warning'
        Keys = @('toast', 'toast-close', 'toast-message')
        Absent = @()
    }
)
$sizes = @('1280x800', '960x600')

function Invoke-Headless {
    param(
        [string]$Path,
        [string[]]$Arguments
    )
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $Path @Arguments 2>$null | Out-Null
        return $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previous
    }
}

function Test-Png([string]$Path) {
    if (-not [System.IO.File]::Exists($Path)) { return 'missing PNG' }
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 5000) { return "PNG too small ($($bytes.Length) bytes)" }
    if ($bytes.Length -lt 8 -or $bytes[0] -ne 0x89 -or $bytes[1] -ne 0x50 -or $bytes[2] -ne 0x4E -or $bytes[3] -ne 0x47) {
        return 'not a PNG file'
    }
    return $null
}

$tempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('omm-ui-smoke-' + [guid]::NewGuid().ToString('N'))
[System.IO.Directory]::CreateDirectory($tempRoot) | Out-Null
$oldConfig = $env:OMM_CONFIG_DIR
$oldLayout = $env:OMM_UI_LAYOUT
$failures = New-Object System.Collections.Generic.List[string]
$runs = 0

try {
    foreach ($entry in $scenes) {
        foreach ($size in $sizes) {
            $runs += 1
            $scene = $entry.Scene
            $tag = $scene + '-' + ($size -replace 'x', '_')
            $cfg = Join-Path $tempRoot ('cfg-' + $tag + '-' + [guid]::NewGuid().ToString('N'))
            $png = Join-Path $tempRoot ($tag + '.png')
            $treePath = Join-Path $tempRoot ($tag + '.json')
            $env:OMM_CONFIG_DIR = $cfg
            $env:OMM_UI_LAYOUT = $null

            $code = Invoke-Headless -Path $Exe -Arguments @('--scene', $scene, '--size', $size, '--snap', $png, '--tree', $treePath)
            $errors = New-Object System.Collections.Generic.List[string]
            if ($code -ne 0) { $errors.Add("exit code $code") }
            $pngError = Test-Png $png
            if ($null -ne $pngError) { $errors.Add($pngError) }

            if (-not [System.IO.File]::Exists($treePath)) {
                $errors.Add('missing tree JSON')
            } else {
                try {
                    $tree = Get-Content -Raw -LiteralPath $treePath | ConvertFrom-Json
                    $elements = @($tree.elements)
                    if ($elements.Count -eq 0) { $errors.Add('empty tree elements') }
                    $keyMap = @{}
                    foreach ($el in $elements) {
                        $k = [string]$el.key
                        if (-not [string]::IsNullOrEmpty($k)) { $keyMap[$k] = $el }
                    }
                    foreach ($k in $entry.Keys) {
                        if (-not $keyMap.ContainsKey($k)) { $errors.Add("missing key '$k'") }
                    }
                    foreach ($k in $entry.Absent) {
                        if ($keyMap.ContainsKey($k)) { $errors.Add("removed key still present '$k'") }
                    }
                    if ($scene -eq 'demo-settings-appearance' -and $keyMap.ContainsKey('settings-item-scale')) {
                        $label = [string]$keyMap['settings-item-scale'].label
                        if ($label -ne 'Item scale') { $errors.Add("settings-item-scale label '$label' (expected 'Item scale')") }
                    }
                } catch {
                    $errors.Add("bad tree JSON: $($_.Exception.Message)")
                }
            }

            if ($errors.Count -gt 0) {
                $msg = "$scene @ $size : " + ($errors -join '; ')
                $failures.Add($msg)
                Write-Host "[FAIL] $msg"
            } else {
                Write-Host "[ok] $scene @ $size"
            }
        }
    }
} finally {
    $env:OMM_CONFIG_DIR = $oldConfig
    $env:OMM_UI_LAYOUT = $oldLayout
    try {
        if ([System.IO.Directory]::Exists($tempRoot)) {
            [System.IO.Directory]::Delete($tempRoot, $true)
        }
    } catch {
        Write-Warning "Could not remove temp dir $tempRoot : $($_.Exception.Message)"
    }
}

if ($failures.Count -gt 0) {
    Write-Host ("UI smoke failed: {0} of {1} checks failed." -f $failures.Count, $runs)
    exit 1
}
Write-Host ("UI smoke passed: {0} headless runs across {1} scenes at {2}." -f $runs, $scenes.Count, ($sizes -join ', '))
exit 0
