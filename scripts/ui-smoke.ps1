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
# Visible checks require the full rect inside the viewport at both sizes; Fit1280 requires it
# at 1280x800 only (every tab fits one 1280x800 viewport; About credits may scroll at 960x600).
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
        Scene = 'demo-toast-warning'
        Keys = @('toast', 'toast-close', 'toast-message')
        Absent = @()
    },
    @{
        Scene = 'demo-shortcuts'
        Keys = @('shortcut-row-play-pause', 'shortcut-row-quit', 'shortcut-global-enabled')
        Absent = @()
    },
    @{
        Scene = 'demo-settings-playback'
        Keys = @('settings-tab-playback', 'settings-open-help', 'settings-playback', 'playback-default-card', 'playback-onenter-fresh', 'playback-onenter-resume', 'playback-onenter-restart', 'playback-onenter-hint', 'playback-transition-card', 'settings-transition-mode', 'settings-transition-slider', 'settings-transition-value', 'settings-pause-crossfade', 'settings-track-crossfade')
        Absent = @('settings-library-scale', 'settings-playlist-scale')
        Visible = @('playback-default-card', 'playback-onenter-fresh', 'playback-onenter-restart', 'settings-transition-mode', 'settings-transition-slider', 'settings-transition-value', 'settings-pause-crossfade', 'settings-track-crossfade')
        Fit1280 = @('playback-default-card', 'playback-transition-card', 'settings-track-crossfade')
        Label = @{
            'playback-onenter-fresh' = @('Fresh')
            'playback-onenter-resume' = @('Resume')
            'playback-onenter-restart' = @('Restart')
        }
        Text = @{
            'playback-onenter-hint' = @('Start the next track')
            'settings-transition-value' = @('500 ms')
        }
        AnyNotText = @('Shuffle, Ordered and Pause', 'Cut replaces the current audio immediately', 'When a scene becomes active default for a playlist')
    },
    @{
        Scene = 'demo-settings-appearance'
        Keys = @('settings-tab-appearance', 'settings-open-help', 'settings-appearance', 'theme-card-graphite', 'theme-card-macchiato', 'theme-card-mocha', 'theme-card-frappe', 'theme-card-latte', 'theme-import', 'theme-template', 'theme-reload', 'appearance-views-card', 'settings-library-view', 'settings-playlist-view', 'settings-item-scale', 'appearance-window-card', 'set-minimize-to-tray', 'set-start-minimized')
        Absent = @('settings-library-scale', 'settings-playlist-scale', 'theme-custom-themes')
        Visible = @('theme-card-graphite', 'theme-card-macchiato', 'theme-card-mocha', 'theme-card-frappe', 'theme-card-latte', 'theme-import', 'theme-reload', 'settings-library-view', 'settings-playlist-view', 'settings-item-scale')
        SameRow = @('theme-card-graphite', 'theme-card-macchiato', 'theme-card-mocha', 'theme-card-frappe', 'theme-card-latte')
        Fit1280 = @('theme-card-graphite', 'theme-card-latte', 'theme-reload', 'appearance-views-card', 'appearance-window-card', 'set-start-minimized')
        MinHeight = @{ 'theme-import' = 24; 'theme-template' = 24; 'theme-reload' = 24 }
        AnyNotText = @('panel-deep', 'card_hover', 'accent_soft', 'Import a theme JSON file into config/themes using the same palette tokens', 'How items are laid out in the Library and Scene Playlist panels')
    },
    @{
        Scene = 'demo-custom-theme'
        Keys = @('settings-tab-appearance', 'settings-appearance', 'theme-card-graphite', 'theme-card-latte', 'theme-custom-themes', 'theme-custom-row-ocean-custom', 'theme-delete-ocean-custom', 'theme-import', 'theme-template', 'theme-reload')
        Absent = @('theme-delete-graphite', 'theme-delete-latte', 'theme-card-ocean-custom', 'theme-use-ocean-custom')
        SameRow = @('theme-card-graphite', 'theme-card-macchiato', 'theme-card-mocha', 'theme-card-frappe', 'theme-card-latte')
        AnyText = @('Ocean Custom', 'Active')
        MinHeight = @{ 'theme-delete-ocean-custom' = 24 }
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
        Keys = @('settings-tab-audio', 'settings-open-help', 'settings-audio', 'audio-device-card', 'audio-volume-card', 'audio-preview-card', 'audio-refresh-devices', 'set-device-trigger', 'settings-preview-device-trigger', 'settings-volume-slider', 'settings-volume-label', 'settings-preview-volume-slider', 'settings-preview-volume-label', 'audio-route-note', 'audio-engine-line')
        Absent = @('audio-route-current')
        Visible = @('audio-volume-card', 'audio-device-card', 'audio-preview-card', 'audio-refresh-devices', 'settings-volume-slider', 'settings-preview-volume-slider')
        Fit1280 = @('audio-preview-card', 'settings-preview-volume-slider')
        Text = @{
            'audio-route-note' = @('Used only on the VB-Cable route')
            'audio-engine-line' = @('CABLE Input (VB-Audio Virtual Cable)')
            'settings-volume-label' = @('80%')
            'settings-preview-volume-label' = @('50%')
        }
        AnyText = @('Music volume')
        MinHeight = @{ 'audio-refresh-devices' = 24 }
        AnyNotText = @('How the routing works', 'Applies to the VB-Cable audio route only')
    },
    @{
        Scene = 'demo-settings-audio-plugin'
        Keys = @('settings-tab-audio', 'settings-audio', 'audio-device-card', 'audio-volume-card', 'audio-preview-card', 'audio-route-note', 'audio-engine-line', 'set-device-trigger', 'settings-preview-device-trigger', 'settings-preview-volume-slider', 'audio-refresh-devices')
        Absent = @('audio-route-current')
        Disabled = @('set-device-trigger')
        Visible = @('audio-device-card', 'audio-preview-card', 'audio-refresh-devices', 'settings-preview-volume-slider')
        Text = @{
            'audio-route-note' = @('Used only on the VB-Cable route', 'switch to VB-Cable in Settings', 'to change it')
            'audio-engine-line' = @('OBS source plugin (direct)')
        }
        NotText = @{ 'audio-engine-line' = @('CABLE Input') }
        MinHeight = @{ 'audio-refresh-devices' = 24 }
        AnyNotText = @('How the routing works', 'Current audio route: OBS plugin')
    },
    @{
        Scene = 'demo-settings'
        Keys = @('settings-tab-obs', 'settings-open-help', 'settings-obs', 'obs-status-card', 'obs-status', 'obs-setup-source', 'obs-remove-source', 'obs-connection-card', 'obs-host', 'obs-port', 'obs-password', 'obs-source', 'obs-save', 'obs-audio-route-card', 'obs-route-cable', 'obs-route-plugin', 'obs-plugin-link-card', 'obs-plugin-link-state', 'obs-plugin-install-card', 'obs-plugin-install', 'obs-plugin-state', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-clear-folder', 'obs-error', 'obs-connection-toggle', 'obs-setup-message', 'obs-plugin-link-detail', 'obs-plugin-detail')
        Disabled = @('obs-setup-source', 'obs-remove-source', 'obs-refresh-scenes')
        Visible = @('obs-plugin-install', 'obs-plugin-state', 'obs-plugin-link-state', 'obs-setup-source', 'obs-remove-source', 'obs-route-cable', 'obs-route-plugin')
        Fit1280 = @('obs-connection-card', 'obs-host', 'obs-port', 'obs-save')
        Above = @{
            'obs-plugin-install' = 'obs-connection-card'
            'obs-audio-route-card' = 'obs-plugin-install'
        }
        Checked = @{
            'obs-route-plugin' = $true
            'obs-route-cable' = $false
        }
        Label = @{
            'obs-route-plugin' = @('default')
            'obs-route-cable' = @('VB-Cable')
            'obs-plugin-install' = @('Install plugin')
        }
        Text = @{
            'obs-status' = @('Not connected')
            'obs-plugin-state' = @('Plugin not installed')
            'obs-plugin-link-state' = @('Plugin not installed')
            'obs-plugin-obs-note' = @('writes the plugin files')
        }
        NotText = @{ 'obs-status' = @('Connected') }
        AnyNotText = @('VB-Cable (default)', 'How to connect OBS', 'VB-Cable is the default', 'OBS plugin (direct) (default)')
        MinHeight = @{ 'obs-plugin-install' = 24; 'obs-setup-source' = 24; 'obs-remove-source' = 24; 'obs-save' = 24 }
        Help = @{
            'obs-setup-source' = @('OBS is offline')
            'obs-remove-source' = @('OBS is offline')
        }
        A11yNames = @{ 'obs-password' = 'OBS WebSocket password' }
        A11yDescendantRole = @{ 'obs-password' = 'password-input' }
    },
    @{
        Scene = 'demo-settings-obs'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-status', 'obs-connection-toggle', 'obs-setup-source', 'obs-remove-source', 'obs-audio-route-card', 'obs-route-cable', 'obs-route-plugin', 'obs-plugin-link-card', 'obs-plugin-link-state', 'obs-plugin-install-card', 'obs-plugin-state', 'obs-plugin-target-0', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-choose-folder', 'obs-plugin-obs-row-0', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-link-detail', 'obs-plugin-link-stats', 'obs-plugin-detail', 'obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-clear-folder', 'obs-host', 'obs-route-plugin-hint')
        Disabled = @('obs-plugin-uninstall')
        Visible = @('obs-setup-source', 'obs-remove-source', 'obs-route-plugin', 'obs-route-cable', 'obs-plugin-link-state', 'obs-plugin-install', 'obs-plugin-obs-note')
        Checked = @{
            'obs-route-plugin' = $true
            'obs-route-cable' = $false
        }
        Label = @{
            'obs-route-plugin' = @('default')
            'obs-route-cable' = @('VB-Cable')
            'obs-connection-toggle' = @('127.0.0.1:4455')
            'obs-plugin-install' = @('Install plugin')
        }
        Text = @{
            'obs-plugin-obs-note' = @('Install plugin will close and reopen OBS')
            'obs-plugin-state' = @('Plugin not installed')
            'obs-plugin-link-state' = @('Plugin not installed')
        }
        NotText = @{ 'obs-plugin-obs-note' = @('stages the plugin') }
        AnyText = @('Bundled v0.1.0')
        AnyNotText = @('Bundled plugin v0.1.0', 'GPL-2.0-or-later, protocol 1', 'VB-Cable (default)', 'How to connect OBS', 'OBS plugin (direct) (default)')
        MinHeight = @{ 'obs-plugin-install' = 24; 'obs-plugin-uninstall' = 24; 'obs-setup-source' = 24; 'obs-remove-source' = 24; 'obs-refresh-scenes' = 24 }
        Focusable = @('obs-connection-toggle')
        A11yDescendantRole = @{ 'obs-connection-toggle' = 'button' }
    },
    @{
        Scene = 'demo-settings-cable'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-status', 'obs-connection-toggle', 'obs-setup-source', 'obs-remove-source', 'obs-audio-route-card', 'obs-route-cable', 'obs-route-plugin', 'obs-route-plugin-hint', 'obs-plugin-install-card', 'obs-plugin-install', 'obs-plugin-state', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-link-card', 'obs-plugin-link-state', 'obs-plugin-link-detail', 'obs-plugin-link-stats', 'obs-host')
        Visible = @('obs-route-plugin', 'obs-route-cable', 'obs-route-plugin-hint', 'obs-setup-source', 'obs-remove-source', 'obs-plugin-install')
        Fit1280 = @('obs-connection-toggle')
        Checked = @{
            'obs-route-cable' = $true
            'obs-route-plugin' = $false
        }
        Text = @{
            'obs-status' = @('Connected to OBS (WebSocket 5.5.0)')
            'obs-route-plugin-hint' = @('needs the bundled OBS plugin')
            'obs-plugin-state' = @('Plugin not installed')
        }
        AnyNotText = @('VB-Cable (default)', 'OBS plugin (direct) (default)', 'Waiting for OBS plugin', 'How to connect OBS')
        MinHeight = @{ 'obs-plugin-install' = 24; 'obs-setup-source' = 24; 'obs-remove-source' = 24 }
    },
    @{
        Scene = 'demo-settings-obs-expanded'
        Keys = @('settings-tab-obs', 'obs-connection-toggle', 'obs-fields-body', 'obs-host', 'obs-port', 'obs-password', 'obs-source', 'obs-save')
        Absent = @()
        Fit1280 = @('obs-save', 'obs-connection-toggle')
        MinHeight = @{ 'obs-save' = 24; 'obs-connection-toggle' = 24 }
        A11yNames = @{ 'obs-password' = 'OBS WebSocket password' }
        A11yDescendantRole = @{ 'obs-password' = 'password-input' }
    },
    @{
        Scene = 'demo-plugin-connected'
        Keys = @('settings-tab-obs', 'obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-state', 'obs-plugin-install', 'obs-plugin-obs-row-0', 'obs-setup-source', 'obs-remove-source')
        Absent = @('obs-plugin-link-stats', 'obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-obs-note')
        Label = @{ 'obs-plugin-install' = @('Reinstall plugin') }
        Text = @{
            'obs-plugin-state' = @('Plugin installed and current')
            'obs-plugin-link-state' = @('Plugin connected (v0.1.0)')
        }
        NotText = @{ 'obs-plugin-link-state' = @('audio route', 'VB-Cable') }
    },
    @{
        Scene = 'demo-plugin-upgrade'
        Keys = @('obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-state', 'obs-plugin-restart-obs', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-detail', 'obs-plugin-pending')
        Disabled = @('obs-plugin-install')
        Label = @{ 'obs-plugin-install' = @('Update plugin'); 'obs-plugin-restart-obs' = @('Restart OBS now') }
        Text = @{
            'obs-plugin-link-state' = @('upgrade staged')
            'obs-plugin-state' = @('Restart OBS to finish updating')
            'obs-plugin-obs-note' = @('Restart OBS now', 'close and reopen OBS')
        }
        NotText = @{ 'obs-plugin-link-state' = @('restart OBS') }
    },
    @{
        Scene = 'demo-plugin-elevation'
        Keys = @('obs-route-plugin', 'obs-plugin-state', 'obs-plugin-install', 'obs-plugin-choose-folder', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-detail', 'obs-plugin-restart-obs', 'obs-plugin-pending')
        Label = @{ 'obs-plugin-install' = @('Install plugin') }
        Text = @{
            'obs-plugin-state' = @('Administrator permission required')
            'obs-plugin-obs-note' = @('Click Install plugin and accept the UAC prompt', 'portable OBS folder')
        }
    },
    @{
        Scene = 'demo-plugin-deferred'
        Keys = @('obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-state', 'obs-plugin-restart-obs', 'obs-plugin-obs-note', 'obs-plugin-install')
        Absent = @('obs-plugin-pending', 'obs-plugin-clear-folder', 'obs-plugin-detail')
        Disabled = @('obs-plugin-restart-obs', 'obs-plugin-install')
        Label = @{ 'obs-plugin-install' = @('Update plugin') }
        Text = @{
            'obs-plugin-link-state' = @('upgrade staged')
            'obs-plugin-state' = @('Update waiting for OBS to stop streaming/recording')
            'obs-plugin-obs-note' = @('Restart OBS now', 'when it is safe')
        }
    },
    @{
        Scene = 'demo-plugin-error'
        Keys = @('obs-status', 'obs-host', 'obs-setup-source', 'obs-remove-source', 'obs-route-plugin', 'obs-plugin-link-card', 'obs-plugin-state', 'obs-plugin-detail', 'obs-plugin-clear-folder', 'obs-plugin-obs-empty', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-choose-folder')
        Absent = @('obs-plugin-selected-obs', 'obs-plugin-obs-note', 'obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-obs-row-0')
        Disabled = @('obs-plugin-install', 'obs-plugin-uninstall', 'obs-setup-source', 'obs-remove-source')
        Visible = @('obs-plugin-detail', 'obs-plugin-clear-folder', 'obs-plugin-choose-folder', 'obs-setup-source', 'obs-remove-source')
        Text = @{
            'obs-status' = @('Not connected')
            'obs-plugin-detail' = @('Invalid OBS folder:')
            'obs-plugin-state' = @('Plugin setup error')
        }
        NotText = @{ 'obs-status' = @('Connected') }
        MinHeight = @{ 'obs-plugin-clear-folder' = 24; 'obs-plugin-choose-folder' = 24 }
        Help = @{
            'obs-plugin-install' = @('Use automatic discovery or choose a valid OBS folder first')
            'obs-plugin-uninstall' = @('No installed plugin files found to remove')
            'obs-setup-source' = @('OBS is offline')
            'obs-remove-source' = @('OBS is offline')
        }
    },
    @{
        Scene = 'demo-plugin-rejected'
        Keys = @('settings-obs', 'obs-route-plugin', 'obs-plugin-state', 'obs-plugin-detail', 'obs-plugin-clear-folder', 'obs-plugin-choose-folder', 'obs-plugin-obs-row-0', 'obs-plugin-install', 'obs-plugin-uninstall', 'toast', 'toast-message')
        Absent = @('obs-plugin-selected-obs', 'obs-plugin-obs-note', 'obs-plugin-restart-obs', 'obs-plugin-pending')
        Disabled = @('obs-plugin-install', 'obs-plugin-uninstall')
        Visible = @('obs-plugin-clear-folder', 'obs-plugin-choose-folder')
        Text = @{
            'obs-plugin-detail' = @('Invalid OBS folder:')
            'toast-message' = @('No obs64.exe found')
        }
        Help = @{
            'obs-plugin-install' = @('Use automatic discovery or choose a valid OBS folder first')
            'obs-plugin-uninstall' = @('No installed plugin files found to remove')
        }
    },
    @{
        Scene = 'demo-plugin-working'
        Keys = @('obs-route-plugin', 'obs-plugin-state', 'obs-plugin-detail', 'obs-plugin-pending', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-obs-list')
        Absent = @('obs-plugin-obs-note', 'obs-plugin-restart-obs')
        Disabled = @('obs-plugin-install', 'obs-plugin-uninstall')
        Label = @{ 'obs-plugin-install' = @('Install plugin') }
        Text = @{ 'obs-plugin-state' = @('Working') }
        Help = @{
            'obs-plugin-uninstall' = @('Uninstall is unavailable while a plugin install or update is running')
        }
    },
    @{
        Scene = 'demo-plugin-outdated'
        Keys = @('obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-state', 'obs-plugin-target-0', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-detail', 'obs-plugin-restart-obs', 'obs-plugin-pending')
        Label = @{ 'obs-plugin-install' = @('Update plugin') }
        Text = @{
            'obs-plugin-state' = @('Update available')
            'obs-plugin-obs-note' = @('Update plugin will close and reopen OBS')
        }
    },
    @{
        Scene = 'demo-plugin-nohandshake'
        Keys = @('obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-state', 'obs-plugin-detail', 'obs-plugin-target-0', 'obs-plugin-install')
        Absent = @('obs-plugin-link-detail', 'obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-obs-note')
        Label = @{ 'obs-plugin-install' = @('Install plugin') }
        Text = @{
            'obs-plugin-state' = @('restart OBS to load it')
            'obs-plugin-link-state' = @('restart OBS to load it')
            'obs-plugin-detail' = @('Set up OBS source')
        }
    },
    @{
        Scene = 'demo-plugin-unsupported'
        Keys = @('obs-route-plugin', 'obs-plugin-state', 'obs-plugin-obs-row-0', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-detail', 'obs-plugin-restart-obs', 'obs-plugin-pending')
        Disabled = @('obs-plugin-install', 'obs-plugin-uninstall')
        Text = @{
            'obs-plugin-state' = @('OBS 33 or newer is required')
            'obs-plugin-obs-note' = @('VB-Cable works with OBS 28+', 'switch Audio route above')
        }
    },
    @{
        Scene = 'demo-plugin-selected-folder'
        Keys = @('obs-route-plugin', 'obs-plugin-state', 'obs-plugin-selected-obs', 'obs-plugin-clear-folder', 'obs-plugin-obs-row-0', 'obs-plugin-target-0', 'obs-plugin-install', 'obs-plugin-uninstall', 'obs-plugin-obs-note')
        Absent = @('obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-detail')
        Text = @{
            'obs-plugin-state' = @('Update available')
            'obs-plugin-selected-obs' = @('D:\PortableOBS')
            'obs-plugin-obs-note' = @('Update plugin will close and reopen OBS')
        }
        NotText = @{ 'obs-plugin-selected-obs' = @('(not valid)') }
    },
    @{
        Scene = 'demo-plugin-incompatible'
        Keys = @('obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-state', 'obs-plugin-install')
        Absent = @('obs-plugin-detail', 'obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-obs-note')
        Disabled = @('obs-plugin-install')
        Label = @{ 'obs-plugin-install' = @('Update plugin') }
        Text = @{
            'obs-plugin-state' = @('OBS plugin incompatible')
            'obs-plugin-link-state' = @('OBS plugin incompatible')
        }
        AnyNotText = @('protocol 2', 'protocol 3', 'Plugin protocol')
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
        Scene = 'demo-plugin-route-missing'
        Keys = @('plugin-link-chip', 'status-audio', 'status-audio-text', 'now-playing-title', 'transport-play')
        Absent = @()
        Label = @{ 'plugin-link-chip' = @('OBS plugin not installed') }
        Focusable = @('plugin-link-chip')
        MinHeight = @{ 'plugin-link-chip' = 24 }
        Text = @{ 'status-audio-text' = @('OBS plugin not installed') }
    },
    @{
        Scene = 'demo-setup-message'
        Keys = @('settings-tab-obs', 'obs-status', 'obs-route-cable', 'obs-route-plugin', 'obs-plugin-link-state', 'obs-plugin-state', 'obs-setup-source', 'obs-remove-source', 'obs-setup-message')
        Absent = @()
        Visible = @('obs-setup-source', 'obs-setup-message', 'obs-remove-source')
        Checked = @{
            'obs-route-plugin' = $true
            'obs-route-cable' = $false
        }
        Text = @{
            'obs-plugin-state' = @('Plugin installed and current')
            'obs-plugin-link-state' = @('Plugin connected (v0.1.0)')
        }
        AnyText = @("Plugin source 'Scene Music (Direct)' added to 2 scenes (2 added). The VB-Cable source 'Scene Music' is left in place.")
        AnyNotText = @('VB-Cable (default)', 'audio route: OBS plugin (direct)', 'OBS plugin (direct) (default)')
        MinHeight = @{ 'obs-setup-source' = 24; 'obs-remove-source' = 24 }
    },
    @{
        Scene = 'demo-setup-failed'
        Keys = @('settings-tab-obs', 'obs-status', 'obs-setup-source', 'obs-remove-source', 'obs-setup-message')
        Absent = @()
        Visible = @('obs-setup-source', 'obs-setup-message', 'obs-remove-source')
        AnyText = @('Could not remove the OBS source', 'Nothing was removed')
        AnyNotText = @('VB-Cable (default)')
    },
    @{
        Scene = 'demo-confirm-remove-obs-source'
        Keys = @('confirm-remove-obs-source-dialog', 'confirm-remove-obs-source-ok', 'confirm-remove-obs-source-layer', 'confirm-remove-obs-source-scrim', 'screen-settings', 'settings-obs', 'obs-remove-source', 'close')
        Absent = @('confirm-remove-tracks-dialog', 'confirm-delete-theme-dialog', 'confirm-delete-group-dialog', 'confirm-uninstall-plugin-dialog')
        Label = @{ 'confirm-remove-obs-source-ok' = @('Remove from all scenes') }
        AnyText = @('Remove OBS source?', 'Scene Music (Direct)', 'from every scene', 'top-level scene items only', 'items inside OBS groups are left in place', 'Other sources and inputs are left alone', 'nothing is deleted from disk', 'Remove from all scenes')
        MinHeight = @{ 'confirm-remove-obs-source-ok' = 24; 'close' = 24 }
    },
    @{
        Scene = 'demo-confirm-remove-obs-source-cable'
        Keys = @('confirm-remove-obs-source-dialog', 'confirm-remove-obs-source-ok', 'confirm-remove-obs-source-layer', 'confirm-remove-obs-source-scrim', 'screen-settings', 'settings-obs', 'obs-remove-source', 'close')
        Absent = @('confirm-remove-tracks-dialog', 'confirm-delete-theme-dialog', 'confirm-delete-group-dialog', 'confirm-uninstall-plugin-dialog')
        Label = @{ 'confirm-remove-obs-source-ok' = @('Remove from all scenes') }
        AnyText = @('Remove OBS source?', '"Scene Music"', 'from every scene', 'top-level scene items only', 'Remove from all scenes')
        MinHeight = @{ 'confirm-remove-obs-source-ok' = 24; 'close' = 24 }
    },
    @{
        Scene = 'demo-confirm-uninstall-plugin'
        Keys = @('confirm-uninstall-plugin-dialog', 'confirm-uninstall-plugin-ok', 'confirm-uninstall-plugin-layer', 'confirm-uninstall-plugin-scrim', 'screen-settings', 'settings-tab-obs', 'close')
        Absent = @('confirm-remove-tracks-dialog', 'confirm-delete-theme-dialog', 'confirm-delete-group-dialog', 'confirm-remove-obs-source-dialog')
        Label = @{ 'confirm-uninstall-plugin-ok' = @('Uninstall plugin') }
        AnyText = @('Uninstall the OBS plugin?', 'Direct audio to OBS stops', 'Audio route to VB-Cable', 'OBS scenes and other plugins are not touched', 'Uninstall plugin')
        MinHeight = @{ 'confirm-uninstall-plugin-ok' = 24; 'close' = 24 }
    },
    @{
        Scene = 'demo-settings-about'
        Keys = @('settings-tab-about', 'settings-open-help', 'settings-about', 'about-app-card', 'about-credits-card', 'about-repo-url', 'about-open-repo', 'about-open-help', 'about-open-obs')
        Absent = @()
        Visible = @('about-app-card', 'about-repo-url', 'about-open-repo', 'about-open-help', 'about-open-obs')
        Fit1280 = @('about-app-card', 'about-credits-card', 'about-open-help', 'about-open-obs')
        AnyText = @('Rune', 'rune-kit', 'Symphonia', 'windows-rs', 'ureq', 'tungstenite', 'serde / serde_json', 'crossbeam-channel', 'sha2', 'base64', 'image', 'lofty', 'yt-dlp', 'VB-Audio Virtual Cable', 'OBS Studio', 'Obs Music Manager OBS plugin', 'GPL-2.0-or-later', 'MIT', 'MPL-2.0', 'Unlicense', 'Donationware', 'GPL-2.0', 'MIT OR Apache-2.0', 'THIRD_PARTY_NOTICES.md')
    },
    @{
        Scene = 'demo-settings-youtube'
        Keys = @('settings-tab-youtube', 'settings-open-help', 'settings-youtube', 'youtube-card', 'ytdlp-path', 'ytdlp-save', 'ytdlp-install-status', 'ytdlp-install')
        Absent = @('youtube-path-card', 'youtube-install-card')
        Visible = @('youtube-card', 'ytdlp-path', 'ytdlp-save', 'ytdlp-install-status', 'ytdlp-install')
        Fit1280 = @('youtube-card', 'ytdlp-install')
        AnyText = @('Only needed for YouTube tracks.', 'Not installed by the app yet', 'No path set')
        AnyNotText = @('https://github.com/yt-dlp/yt-dlp/releases', 'Unlicense', 'Why yt-dlp is needed')
    },
    @{
        Scene = 'demo-ytdlp-downloading'
        Keys = @('settings-tab-youtube', 'ytdlp-install-status', 'ytdlp-install')
        Absent = @()
        Disabled = @('ytdlp-install')
        AnyText = @('Downloading yt-dlp from the official GitHub release')
    },
    @{
        Scene = 'demo-ytdlp-done'
        Keys = @('settings-tab-youtube', 'ytdlp-path', 'ytdlp-install-status', 'ytdlp-install')
        Absent = @()
        Label = @{ 'ytdlp-install' = @('Reinstall yt-dlp') }
        AnyText = @('yt-dlp installed and verified', 'Saved path: config/tools/yt-dlp.exe')
    },
    @{
        Scene = 'demo-ytdlp-failed'
        Keys = @('settings-tab-youtube', 'ytdlp-install-status', 'ytdlp-install')
        Absent = @()
        AnyText = @('Download failed: connection timed out')
    },
    @{
        Scene = 'demo-help'
        Keys = @('screen-help', 'help-scroll', 'help-open-shortcuts', 'help-open-settings', 'help-plugin-direct', 'help-plugin-routing')
        Absent = @('shortcut-rows', 'shortcuts-play-toggle')
        AnyText = @(
            'The app only changes OBS when you click Set up OBS source, Remove source from all scenes (after confirmation), the plugin Install / Update / Reinstall button, confirm Uninstall plugin, or click Restart OBS now.',
            'OBS plugin (direct), the default',
            'Nothing is installed automatically',
            'Remove source from all scenes'
        )
        AnyNotText = @('OBS plugin (direct) (default)', 'Install / Upgrade plugin for OBS', 'VB-Cable stays the default', 'VB-Cable (default)', 'Keep VB-Cable as the default', 'VB-Cable is the default', 'buffered/underrun/overflow stats')
    },
    @{
        Scene = 'demo-confirm'
        Keys = @('confirm-remove-tracks-dialog', 'confirm-remove-tracks-layer', 'confirm-remove-tracks-scrim', 'screen-main')
        Absent = @('confirm-delete-theme-dialog', 'confirm-delete-group-dialog', 'confirm-remove-obs-source-dialog')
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

function Test-InViewport($keyMap, [string]$Key, [double]$ViewW, [double]$ViewH, [string]$Size, [System.Collections.Generic.List[string]]$Errors) {
    if (-not $keyMap.ContainsKey($Key)) { $Errors.Add("viewport check missing key '$Key'"); return }
    $rect = @($keyMap[$Key].rect)
    if ($rect.Count -lt 4) { $Errors.Add("key '$Key' has no rect"); return }
    $rx = [double]$rect[0]; $ry = [double]$rect[1]; $rw = [double]$rect[2]; $rh = [double]$rect[3]
    if ($rx -lt 0 -or $ry -lt 0 -or ($rx + $rw) -gt $ViewW -or ($ry + $rh) -gt $ViewH) {
        $Errors.Add("key '$Key' outside ${Size} viewport at [${rx},${ry},${rw},${rh}]")
    }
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
                            Test-InViewport $keyMap $vk $viewW $viewH $size $errors
                        }
                    }
                    if ($entry.ContainsKey('Fit1280') -and $size -eq '1280x800') {
                        $dims = $size -split 'x'
                        $viewW = [double]$dims[0]
                        $viewH = [double]$dims[1]
                        foreach ($vk in $entry.Fit1280) {
                            Test-InViewport $keyMap $vk $viewW $viewH $size $errors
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
                    if ($entry.ContainsKey('SameRow')) {
                        $firstTop = $null
                        foreach ($rk in @($entry.SameRow)) {
                            if (-not $keyMap.ContainsKey($rk)) { $errors.Add("same-row check missing key '$rk'"); continue }
                            $rect = @($keyMap[$rk].rect)
                            if ($rect.Count -lt 4) { $errors.Add("key '$rk' has no rect"); continue }
                            $top = [double]$rect[1]
                            if ($null -eq $firstTop) { $firstTop = $top }
                            elseif ([Math]::Abs($top - $firstTop) -gt 0.5) {
                                $errors.Add("key '$rk' top $top is not on the same row as $firstTop")
                            }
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
