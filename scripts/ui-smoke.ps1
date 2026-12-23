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
        Keys = @('settings-tab-audio', 'settings-audio', 'audio-device-card', 'audio-volume-card', 'audio-preview-card', 'audio-refresh-devices', 'set-device-trigger', 'settings-preview-device-trigger', 'settings-volume-slider', 'settings-volume-label', 'settings-preview-volume-slider', 'settings-preview-volume-label', 'audio-route-note', 'audio-engine-line')
        Absent = @('audio-route-current')
        Text = @{
            'audio-route-note' = @('Applies to the VB-Cable audio route only')
            'audio-engine-line' = @('CABLE Input (VB-Audio Virtual Cable)')
        }
    },
    @{
        Scene = 'demo-settings-audio-plugin'
        Keys = @('settings-tab-audio', 'settings-audio', 'audio-device-card', 'audio-route-note', 'audio-route-current', 'audio-engine-line', 'set-device-trigger', 'settings-preview-device-trigger', 'settings-preview-volume-slider')
        Absent = @()
        Text = @{
            'audio-route-current' = @('OBS plugin (direct)', 'not in use for main playback')
            'audio-route-note' = @('Applies to the VB-Cable audio route only')
            'audio-engine-line' = @('OBS source plugin (direct)')
        }
        NotText = @{ 'audio-engine-line' = @('CABLE Input (VB-Audio Virtual Cable)') }
    },
    @{
        Scene = 'demo-settings'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-status', 'obs-host', 'obs-port', 'obs-source', 'obs-save', 'obs-setup-source', 'obs-audio-route-card', 'obs-route-cable', 'obs-route-plugin', 'obs-plugin-link-card', 'obs-plugin-link-state', 'obs-plugin-install', 'obs-plugin-state', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-clear-folder', 'obs-error')
        Disabled = @('obs-setup-source')
        Visible = @('obs-host', 'obs-port')
        Above = @{
            'obs-host' = 'obs-audio-route-card'
            'obs-port' = 'obs-audio-route-card'
        }
        Text = @{
            'obs-status' = @('Not connected')
            'obs-plugin-obs-note' = @('will install the plugin files to disk')
        }
        NotText = @{ 'obs-status' = @('Connected') }
        Help = @{ 'obs-setup-source' = @('OBS is offline') }
    },
    @{
        Scene = 'demo-settings-obs'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-status', 'obs-host', 'obs-port', 'obs-source', 'obs-save', 'obs-setup-source', 'obs-audio-route-card', 'obs-route-cable', 'obs-route-plugin', 'obs-plugin-link-card', 'obs-plugin-link-state', 'obs-plugin-install-card', 'obs-plugin-state', 'obs-plugin-target-0', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-choose-folder', 'obs-plugin-obs-row-0', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-clear-folder')
        Text = @{ 'obs-plugin-obs-note' = @('close and reopen OBS') }
        NotText = @{ 'obs-plugin-obs-note' = @('stages the plugin') }
        AnyText = @('Bundled plugin v0.1.0 (GPL-2.0-or-later, protocol 1).')
        AnyNotText = @('Bundled plugin\ v0.1.0')
        A11yNames = @{ 'obs-password' = 'OBS WebSocket password' }
        A11yDescendantRole = @{ 'obs-password' = 'password-input' }
    },
    @{
        Scene = 'demo-plugin-connected'
        Keys = @('settings-tab-obs', 'obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-link-stats', 'obs-plugin-state', 'obs-plugin-install', 'obs-plugin-obs-row-0', 'obs-setup-source')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-obs-note')
        Text = @{ 'obs-plugin-state' = @('Plugin installed and current') }
    },
    @{
        Scene = 'demo-plugin-upgrade'
        Keys = @('obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-state', 'obs-plugin-pending', 'obs-plugin-restart-obs', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-detail')
        Text = @{
            'obs-plugin-link-state' = @('upgrade staged')
            'obs-plugin-obs-note' = @('Restart OBS now', 'close and reopen OBS')
        }
        NotText = @{ 'obs-plugin-link-state' = @('restart OBS') }
    },
    @{
        Scene = 'demo-plugin-elevation'
        Keys = @('obs-plugin-state', 'obs-plugin-detail', 'obs-plugin-install', 'obs-plugin-choose-folder', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending')
        Text = @{ 'obs-plugin-obs-note' = @('retry the action you clicked', 'Install / Upgrade plugin for OBS', 'Uninstall plugin') }
    },
    @{
        Scene = 'demo-plugin-deferred'
        Keys = @('obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-state', 'obs-plugin-pending', 'obs-plugin-restart-obs', 'obs-plugin-obs-note', 'obs-plugin-install')
        Absent = @('obs-plugin-clear-folder', 'obs-plugin-detail')
        Disabled = @('obs-plugin-restart-obs')
        Text = @{
            'obs-plugin-link-state' = @('upgrade staged')
            'obs-plugin-obs-note' = @('Restart OBS now', 'deferred')
        }
    },
    @{
        Scene = 'demo-plugin-error'
        Keys = @('obs-status', 'obs-host', 'obs-setup-source', 'obs-plugin-state', 'obs-plugin-detail', 'obs-plugin-selected-obs', 'obs-plugin-clear-folder', 'obs-plugin-obs-empty', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-choose-folder', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending')
        Disabled = @('obs-plugin-install', 'obs-plugin-uninstall', 'obs-setup-source')
        Visible = @('obs-host', 'obs-plugin-clear-folder', 'obs-plugin-choose-folder')
        Text = @{
            'obs-status' = @('Not connected')
            'obs-plugin-selected-obs' = @('D:\Games\OBS', '(not valid)')
            'obs-plugin-detail' = @('Invalid OBS folder:')
            'obs-plugin-obs-note' = @('Use automatic discovery')
        }
        NotText = @{ 'obs-status' = @('Connected') }
        Help = @{
            'obs-plugin-install' = @('Use automatic discovery or choose a valid OBS folder first')
            'obs-plugin-uninstall' = @('No installed plugin files found to remove')
            'obs-setup-source' = @('OBS is offline')
        }
    },
    @{
        Scene = 'demo-plugin-rejected'
        Keys = @('settings-obs', 'obs-plugin-state', 'obs-plugin-detail', 'obs-plugin-selected-obs', 'obs-plugin-clear-folder', 'obs-plugin-choose-folder', 'obs-plugin-obs-row-0', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-obs-note', 'toast', 'toast-message')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending')
        Disabled = @('obs-plugin-install', 'obs-plugin-uninstall')
        Visible = @('obs-plugin-clear-folder', 'obs-plugin-choose-folder')
        Text = @{
            'obs-plugin-selected-obs' = @('D:\Games\OBS', '(not valid)')
            'obs-plugin-detail' = @('Invalid OBS folder:')
            'toast-message' = @('No obs64.exe found')
            'obs-plugin-obs-note' = @('Use automatic discovery')
        }
        Help = @{
            'obs-plugin-install' = @('Use automatic discovery or choose a valid OBS folder first')
            'obs-plugin-uninstall' = @('No installed plugin files found to remove')
        }
    },
    @{
        Scene = 'demo-plugin-route-offline'
        Keys = @('plugin-link-chip', 'status-audio', 'status-audio-text', 'now-playing-title', 'transport-play')
        Absent = @()
        Label = @{ 'plugin-link-chip' = @('Plugin link: error') }
        Focusable = @('plugin-link-chip')
        MinHeight = @{ 'plugin-link-chip' = 24 }
        Text = @{ 'status-audio-text' = @('plugin link error') }
    },
    @{
        Scene = 'demo-setup-message'
        Keys = @('settings-tab-obs', 'obs-status', 'obs-route-cable', 'obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-state', 'obs-setup-source', 'obs-setup-message')
        Absent = @()
        Visible = @('obs-setup-source', 'obs-setup-message')
        Checked = @{
            'obs-route-plugin' = $true
            'obs-route-cable' = $false
        }
        Text = @{
            'obs-plugin-state' = @('Plugin installed and current')
            'obs-plugin-link-state' = @('audio route: OBS plugin (direct)')
        }
        AnyText = @("Plugin source 'Scene Music (Direct)' added to 2 scenes (2 added). The VB-Cable source 'Scene Music' is left in place.")
    },
    @{
        Scene = 'demo-plugin-incompatible'
        Keys = @('obs-plugin-link-state', 'obs-plugin-state', 'obs-plugin-detail', 'obs-plugin-install')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-obs-note')
        Disabled = @('obs-plugin-install')
        NotText = @{ 'obs-plugin-detail' = @('close and reopen OBS') }
    },
    @{
        Scene = 'demo-plugin-working'
        Keys = @('obs-plugin-state', 'obs-plugin-detail', 'obs-plugin-pending', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-obs-list')
        Absent = @('obs-plugin-obs-note', 'obs-plugin-restart-obs')
        Disabled = @('obs-plugin-install', 'obs-plugin-uninstall')
        Text = @{ 'obs-plugin-state' = @('Working') }
        Help = @{
            'obs-plugin-uninstall' = @('Uninstall is unavailable while a plugin install or update is running')
        }
    },
    @{
        Scene = 'demo-plugin-outdated'
        Keys = @('obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-state', 'obs-plugin-target-0', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending')
        Text = @{
            'obs-plugin-state' = @('Plugin is older than bundled')
            'obs-plugin-obs-note' = @('close and reopen OBS')
        }
    },
    @{
        Scene = 'demo-plugin-nohandshake'
        Keys = @('obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-link-detail', 'obs-plugin-state', 'obs-plugin-detail', 'obs-plugin-target-0', 'obs-plugin-install')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-obs-note')
        Text = @{
            'obs-plugin-state' = @('waiting for OBS handshake')
            'obs-plugin-link-detail' = @('Set up OBS source', 'already installed')
            'obs-plugin-detail' = @('click Set up OBS source')
        }
    },
    @{
        Scene = 'demo-plugin-unsupported'
        Keys = @('obs-plugin-state', 'obs-plugin-detail', 'obs-plugin-obs-row-0', 'obs-plugin-install', 'obs-plugin-uninstall')
        Absent = @('obs-plugin-obs-note', 'obs-plugin-restart-obs', 'obs-plugin-pending')
        Disabled = @('obs-plugin-install', 'obs-plugin-uninstall')
        Text = @{ 'obs-plugin-state' = @('OBS 33 or newer is required') }
    },
    @{
        Scene = 'demo-plugin-selected-folder'
        Keys = @('obs-route-plugin', 'obs-plugin-state', 'obs-plugin-selected-obs', 'obs-plugin-clear-folder', 'obs-plugin-obs-row-0', 'obs-plugin-target-0', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending')
        Text = @{
            'obs-plugin-selected-obs' = @('D:\PortableOBS')
            'obs-plugin-obs-note' = @('close and reopen OBS')
        }
        NotText = @{ 'obs-plugin-selected-obs' = @('(not valid)') }
    },
    @{
        Scene = 'demo-confirm-uninstall-plugin'
        Keys = @('confirm-uninstall-plugin-dialog', 'confirm-uninstall-plugin-ok', 'confirm-uninstall-plugin-layer', 'confirm-uninstall-plugin-scrim', 'screen-main')
        Absent = @('confirm-remove-tracks-dialog', 'confirm-delete-theme-dialog', 'confirm-delete-group-dialog', 'confirm-uninstall-plugin')
    },
    @{
        Scene = 'demo-settings-about'
        Keys = @('settings-tab-about', 'settings-about', 'about-app-card', 'about-credits-card', 'about-repo-url', 'about-open-repo', 'about-open-help', 'about-open-obs')
        Absent = @()
    },
    @{
        Scene = 'demo-help'
        Keys = @('screen-help', 'help-scroll', 'help-open-shortcuts', 'help-open-settings', 'help-plugin-direct', 'help-plugin-routing')
        Absent = @('shortcut-rows', 'shortcuts-play-toggle')
        AnyText = @(
            'The app only changes OBS when you click Set up OBS source, Install / Upgrade plugin for OBS, confirm Uninstall plugin, or click Restart OBS now.',
            'Nothing is installed automatically',
            'Install / Upgrade plugin for OBS'
        )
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

function Find-A11yNode($node, [string]$Key) {
    if ($null -eq $node) { return $null }
    if ([string]$node.key -eq $Key) { return $node }
    foreach ($child in @($node.children)) {
        $found = Find-A11yNode $child $Key
        if ($null -ne $found) { return $found }
    }
    return $null
}

function Test-A11yRole($node, [string]$Role) {
    if ($null -eq $node) { return $false }
    if ([string]$node.role -eq $Role) { return $true }
    foreach ($child in @($node.children)) {
        if (Test-A11yRole $child $Role) { return $true }
    }
    return $false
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
                    if ($scene -eq 'demo-settings-obs') {
                        $dims = $size -split 'x'
                        $viewW = [double]$dims[0]
                        $viewH = [double]$dims[1]
                        $visibleKeys = if ($size -eq '1280x800') {
                            @('obs-setup-source', 'obs-audio-route-card', 'obs-route-cable', 'obs-route-plugin', 'obs-plugin-link-card', 'obs-plugin-install', 'obs-plugin-obs-note', 'obs-host')
                        } else {
                            @('obs-setup-source', 'obs-audio-route-card', 'obs-route-cable', 'obs-route-plugin', 'obs-plugin-link-card', 'obs-plugin-install', 'obs-plugin-obs-note')
                        }
                        foreach ($vk in $visibleKeys) {
                            if (-not $keyMap.ContainsKey($vk)) { $errors.Add("viewport check missing key '$vk'"); continue }
                            $rect = @($keyMap[$vk].rect)
                            if ($rect.Count -lt 4) { $errors.Add("key '$vk' has no rect"); continue }
                            $rx = [double]$rect[0]; $ry = [double]$rect[1]; $rw = [double]$rect[2]; $rh = [double]$rect[3]
                            if ($rx -lt 0 -or $ry -lt 0 -or ($rx + $rw) -gt $viewW -or ($ry + $rh) -gt $viewH) {
                                $errors.Add("key '$vk' outside ${size} viewport at [${rx},${ry},${rw},${rh}]")
                            }
                        }
                    }
                    if ($entry.ContainsKey('Disabled')) {
                        foreach ($dk in $entry.Disabled) {
                            if (-not $keyMap.ContainsKey($dk)) { $errors.Add("disabled check missing key '$dk'"); continue }
                            $del = $keyMap[$dk]
                            if ($del.disabled -ne $true) { $errors.Add("key '$dk' should be disabled") }
                            if ($del.focusable -ne $false) { $errors.Add("key '$dk' should not be focusable while disabled") }
                        }
                    }
                    if ($entry.ContainsKey('Text')) {
                        foreach ($tk in $entry.Text.Keys) {
                            if (-not $keyMap.ContainsKey($tk)) { $errors.Add("text check missing key '$tk'"); continue }
                            $actual = [string]$keyMap[$tk].text
                            foreach ($needle in @($entry.Text[$tk])) {
                                if (-not $actual.Contains($needle)) { $errors.Add("key '$tk' text '$actual' missing '$needle'") }
                            }
                        }
                    }
                    if ($entry.ContainsKey('NotText')) {
                        foreach ($tk in $entry.NotText.Keys) {
                            if (-not $keyMap.ContainsKey($tk)) { $errors.Add("not-text check missing key '$tk'"); continue }
                            $actual = [string]$keyMap[$tk].text
                            foreach ($needle in @($entry.NotText[$tk])) {
                                if ($actual.Contains($needle)) { $errors.Add("key '$tk' text '$actual' should not contain '$needle'") }
                            }
                        }
                    }
                    if ($entry.ContainsKey('Help')) {
                        foreach ($hk in $entry.Help.Keys) {
                            if (-not $keyMap.ContainsKey($hk)) { $errors.Add("help check missing key '$hk'"); continue }
                            $actual = [string]$keyMap[$hk].help
                            if ([string]::IsNullOrEmpty($actual)) { $actual = [string]$keyMap[$hk].description }
                            foreach ($needle in @($entry.Help[$hk])) {
                                if (-not $actual.Contains($needle)) { $errors.Add("key '$hk' help '$actual' missing '$needle'") }
                            }
                        }
                    }
                    if ($entry.ContainsKey('AnyText')) {
                        $allTexts = @()
                        foreach ($el in $elements) {
                            $t = [string]$el.text
                            if (-not [string]::IsNullOrEmpty($t)) { $allTexts += $t }
                        }
                        foreach ($needle in @($entry.AnyText)) {
                            $found = $false
                            foreach ($t in $allTexts) {
                                if ($t.Contains($needle)) { $found = $true; break }
                            }
                            if (-not $found) { $errors.Add("no element text contains '$needle'") }
                        }
                    }
                    if ($entry.ContainsKey('AnyNotText')) {
                        foreach ($el in $elements) {
                            $t = [string]$el.text
                            if ([string]::IsNullOrEmpty($t)) { continue }
                            foreach ($needle in @($entry.AnyNotText)) {
                                if ($t.Contains($needle)) { $errors.Add("element text '$t' should not contain '$needle'") }
                            }
                        }
                    }
                    if ($entry.ContainsKey('Label')) {
                        foreach ($lk in $entry.Label.Keys) {
                            if (-not $keyMap.ContainsKey($lk)) { $errors.Add("label check missing key '$lk'"); continue }
                            $actual = [string]$keyMap[$lk].label
                            foreach ($needle in @($entry.Label[$lk])) {
                                if (-not $actual.Contains($needle)) { $errors.Add("key '$lk' label '$actual' missing '$needle'") }
                            }
                        }
                    }
                    if ($entry.ContainsKey('Focusable')) {
                        foreach ($fk in $entry.Focusable) {
                            if (-not $keyMap.ContainsKey($fk)) { $errors.Add("focusable check missing key '$fk'"); continue }
                            if ($keyMap[$fk].focusable -ne $true) { $errors.Add("key '$fk' should be focusable") }
                            if ([string]$keyMap[$fk].role -ne 'button') { $errors.Add("key '$fk' role '$($keyMap[$fk].role)' (expected 'button')") }
                        }
                    }
                    if ($entry.ContainsKey('Visible')) {
                        $dims = $size -split 'x'
                        $viewW = [double]$dims[0]
                        $viewH = [double]$dims[1]
                        foreach ($vk in $entry.Visible) {
                            if (-not $keyMap.ContainsKey($vk)) { $errors.Add("visible check missing key '$vk'"); continue }
                            $rect = @($keyMap[$vk].rect)
                            if ($rect.Count -lt 4) { $errors.Add("key '$vk' has no rect"); continue }
                            $rx = [double]$rect[0]; $ry = [double]$rect[1]; $rw = [double]$rect[2]; $rh = [double]$rect[3]
                            if ($rx -lt 0 -or $ry -lt 0 -or ($rx + $rw) -gt $viewW -or ($ry + $rh) -gt $viewH) {
                                $errors.Add("key '$vk' outside ${size} viewport at [${rx},${ry},${rw},${rh}]")
                            }
                        }
                    }
                    if ($entry.ContainsKey('A11yNames')) {
                        foreach ($ak in $entry.A11yNames.Keys) {
                            $node = Find-A11yNode $tree.accessibility $ak
                            if ($null -eq $node) { $errors.Add("a11y name check missing node '$ak'"); continue }
                            $actual = [string]$node.name
                            if ([string]::IsNullOrWhiteSpace($actual)) { $errors.Add("a11y node '$ak' has empty name") }
                            $expected = [string]$entry.A11yNames[$ak]
                            if (-not $actual.Contains($expected)) { $errors.Add("a11y node '$ak' name '$actual' (expected to contain '$expected')") }
                        }
                    }
                    if ($entry.ContainsKey('A11yRoles')) {
                        foreach ($ar in $entry.A11yRoles) {
                            if (-not (Test-A11yRole $tree.accessibility $ar)) { $errors.Add("a11y tree missing role '$ar'") }
                        }
                    }
                    if ($entry.ContainsKey('A11yDescendantRole')) {
                        foreach ($ak in $entry.A11yDescendantRole.Keys) {
                            $node = Find-A11yNode $tree.accessibility $ak
                            if ($null -eq $node) { $errors.Add("a11y descendant check missing node '$ak'"); continue }
                            $expectedRole = [string]$entry.A11yDescendantRole[$ak]
                            if (-not (Test-A11yRole $node $expectedRole)) {
                                $errors.Add("a11y node '$ak' has no descendant role '$expectedRole'")
                            }
                        }
                    }
                    if ($entry.ContainsKey('MinHeight')) {
                        foreach ($mk in $entry.MinHeight.Keys) {
                            if (-not $keyMap.ContainsKey($mk)) { $errors.Add("min-height check missing key '$mk'"); continue }
                            $rect = @($keyMap[$mk].rect)
                            if ($rect.Count -lt 4) { $errors.Add("key '$mk' has no rect"); continue }
                            $mh = [double]$rect[3]
                            $expectedMin = [double]$entry.MinHeight[$mk]
                            if ($mh -lt $expectedMin) { $errors.Add("key '$mk' height $mh < $expectedMin") }
                        }
                    }
                    if ($entry.ContainsKey('Above')) {
                        foreach ($ak in $entry.Above.Keys) {
                            $target = [string]$entry.Above[$ak]
                            if (-not $keyMap.ContainsKey($ak)) { $errors.Add("above check missing key '$ak'"); continue }
                            if (-not $keyMap.ContainsKey($target)) { $errors.Add("above check missing target '$target'"); continue }
                            $a = @($keyMap[$ak].rect)
                            $b = @($keyMap[$target].rect)
                            if ($a.Count -lt 4 -or $b.Count -lt 4) { $errors.Add("above check missing rect for '$ak'/'$target'"); continue }
                            $aBottom = [double]$a[1] + [double]$a[3]
                            $bTop = [double]$b[1]
                            if ($aBottom -gt $bTop) {
                                $errors.Add("key '$ak' (bottom $aBottom) is not above '$target' (top $bTop)")
                            }
                        }
                    }
                    if ($entry.ContainsKey('Checked')) {
                        foreach ($ck in $entry.Checked.Keys) {
                            $node = Find-A11yNode $tree.accessibility $ck
                            if ($null -eq $node) { $errors.Add("checked check missing a11y node '$ck'"); continue }
                            $states = @($node.states | ForEach-Object { [string]$_ })
                            $expectedChecked = [bool]$entry.Checked[$ck]
                            $isChecked = $states -contains 'checked'
                            $isUnchecked = $states -contains 'unchecked'
                            if ($expectedChecked -and (-not $isChecked -or $isUnchecked)) {
                                $errors.Add("key '$ck' a11y states [$($states -join ',')] (expected checked)")
                            }
                            if ((-not $expectedChecked) -and (-not $isUnchecked -or $isChecked)) {
                                $errors.Add("key '$ck' a11y states [$($states -join ',')] (expected unchecked)")
                            }
                        }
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
