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
# MinHeight / MinWidth check the element's rect height / width in points against a minimum.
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
        Scene = 'demo-excluded-main'
        Keys = @('scene-card-0', 'scene-card-1', 'scene-card-2', 'playlist-name', 'pl-item-0', 'lib-track-3', 'transport-play')
        Absent = @('scene-card-3')
        Text = @{ 'playlist-name' = @('Scene 1') }
        AnyText = @('Scene 3', 'Scene 4')
        AnyNotText = @('Scene 2')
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
            'playback-onenter-hint' = @('Start from the beginning')
            'settings-transition-value' = @('500 ms')
        }
        AnyNotText = @('Shuffle, Ordered and Pause', 'Cut replaces the current audio immediately', 'When a scene becomes active default for a playlist', 'Fade out/in on Pause')
    },
    @{
        Scene = 'demo-settings-appearance'
        Keys = @('settings-tab-appearance', 'settings-open-help', 'settings-appearance', 'theme-card-graphite', 'theme-card-macchiato', 'theme-card-mocha', 'theme-card-frappe', 'theme-card-ember', 'theme-card-mosslight', 'theme-card-foundry', 'theme-card-latte', 'theme-card-nordic-frost', 'theme-card-oatgrass', 'theme-card-lavender-haze', 'theme-create', 'theme-import', 'theme-template', 'theme-reload', 'appearance-views-card', 'settings-library-view', 'settings-playlist-view', 'settings-item-scale', 'appearance-window-card', 'set-minimize-to-tray', 'set-start-minimized')
        Absent = @('settings-library-scale', 'settings-playlist-scale', 'theme-custom-themes', 'theme-editor')
        Visible = @('theme-card-graphite', 'theme-card-macchiato', 'theme-card-mocha', 'theme-card-frappe', 'theme-card-ember', 'theme-card-mosslight', 'theme-card-foundry', 'theme-card-latte', 'theme-card-nordic-frost', 'theme-card-oatgrass', 'theme-card-lavender-haze', 'theme-create', 'theme-import', 'theme-reload')
        SameRow = @('theme-card-graphite', 'theme-card-macchiato', 'theme-card-mocha', 'theme-card-frappe')
        Above = @{ 'theme-card-graphite' = 'theme-card-ember'; 'theme-card-latte' = 'theme-card-nordic-frost'; 'theme-card-ember' = 'theme-card-nordic-frost' }
        Fit1280 = @('theme-card-graphite', 'theme-card-lavender-haze', 'theme-create', 'theme-reload', 'appearance-views-card', 'appearance-window-card', 'set-start-minimized')
        MinHeight = @{ 'theme-create' = 38; 'theme-import' = 38; 'theme-template' = 38; 'theme-reload' = 38 }
        Label = @{ 'theme-template' = @('Create JSON template') }
        AnyNotText = @('Import a theme JSON file into config/themes using the same palette tokens', 'How items are laid out in the Library and Scene Playlist panels', 'How library tracks are laid out', 'Item size in both panels', 'Launch hidden in the tray', 'Built-in palettes and custom themes')
    },
    @{
        Scene = 'demo-custom-theme'
        Keys = @('settings-tab-appearance', 'settings-appearance', 'theme-card-graphite', 'theme-card-latte', 'theme-create', 'theme-custom-themes', 'theme-custom-row-ocean-custom', 'theme-edit-ocean-custom', 'theme-delete-ocean-custom', 'theme-import', 'theme-template', 'theme-reload')
        Absent = @('theme-delete-graphite', 'theme-delete-latte', 'theme-card-ocean-custom', 'theme-use-ocean-custom', 'theme-editor')
        SameRow = @('theme-card-graphite', 'theme-card-macchiato', 'theme-card-mocha', 'theme-card-frappe')
        Above = @{ 'theme-card-graphite' = 'theme-card-ember'; 'theme-card-latte' = 'theme-card-nordic-frost' }
        AnyText = @('Ocean Custom', 'Active')
        MinHeight = @{ 'theme-edit-ocean-custom' = 38; 'theme-delete-ocean-custom' = 38 }
    },
    @{
        Scene = 'demo-theme-maker'
        Keys = @('settings-tab-appearance', 'settings-appearance', 'theme-editor', 'theme-editor-title', 'theme-editor-name', 'theme-editor-light', 'theme-editor-base', 'theme-editor-base-trigger', 'theme-editor-bg', 'theme-editor-panel', 'theme-editor-panel_deep', 'theme-editor-card', 'theme-editor-card_hover', 'theme-editor-field', 'theme-editor-border', 'theme-editor-border_soft', 'theme-editor-text', 'theme-editor-muted', 'theme-editor-faint', 'theme-editor-accent', 'theme-editor-accent_soft', 'theme-editor-purple', 'theme-editor-amber', 'theme-editor-red', 'theme-editor-preview', 'theme-editor-contrast', 'theme-editor-reset', 'theme-editor-cancel', 'theme-editor-save', 'theme-editor-token-panel_deep', 'theme-editor-token-card_hover', 'theme-editor-token-border_soft', 'theme-editor-token-accent_soft')
        Absent = @('appearance-theme-card', 'theme-card-graphite', 'theme-editor-error', 'theme-editor-token-bg', 'theme-editor-token-panel', 'theme-editor-token-card', 'theme-editor-token-text', 'theme-editor-token-muted', 'theme-editor-token-accent')
        Visible = @('theme-editor-title', 'theme-editor-save', 'theme-editor-cancel', 'theme-editor-name', 'theme-editor-light', 'theme-editor-base', 'theme-editor-preview', 'theme-editor-bg')
        Fit1280 = @('theme-editor-reset', 'theme-editor-red', 'theme-editor-preview', 'theme-editor-contrast')
        Label = @{ 'theme-editor-save' = @('Save theme'); 'theme-editor-cancel' = @('Cancel'); 'theme-editor-reset' = @('Reset colours') }
        Text = @{ 'theme-editor-title' = @('Theme maker'); 'theme-editor-contrast' = @('Text contrast looks good') }
        AnyNotText = @('Edit theme')
        MinHeight = @{ 'theme-editor-save' = 40; 'theme-editor-cancel' = 40; 'theme-editor-reset' = 40 }
    },
    @{
        Scene = 'demo-theme-maker-edit'
        Keys = @('settings-tab-appearance', 'settings-appearance', 'theme-editor', 'theme-editor-title', 'theme-editor-name', 'theme-editor-light', 'theme-editor-base', 'theme-editor-base-trigger', 'theme-editor-bg', 'theme-editor-accent', 'theme-editor-preview', 'theme-editor-contrast', 'theme-editor-reset', 'theme-editor-cancel', 'theme-editor-save', 'theme-editor-token-panel_deep')
        Absent = @('appearance-theme-card', 'theme-card-ocean-custom', 'theme-editor-error', 'theme-editor-token-bg')
        Visible = @('theme-editor-title', 'theme-editor-save', 'theme-editor-cancel', 'theme-editor-name', 'theme-editor-light', 'theme-editor-base', 'theme-editor-preview')
        Fit1280 = @('theme-editor-reset', 'theme-editor-red', 'theme-editor-preview', 'theme-editor-contrast')
        Label = @{ 'theme-editor-save' = @('Save theme'); 'theme-editor-cancel' = @('Cancel'); 'theme-editor-reset' = @('Reset colours') }
        Text = @{ 'theme-editor-title' = @('Edit theme'); 'theme-editor-contrast' = @('Text contrast:', 'aim for 4.5:1') }
        AnyText = @('Ocean Custom')
        MinHeight = @{ 'theme-editor-save' = 40; 'theme-editor-cancel' = 40; 'theme-editor-reset' = 40 }
    },
    @{
        Scene = 'demo-theme-maker-error'
        Keys = @('theme-editor', 'theme-editor-title', 'theme-editor-name', 'theme-editor-error', 'theme-editor-swatch-accent', 'theme-editor-accent', 'theme-editor-preview', 'theme-editor-contrast', 'theme-editor-save', 'theme-editor-cancel')
        Absent = @('theme-editor-missing')
        Visible = @('theme-editor-title', 'theme-editor-name', 'theme-editor-error', 'theme-editor-save', 'theme-editor-cancel', 'theme-editor-preview')
        Fit1280 = @('theme-editor', 'theme-editor-error', 'theme-editor-save', 'theme-editor-cancel')
        Label = @{ 'theme-editor-error' = @('Theme name is required.', 'Invalid colours:', 'Accent (accent)'); 'theme-editor-reset' = @('Reset colours') }
        Text = @{ 'theme-editor-title' = @('Edit theme'); 'theme-editor-contrast' = @('Text contrast:', 'aim for 4.5:1') }
        MinHeight = @{ 'theme-editor-save' = 40; 'theme-editor-cancel' = 40 }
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
        MinHeight = @{ 'audio-refresh-devices' = 38 }
        AnyNotText = @('How the routing works', 'Applies to the VB-Cable audio route only', 'Clicking a Library track previews it on this output')
    },
    @{
        Scene = 'demo-settings-audio-plugin'
        Keys = @('settings-tab-audio', 'settings-audio', 'audio-device-card', 'audio-volume-card', 'audio-preview-card', 'audio-route-note', 'audio-engine-line', 'set-device-trigger', 'settings-preview-device-trigger', 'settings-preview-volume-slider', 'audio-refresh-devices')
        Absent = @('audio-route-current')
        Disabled = @('set-device-trigger')
        Visible = @('audio-device-card', 'audio-preview-card', 'audio-refresh-devices', 'settings-preview-volume-slider')
        Text = @{
            'audio-route-note' = @('Used only on the VB-Cable route', 'switch to VB-Cable in OBS settings')
            'audio-engine-line' = @('OBS source plugin (direct)')
        }
        NotText = @{ 'audio-engine-line' = @('CABLE Input') }
        MinHeight = @{ 'audio-refresh-devices' = 38 }
        AnyNotText = @('How the routing works', 'Current audio route: OBS plugin')
    },
    # ---- Guided OBS setup: fresh first run (numbered checklist + expanded Connect wizard step).
    # The whole card (header, active Connect panel with its primary CTA, and the three compact
    # checklist rows) fits the first 960x600 viewport.
    @{
        Scene = 'demo-wizard-connect'
        Keys = @('settings-tab-obs', 'settings-open-help', 'settings-obs', 'obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-bar', 'obs-setup-bar-connect', 'obs-setup-bar-route', 'obs-setup-bar-plugin', 'obs-setup-bar-source', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-wizard-panel', 'obs-wizard-header', 'obs-wizard-title', 'obs-wizard-desc', 'obs-wizard-fields', 'obs-host', 'obs-port', 'obs-password', 'obs-source', 'obs-connect-save', 'obs-connect-tip', 'obs-wizard-footer', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-wizard-step-route', 'obs-wizard-step-plugin', 'obs-wizard-step-source', 'obs-step-route-status', 'obs-step-plugin-status', 'obs-step-source-status', 'obs-manage-title', 'obs-audio-route-card', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-obs-note', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-source-exclusion-empty')
        Absent = @('obs-connect-error', 'obs-status', 'obs-error', 'obs-plugin-install', 'obs-setup-source', 'obs-remove-source', 'obs-setup-message', 'obs-done-card', 'obs-edit-setup', 'obs-action-tiles', 'obs-tile-connect', 'obs-tile-plugin', 'obs-tile-source', 'obs-connection-card', 'obs-connection-toggle', 'obs-wizard-step-done', 'obs-fields-body', 'obs-setup-badge', 'obs-wizard-kicker', 'obs-save', 'obs-route-plugin-hint', 'obs-plugin-link-state')
        Disabled = @('obs-wizard-back', 'obs-wizard-next')
        Visible = @('obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-bar', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-wizard-panel', 'obs-wizard-header', 'obs-host', 'obs-port', 'obs-password', 'obs-source', 'obs-connect-save', 'obs-connect-tip', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-wizard-step-route', 'obs-wizard-step-plugin', 'obs-wizard-step-source', 'obs-step-route-status', 'obs-step-plugin-status', 'obs-step-source-status')
        Focusable = @('obs-wizard-step-route', 'obs-wizard-step-plugin', 'obs-wizard-step-source')
        Above = @{
            'obs-connect-save' = 'obs-wizard-footer'
            'obs-wizard-step-connect' = 'obs-wizard-step-route'
            'obs-wizard-step-route' = 'obs-wizard-step-plugin'
            'obs-wizard-step-plugin' = 'obs-wizard-step-source'
        }
        Label = @{ 'obs-wizard-step-connect' = @('Step 1 of 4', 'Connect to OBS'); 'obs-wizard-step-route' = @('Step 2 of 4', 'Audio route', 'not done'); 'obs-wizard-step-plugin' = @('Step 3 of 4', 'Install the OBS plugin', 'not done'); 'obs-wizard-step-source' = @('Step 4 of 4', 'Set up OBS source', 'not done'); 'obs-connect-save' = @('Save & Connect'); 'obs-wizard-next' = @('Continue'); 'obs-wizard-back' = @('Back') }
        Text = @{ 'obs-setup-progress' = @('0 of 4 done'); 'obs-wizard-title' = @('Connect to OBS'); 'obs-wizard-desc' = @('WebSocket server'); 'obs-connect-tip' = @('WebSocket Server Settings'); 'obs-wizard-helper' = @('Connect to OBS to continue'); 'obs-step-route-status' = @('OBS plugin (direct) · default'); 'obs-step-plugin-status' = @('Plugin not installed'); 'obs-step-source-status' = @('Waiting for OBS'); 'obs-source-exclusion-empty' = @('Connect to OBS to list scenes.'); 'obs-plugin-state' = @('Plugin not installed'); 'obs-plugin-files-status' = @('Files: not installed'); 'obs-plugin-kind-status' = @('OBS: connect to check'); 'obs-plugin-comm-status' = @('Source: waiting for a source') }
        NotText = @{ 'obs-wizard-title' = @('Connected'); 'obs-setup-progress' = @('Next:') }
        AnyText = @('In OBS: Tools', 'OBS setup', 'Manage & details')
        AnyNotText = @('OBS plugin (direct) (default)', 'VB-Cable (default)', 'Install details', 'In progress', 'Step 1 of 4', 'Next: Connect to OBS')
        MinHeight = @{ 'obs-connect-save' = 44; 'obs-wizard-back' = 40; 'obs-wizard-next' = 40; 'obs-wizard-step-route' = 36; 'obs-wizard-step-plugin' = 36; 'obs-wizard-step-source' = 36 }
        A11yNames = @{ 'obs-password' = 'OBS WebSocket password' }
        A11yDescendantRole = @{ 'obs-password' = 'password-input' }
    },
    @{
        Scene = 'demo-settings'
        Keys = @('settings-tab-obs', 'settings-open-help', 'settings-obs', 'obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-bar', 'obs-setup-bar-connect', 'obs-setup-bar-route', 'obs-setup-bar-plugin', 'obs-setup-bar-source', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-wizard-panel', 'obs-wizard-header', 'obs-wizard-title', 'obs-wizard-desc', 'obs-wizard-fields', 'obs-host', 'obs-port', 'obs-password', 'obs-source', 'obs-connect-save', 'obs-connect-tip', 'obs-wizard-footer', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-wizard-step-route', 'obs-wizard-step-plugin', 'obs-wizard-step-source', 'obs-step-route-status', 'obs-step-plugin-status', 'obs-step-source-status', 'obs-manage-title', 'obs-audio-route-card', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-obs-note', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-source-exclusion-empty')
        Absent = @('obs-connect-error', 'obs-status', 'obs-error', 'obs-plugin-install', 'obs-setup-source', 'obs-remove-source', 'obs-setup-message', 'obs-done-card', 'obs-edit-setup', 'obs-action-tiles', 'obs-tile-connect', 'obs-tile-plugin', 'obs-tile-source', 'obs-connection-card', 'obs-connection-toggle', 'obs-wizard-step-done', 'obs-fields-body', 'obs-setup-badge', 'obs-wizard-kicker', 'obs-save', 'obs-route-plugin-hint', 'obs-plugin-link-state')
        Disabled = @('obs-wizard-back', 'obs-wizard-next')
        Visible = @('obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-bar', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-wizard-panel', 'obs-wizard-header', 'obs-host', 'obs-port', 'obs-password', 'obs-source', 'obs-connect-save', 'obs-connect-tip', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-wizard-step-route', 'obs-wizard-step-plugin', 'obs-wizard-step-source', 'obs-step-route-status', 'obs-step-plugin-status', 'obs-step-source-status')
        Focusable = @('obs-wizard-step-route', 'obs-wizard-step-plugin', 'obs-wizard-step-source')
        Above = @{
            'obs-connect-save' = 'obs-wizard-footer'
            'obs-wizard-step-connect' = 'obs-wizard-step-route'
            'obs-wizard-step-route' = 'obs-wizard-step-plugin'
            'obs-wizard-step-plugin' = 'obs-wizard-step-source'
        }
        Label = @{ 'obs-wizard-step-connect' = @('Step 1 of 4', 'Connect to OBS'); 'obs-wizard-step-route' = @('Step 2 of 4', 'Audio route', 'not done'); 'obs-wizard-step-plugin' = @('Step 3 of 4', 'Install the OBS plugin', 'not done'); 'obs-wizard-step-source' = @('Step 4 of 4', 'Set up OBS source', 'not done'); 'obs-connect-save' = @('Save & Connect'); 'obs-wizard-next' = @('Continue'); 'obs-wizard-back' = @('Back') }
        Text = @{ 'obs-setup-progress' = @('0 of 4 done'); 'obs-wizard-title' = @('Connect to OBS'); 'obs-wizard-desc' = @('WebSocket server'); 'obs-connect-tip' = @('WebSocket Server Settings'); 'obs-wizard-helper' = @('Connect to OBS to continue'); 'obs-step-route-status' = @('OBS plugin (direct) · default'); 'obs-step-plugin-status' = @('Plugin not installed'); 'obs-step-source-status' = @('Waiting for OBS'); 'obs-source-exclusion-empty' = @('Connect to OBS to list scenes.'); 'obs-plugin-state' = @('Plugin not installed'); 'obs-plugin-files-status' = @('Files: not installed'); 'obs-plugin-kind-status' = @('OBS: connect to check'); 'obs-plugin-comm-status' = @('Source: waiting for a source') }
        NotText = @{ 'obs-wizard-title' = @('Connected'); 'obs-setup-progress' = @('Next:') }
        AnyText = @('In OBS: Tools', 'OBS setup', 'Manage & details')
        AnyNotText = @('OBS plugin (direct) (default)', 'VB-Cable (default)', 'Install details', 'In progress', 'Step 1 of 4', 'Next: Connect to OBS')
        MinHeight = @{ 'obs-connect-save' = 44; 'obs-wizard-back' = 40; 'obs-wizard-next' = 40; 'obs-wizard-step-route' = 36; 'obs-wizard-step-plugin' = 36; 'obs-wizard-step-source' = 36 }
        A11yNames = @{ 'obs-password' = 'OBS WebSocket password' }
        A11yDescendantRole = @{ 'obs-password' = 'password-input' }
    },
    # ---- Step 2: Audio route — the two large icon route tiles (icon badge, Default pill, check
    # disc, two-line tagline), 340 px wide side by side.
    @{
        Scene = 'demo-wizard-route'
        Keys = @('settings-tab-obs', 'settings-open-help', 'settings-obs', 'obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-bar', 'obs-setup-bar-connect', 'obs-setup-bar-route', 'obs-setup-bar-plugin', 'obs-setup-bar-source', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-step-connect-status', 'obs-wizard-step-route', 'obs-wizard-panel', 'obs-wizard-header', 'obs-wizard-title', 'obs-wizard-desc', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-wizard-footer', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-step-plugin', 'obs-wizard-step-source', 'obs-step-plugin-status', 'obs-step-source-status', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-obs-note', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-status-0')
        Absent = @('obs-wizard-helper', 'obs-host', 'obs-connect-save', 'obs-connect-tip', 'obs-plugin-install', 'obs-setup-source', 'obs-remove-source', 'obs-setup-message', 'obs-done-card', 'obs-edit-setup', 'obs-route-plugin-hint', 'obs-action-tiles', 'obs-setup-badge', 'obs-wizard-kicker', 'obs-route-next-hint', 'obs-save', 'obs-plugin-link-state', 'obs-scene-exclusions-offline')
        Visible = @('obs-wizard', 'obs-setup-header', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-wizard-panel', 'obs-route-plugin', 'obs-route-cable', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-step-plugin', 'obs-wizard-step-source')
        Focusable = @('obs-wizard-step-connect', 'obs-wizard-step-plugin', 'obs-wizard-step-source')
        SameRow = @('obs-route-plugin', 'obs-route-cable')
        Checked = @{ 'obs-route-plugin' = $true; 'obs-route-cable' = $false }
        Label = @{ 'obs-wizard-step-connect' = @('Step 1 of 4', 'Connect to OBS', 'done'); 'obs-wizard-step-route' = @('Step 2 of 4', 'Audio route'); 'obs-wizard-step-plugin' = @('Step 3 of 4', 'Install the OBS plugin', 'not done'); 'obs-route-plugin' = @('OBS plugin (direct)', 'default'); 'obs-route-cable' = @('VB-Cable'); 'obs-wizard-next' = @('Continue'); 'obs-wizard-back' = @('Back') }
        Text = @{ 'obs-setup-progress' = @('1 of 4 done'); 'obs-wizard-title' = @('Choose how audio reaches OBS'); 'obs-step-connect-status' = @('Connected to OBS (WebSocket 5.5.0)'); 'obs-step-plugin-status' = @('Plugin not installed'); 'obs-step-source-status' = @('Waiting for OBS plugin'); 'obs-plugin-state' = @('Plugin not installed'); 'obs-plugin-files-status' = @('Files: not installed'); 'obs-plugin-kind-status' = @('OBS: plugin not loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        AnyText = @('Direct to OBS · needs the bundled plugin', 'Works with OBS 28+ · needs VB-Audio Virtual Cable')
        AnyNotText = @('VB-Cable (default)', 'OBS plugin (direct) (default)', 'No cable needed', 'Direct to OBS — needs the bundled plugin', 'Through VB-Cable and an OBS capture source')
        MinHeight = @{ 'obs-route-plugin' = 76; 'obs-route-cable' = 76; 'obs-wizard-next' = 40; 'obs-wizard-back' = 40; 'obs-wizard-step-connect' = 36; 'obs-wizard-step-plugin' = 36; 'obs-wizard-step-source' = 36 }
        MinWidth = @{ 'obs-route-plugin' = 320; 'obs-route-cable' = 320 }
        A11yRoles = @('radio-button')
    },
    @{
        Scene = 'demo-settings-obs'
        Keys = @('settings-tab-obs', 'settings-open-help', 'settings-obs', 'obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-bar', 'obs-setup-bar-connect', 'obs-setup-bar-route', 'obs-setup-bar-plugin', 'obs-setup-bar-source', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-step-connect-status', 'obs-wizard-step-route', 'obs-wizard-panel', 'obs-wizard-header', 'obs-wizard-title', 'obs-wizard-desc', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-wizard-footer', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-step-plugin', 'obs-wizard-step-source', 'obs-step-plugin-status', 'obs-step-source-status', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-obs-note', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-status-0')
        Absent = @('obs-wizard-helper', 'obs-host', 'obs-connect-save', 'obs-connect-tip', 'obs-plugin-install', 'obs-setup-source', 'obs-remove-source', 'obs-setup-message', 'obs-done-card', 'obs-edit-setup', 'obs-route-plugin-hint', 'obs-action-tiles', 'obs-setup-badge', 'obs-wizard-kicker', 'obs-route-next-hint', 'obs-save', 'obs-plugin-link-state', 'obs-scene-exclusions-offline')
        Visible = @('obs-wizard', 'obs-setup-header', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-wizard-panel', 'obs-route-plugin', 'obs-route-cable', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-step-plugin', 'obs-wizard-step-source')
        Focusable = @('obs-wizard-step-connect', 'obs-wizard-step-plugin', 'obs-wizard-step-source')
        SameRow = @('obs-route-plugin', 'obs-route-cable')
        Checked = @{ 'obs-route-plugin' = $true; 'obs-route-cable' = $false }
        Label = @{ 'obs-wizard-step-connect' = @('Step 1 of 4', 'Connect to OBS', 'done'); 'obs-wizard-step-route' = @('Step 2 of 4', 'Audio route'); 'obs-wizard-step-plugin' = @('Step 3 of 4', 'Install the OBS plugin', 'not done'); 'obs-route-plugin' = @('OBS plugin (direct)', 'default'); 'obs-route-cable' = @('VB-Cable'); 'obs-wizard-next' = @('Continue'); 'obs-wizard-back' = @('Back') }
        Text = @{ 'obs-setup-progress' = @('1 of 4 done'); 'obs-wizard-title' = @('Choose how audio reaches OBS'); 'obs-step-connect-status' = @('Connected to OBS (WebSocket 5.5.0)'); 'obs-step-plugin-status' = @('Plugin not installed'); 'obs-step-source-status' = @('Waiting for OBS plugin'); 'obs-plugin-state' = @('Plugin not installed'); 'obs-plugin-files-status' = @('Files: not installed'); 'obs-plugin-kind-status' = @('OBS: plugin not loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        AnyText = @('Direct to OBS · needs the bundled plugin', 'Works with OBS 28+ · needs VB-Audio Virtual Cable')
        AnyNotText = @('VB-Cable (default)', 'OBS plugin (direct) (default)', 'No cable needed', 'Direct to OBS — needs the bundled plugin', 'Through VB-Cable and an OBS capture source')
        MinHeight = @{ 'obs-route-plugin' = 76; 'obs-route-cable' = 76; 'obs-wizard-next' = 40; 'obs-wizard-back' = 40; 'obs-wizard-step-connect' = 36; 'obs-wizard-step-plugin' = 36; 'obs-wizard-step-source' = 36 }
        MinWidth = @{ 'obs-route-plugin' = 320; 'obs-route-cable' = 320 }
        A11yRoles = @('radio-button')
    },
    # ---- VB-Cable route: only three numbered steps (no plugin install step).
    @{
        Scene = 'demo-wizard-route-cable'
        Keys = @('settings-tab-obs', 'obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-bar', 'obs-setup-bar-connect', 'obs-setup-bar-route', 'obs-setup-bar-source', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-wizard-panel', 'obs-route-plugin', 'obs-route-cable', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-step-source', 'obs-step-connect-status', 'obs-step-source-status', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-obs-note', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-status-0')
        Absent = @('obs-setup-bar-plugin', 'obs-wizard-step-plugin', 'obs-plugin-install', 'obs-setup-source', 'obs-wizard-helper', 'obs-setup-badge', 'obs-wizard-kicker', 'obs-route-next-hint', 'obs-save', 'obs-route-plugin-hint')
        Visible = @('obs-wizard', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-route-plugin', 'obs-route-cable', 'obs-wizard-next', 'obs-wizard-step-source')
        SameRow = @('obs-route-plugin', 'obs-route-cable')
        Checked = @{ 'obs-route-cable' = $true; 'obs-route-plugin' = $false }
        Label = @{ 'obs-wizard-step-route' = @('Step 2 of 3', 'Audio route'); 'obs-wizard-step-source' = @('Step 3 of 3', 'Set up OBS source', 'not done'); 'obs-route-cable' = @('VB-Cable'); 'obs-wizard-next' = @('Continue') }
        Text = @{ 'obs-setup-progress' = @('2 of 3 done'); 'obs-step-connect-status' = @('Connected to OBS (WebSocket 5.5.0)'); 'obs-step-source-status' = @('Ready to add'); 'obs-plugin-state' = @('Plugin not installed'); 'obs-plugin-files-status' = @('Files: not installed'); 'obs-plugin-kind-status' = @('OBS: plugin not loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        AnyText = @('Works with OBS 28+ · needs VB-Audio Virtual Cable')
        MinHeight = @{ 'obs-route-plugin' = 76; 'obs-route-cable' = 76; 'obs-wizard-next' = 40; 'obs-wizard-step-connect' = 36; 'obs-wizard-step-source' = 36 }
        MinWidth = @{ 'obs-route-plugin' = 320; 'obs-route-cable' = 320 }
        A11yRoles = @('radio-button')
    },
    # ---- Step 3: Install the OBS plugin — amber "Needs attention" panel, big Install CTA,
    # quiet install details (targets, OBS installs, folder picker) and the quiet Uninstall below.
    @{
        Scene = 'demo-wizard-install'
        Keys = @('settings-tab-obs', 'obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-badge', 'obs-setup-bar', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-step-connect-status', 'obs-wizard-step-route', 'obs-step-route-status', 'obs-wizard-step-plugin', 'obs-wizard-panel', 'obs-wizard-header', 'obs-wizard-title', 'obs-wizard-desc', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-actions', 'obs-plugin-install', 'obs-plugin-obs-note', 'obs-wizard-footer', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-plugin-manage', 'obs-plugin-manage-row', 'obs-plugin-details', 'obs-plugin-targets', 'obs-plugin-target-0', 'obs-plugin-obs-list', 'obs-plugin-obs-row-0', 'obs-plugin-choose-folder', 'obs-plugin-uninstall', 'obs-wizard-step-source', 'obs-step-source-status', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-audio-route-card', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions')
        Absent = @('obs-plugin-link-state', 'obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-detail', 'obs-setup-source', 'obs-remove-source', 'obs-done-card', 'obs-plugin-details-toggle', 'obs-plugin-clear-folder', 'obs-action-tiles', 'obs-wizard-kicker', 'obs-save', 'obs-route-plugin-hint', 'obs-plugin-install-card')
        Disabled = @('obs-wizard-next', 'obs-plugin-uninstall')
        Visible = @('obs-setup-header', 'obs-setup-badge', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-wizard-header', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-install', 'obs-plugin-obs-note', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper')
        Fit1280 = @('obs-wizard', 'obs-wizard-step-plugin', 'obs-plugin-choose-folder', 'obs-plugin-target-0', 'obs-plugin-obs-row-0', 'obs-plugin-uninstall', 'obs-wizard-step-source')
        Above = @{
            'obs-wizard-step-route' = 'obs-wizard-step-plugin'
            'obs-wizard-step-plugin' = 'obs-wizard-step-source'
            'obs-plugin-install' = 'obs-wizard-footer'
        }
        Label = @{ 'obs-wizard-step-plugin' = @('Step 3 of 4', 'Install the OBS plugin'); 'obs-wizard-step-route' = @('Step 2 of 4', 'Audio route', 'done'); 'obs-wizard-step-connect' = @('Step 1 of 4', 'Connect to OBS', 'done'); 'obs-wizard-step-source' = @('Step 4 of 4', 'Set up OBS source', 'not done'); 'obs-plugin-install' = @('Install plugin'); 'obs-wizard-next' = @('Continue'); 'obs-plugin-uninstall' = @('Uninstall plugin'); 'obs-setup-badge' = @('Needs attention') }
        Text = @{ 'obs-setup-progress' = @('2 of 4 done'); 'obs-wizard-title' = @('Install the OBS plugin'); 'obs-plugin-state' = @('Plugin not installed'); 'obs-plugin-bundled' = @('Bundled v0.1.0'); 'obs-plugin-obs-note' = @('Install plugin will close and reopen OBS'); 'obs-wizard-helper' = @('Install the plugin to continue'); 'obs-step-connect-status' = @('Connected to OBS (WebSocket 5.5.0)'); 'obs-step-route-status' = @('OBS plugin (direct)'); 'obs-step-source-status' = @('Waiting for OBS plugin'); 'obs-plugin-files-status' = @('Files: not installed'); 'obs-plugin-kind-status' = @('OBS: plugin not loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        AnyText = @('Install details', 'Choose OBS folder')
        AnyNotText = @('GPL-2.0-or-later, protocol 1', 'VB-Cable (default)', 'How to connect OBS', 'Step 3 of 4')
        MinHeight = @{ 'obs-plugin-install' = 44; 'obs-plugin-choose-folder' = 38; 'obs-plugin-uninstall' = 38; 'obs-wizard-next' = 40; 'obs-wizard-back' = 40; 'obs-wizard-step-connect' = 36; 'obs-wizard-step-route' = 36 }
    },
    # ---- Step 4: Set up OBS source (plugin route, plugin connected + current).
    @{
        Scene = 'demo-wizard-source'
        Keys = @('settings-tab-obs', 'obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-bar', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-step-connect-status', 'obs-wizard-step-route', 'obs-step-route-status', 'obs-wizard-step-plugin', 'obs-step-plugin-status', 'obs-wizard-step-source', 'obs-wizard-panel', 'obs-wizard-header', 'obs-wizard-title', 'obs-wizard-desc', 'obs-source-ready-row', 'obs-source-ready', 'obs-wizard-actions', 'obs-setup-source', 'obs-source-note', 'obs-wizard-footer', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-source-manage', 'obs-source-name', 'obs-remove-source', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-audio-route-card', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-details-toggle', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-exclude-0', 'obs-source-status-0')
        Absent = @('obs-setup-message', 'obs-done-card', 'obs-edit-setup', 'obs-action-tiles', 'obs-plugin-install', 'obs-plugin-link-state', 'obs-status', 'obs-setup-badge', 'obs-wizard-kicker', 'obs-save', 'obs-route-plugin-hint', 'obs-plugin-obs-note', 'obs-scene-exclusions-offline')
        Disabled = @('obs-wizard-next')
        Visible = @('obs-wizard', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-wizard-step-plugin', 'obs-wizard-step-source', 'obs-source-ready', 'obs-setup-source', 'obs-source-note', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-remove-source', 'obs-source-name')
        Label = @{ 'obs-wizard-step-source' = @('Step 4 of 4', 'Set up OBS source'); 'obs-wizard-step-plugin' = @('Step 3 of 4', 'Install the OBS plugin', 'done'); 'obs-setup-source' = @('Set up OBS source'); 'obs-remove-source' = @('Remove source from all scenes'); 'obs-wizard-next' = @('Finish') }
        Text = @{ 'obs-setup-progress' = @('3 of 4 done'); 'obs-wizard-title' = @('Set up the music source'); 'obs-wizard-desc' = @('monitoring off'); 'obs-source-ready' = @('Ready to add'); 'obs-source-name' = @('Scene Music (Direct)'); 'obs-wizard-helper' = @('Set up the source to finish'); 'obs-step-plugin-status' = @('Plugin connected (v0.1.0)'); 'obs-plugin-state' = @('Plugin connected (v0.1.0)'); 'obs-plugin-files-status' = @('Files: installed · up to date'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        Help = @{ 'obs-setup-source' = @('create or reuse the source', 'add it to every scene') }
        MinHeight = @{ 'obs-setup-source' = 44; 'obs-remove-source' = 38; 'obs-wizard-next' = 40; 'obs-wizard-back' = 40; 'obs-wizard-step-connect' = 36; 'obs-wizard-step-route' = 36; 'obs-wizard-step-plugin' = 36 }
    },
    @{
        Scene = 'demo-plugin-connected'
        Keys = @('settings-tab-obs', 'obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-bar', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-step-connect-status', 'obs-wizard-step-route', 'obs-step-route-status', 'obs-wizard-step-plugin', 'obs-step-plugin-status', 'obs-wizard-step-source', 'obs-wizard-panel', 'obs-wizard-header', 'obs-wizard-title', 'obs-wizard-desc', 'obs-source-ready-row', 'obs-source-ready', 'obs-wizard-actions', 'obs-setup-source', 'obs-source-note', 'obs-wizard-footer', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-source-manage', 'obs-source-name', 'obs-remove-source', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-audio-route-card', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-details-toggle', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-exclude-0', 'obs-source-status-0')
        Absent = @('obs-setup-message', 'obs-done-card', 'obs-edit-setup', 'obs-action-tiles', 'obs-plugin-install', 'obs-plugin-link-state', 'obs-status', 'obs-setup-badge', 'obs-wizard-kicker', 'obs-save', 'obs-route-plugin-hint', 'obs-plugin-obs-note', 'obs-scene-exclusions-offline')
        Disabled = @('obs-wizard-next')
        Visible = @('obs-wizard', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-wizard-step-plugin', 'obs-wizard-step-source', 'obs-source-ready', 'obs-setup-source', 'obs-source-note', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-remove-source', 'obs-source-name')
        Label = @{ 'obs-wizard-step-source' = @('Step 4 of 4', 'Set up OBS source'); 'obs-wizard-step-plugin' = @('Step 3 of 4', 'Install the OBS plugin', 'done'); 'obs-setup-source' = @('Set up OBS source'); 'obs-remove-source' = @('Remove source from all scenes'); 'obs-wizard-next' = @('Finish') }
        Text = @{ 'obs-setup-progress' = @('3 of 4 done'); 'obs-wizard-title' = @('Set up the music source'); 'obs-wizard-desc' = @('monitoring off'); 'obs-source-ready' = @('Ready to add'); 'obs-source-name' = @('Scene Music (Direct)'); 'obs-wizard-helper' = @('Set up the source to finish'); 'obs-step-plugin-status' = @('Plugin connected (v0.1.0)'); 'obs-plugin-state' = @('Plugin connected (v0.1.0)'); 'obs-plugin-files-status' = @('Files: installed · up to date'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        Help = @{ 'obs-setup-source' = @('create or reuse the source', 'add it to every scene') }
        MinHeight = @{ 'obs-setup-source' = 44; 'obs-remove-source' = 38; 'obs-wizard-next' = 40; 'obs-wizard-back' = 40; 'obs-wizard-step-connect' = 36; 'obs-wizard-step-route' = 36; 'obs-wizard-step-plugin' = 36 }
    },
    @{
        Scene = 'demo-wizard-cable-source'
        Keys = @('settings-tab-obs', 'obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-bar', 'obs-setup-bar-connect', 'obs-setup-bar-route', 'obs-setup-bar-source', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-step-route-status', 'obs-wizard-step-source', 'obs-wizard-panel', 'obs-wizard-header', 'obs-wizard-title', 'obs-wizard-desc', 'obs-source-ready', 'obs-setup-source', 'obs-source-note', 'obs-remove-source', 'obs-source-name', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-audio-route-card', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-route-plugin-hint', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-obs-note', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-status-0')
        Absent = @('obs-wizard-step-plugin', 'obs-setup-bar-plugin', 'obs-plugin-install', 'obs-plugin-link-state', 'obs-setup-message', 'obs-done-card', 'obs-setup-badge', 'obs-wizard-kicker', 'obs-save', 'obs-auto-source-error', 'obs-auto-source-paused', 'obs-scene-exclusions-offline')
        Disabled = @('obs-wizard-next')
        Visible = @('obs-wizard', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-wizard-step-source', 'obs-source-ready', 'obs-setup-source', 'obs-remove-source', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper')
        Label = @{ 'obs-wizard-step-source' = @('Step 3 of 3', 'Set up OBS source'); 'obs-wizard-step-route' = @('Step 2 of 3', 'Audio route', 'done'); 'obs-setup-source' = @('Set up OBS source'); 'obs-remove-source' = @('Remove source from all scenes'); 'obs-wizard-next' = @('Finish') }
        Text = @{ 'obs-setup-progress' = @('2 of 3 done'); 'obs-wizard-title' = @('Set up the music source'); 'obs-wizard-desc' = @('Audio Input Capture', 'CABLE Output'); 'obs-source-ready' = @('Ready to add'); 'obs-source-name' = @('Scene Music'); 'obs-wizard-helper' = @('Set up the source to finish'); 'obs-step-route-status' = @('VB-Cable'); 'obs-plugin-state' = @('Plugin not installed'); 'obs-plugin-files-status' = @('Files: not installed'); 'obs-plugin-kind-status' = @('OBS: plugin not loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        MinHeight = @{ 'obs-setup-source' = 44; 'obs-remove-source' = 38; 'obs-wizard-next' = 40; 'obs-wizard-back' = 40; 'obs-wizard-step-connect' = 36; 'obs-wizard-step-route' = 36 }
    },
    @{
        Scene = 'demo-settings-cable'
        Keys = @('settings-tab-obs', 'obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-setup-bar', 'obs-setup-bar-connect', 'obs-setup-bar-route', 'obs-setup-bar-source', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-step-route-status', 'obs-wizard-step-source', 'obs-wizard-panel', 'obs-wizard-header', 'obs-wizard-title', 'obs-wizard-desc', 'obs-source-ready', 'obs-setup-source', 'obs-source-note', 'obs-remove-source', 'obs-source-name', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-audio-route-card', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-route-plugin-hint', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-obs-note', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-status-0')
        Absent = @('obs-wizard-step-plugin', 'obs-setup-bar-plugin', 'obs-plugin-install', 'obs-plugin-link-state', 'obs-setup-message', 'obs-done-card', 'obs-setup-badge', 'obs-wizard-kicker', 'obs-save', 'obs-auto-source-error', 'obs-auto-source-paused', 'obs-scene-exclusions-offline')
        Disabled = @('obs-wizard-next')
        Visible = @('obs-wizard', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-wizard-step-source', 'obs-source-ready', 'obs-setup-source', 'obs-remove-source', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper')
        Label = @{ 'obs-wizard-step-source' = @('Step 3 of 3', 'Set up OBS source'); 'obs-wizard-step-route' = @('Step 2 of 3', 'Audio route', 'done'); 'obs-setup-source' = @('Set up OBS source'); 'obs-remove-source' = @('Remove source from all scenes'); 'obs-wizard-next' = @('Finish') }
        Text = @{ 'obs-setup-progress' = @('2 of 3 done'); 'obs-wizard-title' = @('Set up the music source'); 'obs-wizard-desc' = @('Audio Input Capture', 'CABLE Output'); 'obs-source-ready' = @('Ready to add'); 'obs-source-name' = @('Scene Music'); 'obs-wizard-helper' = @('Set up the source to finish'); 'obs-step-route-status' = @('VB-Cable'); 'obs-plugin-state' = @('Plugin not installed'); 'obs-plugin-files-status' = @('Files: not installed'); 'obs-plugin-kind-status' = @('OBS: plugin not loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        MinHeight = @{ 'obs-setup-source' = 44; 'obs-remove-source' = 38; 'obs-wizard-next' = 40; 'obs-wizard-back' = 40; 'obs-wizard-step-connect' = 36; 'obs-wizard-step-route' = 36 }
    },
    # ---- Done: compact "You're set up" card + the three C-style action tiles (Connect to OBS /
    # OBS plugin / OBS source) + the quiet Manage & details cards below.
    @{
        Scene = 'demo-wizard-done'
        Keys = @('settings-tab-obs', 'settings-open-help', 'settings-obs', 'obs-done-card', 'obs-done-title', 'obs-done-summary', 'obs-setup-message', 'obs-edit-setup', 'obs-action-tiles', 'obs-tile-connect', 'obs-tile-connect-status', 'obs-tile-connect-address', 'obs-status', 'obs-reconnect', 'obs-refresh-scenes', 'obs-tile-plugin', 'obs-tile-plugin-status', 'obs-plugin-install', 'obs-tile-source', 'obs-tile-source-status', 'obs-source-name', 'obs-setup-source', 'obs-remove-source', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-audio-route-card', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-details-toggle', 'obs-auto-source-card', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-exclude-0')
        Absent = @('obs-wizard', 'obs-wizard-step-connect', 'obs-fields-body', 'obs-route-plugin-hint', 'obs-plugin-restart-obs', 'obs-error', 'obs-plugin-target-0', 'obs-plugin-choose-folder', 'obs-connect-save', 'obs-wizard-back', 'obs-wizard-next', 'obs-plugin-obs-note', 'obs-plugin-link-detail', 'obs-plugin-details', 'obs-plugin-link-card', 'obs-plugin-link-state', 'obs-save', 'obs-scene-exclusions-offline')
        Visible = @('obs-done-card', 'obs-done-title', 'obs-edit-setup', 'obs-setup-message', 'obs-action-tiles', 'obs-tile-connect', 'obs-tile-plugin', 'obs-tile-source', 'obs-tile-connect-status', 'obs-tile-plugin-status', 'obs-tile-source-status', 'obs-reconnect', 'obs-refresh-scenes', 'obs-plugin-install', 'obs-setup-source', 'obs-remove-source', 'obs-manage-title', 'obs-connection-toggle')
        Fit1280 = @('obs-audio-route-card', 'obs-route-plugin', 'obs-route-cable', 'obs-connection-toggle', 'obs-edit-setup')
        Above = @{
            'obs-done-card' = 'obs-action-tiles'
            'obs-action-tiles' = 'obs-manage-title'
            'obs-manage-title' = 'obs-connection-card'
            'obs-connection-card' = 'obs-audio-route-card'
            'obs-audio-route-card' = 'obs-plugin-install-card'
        }
        SameRow = @('obs-tile-connect', 'obs-tile-plugin', 'obs-tile-source')
        Focusable = @('obs-connection-toggle', 'obs-plugin-details-toggle', 'obs-edit-setup', 'obs-refresh-scenes', 'obs-remove-source')
        Checked = @{ 'obs-route-plugin' = $true; 'obs-route-cable' = $false }
        Label = @{ 'obs-edit-setup' = @('Edit setup'); 'obs-route-plugin' = @('OBS plugin (direct)', 'default'); 'obs-connection-toggle' = @('127.0.0.1:4455'); 'obs-plugin-install' = @('Reinstall plugin'); 'obs-plugin-uninstall' = @('Uninstall plugin'); 'obs-setup-source' = @('Set up OBS source'); 'obs-remove-source' = @('Remove source from all scenes'); 'obs-plugin-details-toggle' = @('Show install details'); 'obs-reconnect' = @('Reconnect'); 'obs-refresh-scenes' = @('Refresh scenes'); 'obs-tile-connect-status' = @('Connected'); 'obs-tile-plugin-status' = @('Connected'); 'obs-tile-source-status' = @('Added to scenes') }
        Text = @{ 'obs-done-title' = @('set up'); 'obs-done-summary' = @('OBS plugin (direct)', 'plays straight into OBS', 'follows the active scene'); 'obs-setup-message' = @('Plugin source ''Scene Music (Direct)''', 'added to 2 scenes'); 'obs-status' = @('WebSocket 5.5.0'); 'obs-source-name' = @('Scene Music (Direct)'); 'obs-tile-connect-address' = @('127.0.0.1:4455'); 'obs-plugin-state' = @('Plugin connected (v0.1.0)'); 'obs-plugin-files-status' = @('Files: installed · up to date'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        AnyText = @('Manage & details')
        AnyNotText = @('Could not remove the OBS source', 'Source name')
        MinHeight = @{ 'obs-edit-setup' = 38; 'obs-setup-source' = 40; 'obs-remove-source' = 36; 'obs-reconnect' = 40; 'obs-refresh-scenes' = 36; 'obs-plugin-install' = 40; 'obs-plugin-uninstall' = 38; 'obs-connection-toggle' = 38; 'obs-plugin-details-toggle' = 36; 'obs-tile-connect' = 160; 'obs-tile-plugin' = 160; 'obs-tile-source' = 160; 'obs-route-plugin' = 76; 'obs-route-cable' = 76 }
        MinWidth = @{ 'obs-tile-connect' = 200; 'obs-tile-plugin' = 200; 'obs-tile-source' = 200 }
        A11yDescendantRole = @{ 'obs-connection-toggle' = 'button' }
    },
    @{
        Scene = 'demo-setup-message'
        Keys = @('settings-tab-obs', 'settings-open-help', 'settings-obs', 'obs-done-card', 'obs-done-title', 'obs-done-summary', 'obs-setup-message', 'obs-edit-setup', 'obs-action-tiles', 'obs-tile-connect', 'obs-tile-connect-status', 'obs-tile-connect-address', 'obs-status', 'obs-reconnect', 'obs-refresh-scenes', 'obs-tile-plugin', 'obs-tile-plugin-status', 'obs-plugin-install', 'obs-tile-source', 'obs-tile-source-status', 'obs-source-name', 'obs-setup-source', 'obs-remove-source', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-audio-route-card', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-details-toggle', 'obs-auto-source-card', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-exclude-0')
        Absent = @('obs-wizard', 'obs-wizard-step-connect', 'obs-fields-body', 'obs-route-plugin-hint', 'obs-plugin-restart-obs', 'obs-error', 'obs-plugin-target-0', 'obs-plugin-choose-folder', 'obs-connect-save', 'obs-wizard-back', 'obs-wizard-next', 'obs-plugin-obs-note', 'obs-plugin-link-detail', 'obs-plugin-details', 'obs-plugin-link-card', 'obs-plugin-link-state', 'obs-save', 'obs-scene-exclusions-offline')
        Visible = @('obs-done-card', 'obs-done-title', 'obs-edit-setup', 'obs-setup-message', 'obs-action-tiles', 'obs-tile-connect', 'obs-tile-plugin', 'obs-tile-source', 'obs-tile-connect-status', 'obs-tile-plugin-status', 'obs-tile-source-status', 'obs-reconnect', 'obs-refresh-scenes', 'obs-plugin-install', 'obs-setup-source', 'obs-remove-source', 'obs-manage-title', 'obs-connection-toggle')
        Fit1280 = @('obs-audio-route-card', 'obs-route-plugin', 'obs-route-cable', 'obs-connection-toggle', 'obs-edit-setup')
        Above = @{
            'obs-done-card' = 'obs-action-tiles'
            'obs-action-tiles' = 'obs-manage-title'
            'obs-manage-title' = 'obs-connection-card'
            'obs-connection-card' = 'obs-audio-route-card'
            'obs-audio-route-card' = 'obs-plugin-install-card'
        }
        SameRow = @('obs-tile-connect', 'obs-tile-plugin', 'obs-tile-source')
        Focusable = @('obs-connection-toggle', 'obs-plugin-details-toggle', 'obs-edit-setup', 'obs-refresh-scenes', 'obs-remove-source')
        Checked = @{ 'obs-route-plugin' = $true; 'obs-route-cable' = $false }
        Label = @{ 'obs-edit-setup' = @('Edit setup'); 'obs-route-plugin' = @('OBS plugin (direct)', 'default'); 'obs-connection-toggle' = @('127.0.0.1:4455'); 'obs-plugin-install' = @('Reinstall plugin'); 'obs-plugin-uninstall' = @('Uninstall plugin'); 'obs-setup-source' = @('Set up OBS source'); 'obs-remove-source' = @('Remove source from all scenes'); 'obs-plugin-details-toggle' = @('Show install details'); 'obs-reconnect' = @('Reconnect'); 'obs-refresh-scenes' = @('Refresh scenes'); 'obs-tile-connect-status' = @('Connected'); 'obs-tile-plugin-status' = @('Connected'); 'obs-tile-source-status' = @('Added to scenes') }
        Text = @{ 'obs-done-title' = @('set up'); 'obs-done-summary' = @('OBS plugin (direct)', 'plays straight into OBS', 'follows the active scene'); 'obs-setup-message' = @('Plugin source ''Scene Music (Direct)''', 'added to 2 scenes'); 'obs-status' = @('WebSocket 5.5.0'); 'obs-source-name' = @('Scene Music (Direct)'); 'obs-tile-connect-address' = @('127.0.0.1:4455'); 'obs-plugin-state' = @('Plugin connected (v0.1.0)'); 'obs-plugin-files-status' = @('Files: installed · up to date'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        AnyText = @('Manage & details')
        AnyNotText = @('Could not remove the OBS source', 'Source name')
        MinHeight = @{ 'obs-edit-setup' = 38; 'obs-setup-source' = 40; 'obs-remove-source' = 36; 'obs-reconnect' = 40; 'obs-refresh-scenes' = 36; 'obs-plugin-install' = 40; 'obs-plugin-uninstall' = 38; 'obs-connection-toggle' = 38; 'obs-plugin-details-toggle' = 36; 'obs-tile-connect' = 160; 'obs-tile-plugin' = 160; 'obs-tile-source' = 160; 'obs-route-plugin' = 76; 'obs-route-cable' = 76 }
        MinWidth = @{ 'obs-tile-connect' = 200; 'obs-tile-plugin' = 200; 'obs-tile-source' = 200 }
        A11yDescendantRole = @{ 'obs-connection-toggle' = 'button' }
    },
    @{
        Scene = 'demo-wizard-cable-done'
        Keys = @('settings-tab-obs', 'obs-done-card', 'obs-done-title', 'obs-done-summary', 'obs-setup-message', 'obs-edit-setup', 'obs-action-tiles', 'obs-tile-connect', 'obs-tile-connect-status', 'obs-tile-connect-address', 'obs-tile-plugin', 'obs-tile-plugin-status', 'obs-tile-source', 'obs-tile-source-status', 'obs-status', 'obs-reconnect', 'obs-refresh-scenes', 'obs-plugin-install', 'obs-setup-source', 'obs-remove-source', 'obs-source-name', 'obs-manage-title', 'obs-connection-card', 'obs-connection-toggle', 'obs-audio-route-card', 'obs-route-plugin', 'obs-route-cable', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-uninstall', 'obs-plugin-details-toggle', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-exclude-0')
        Absent = @('obs-wizard', 'obs-plugin-link-state', 'obs-plugin-link-card', 'obs-fields-body', 'obs-plugin-obs-note', 'obs-route-plugin-hint', 'obs-save', 'obs-scene-exclusions-offline')
        Visible = @('obs-done-card', 'obs-edit-setup', 'obs-setup-message', 'obs-action-tiles', 'obs-tile-connect', 'obs-tile-plugin', 'obs-tile-source', 'obs-reconnect', 'obs-plugin-install', 'obs-setup-source', 'obs-remove-source')
        Fit1280 = @('obs-route-plugin', 'obs-route-cable', 'obs-connection-toggle')
        SameRow = @('obs-tile-connect', 'obs-tile-plugin', 'obs-tile-source')
        Checked = @{ 'obs-route-cable' = $true; 'obs-route-plugin' = $false }
        Label = @{ 'obs-route-cable' = @('VB-Cable'); 'obs-edit-setup' = @('Edit setup'); 'obs-tile-connect-status' = @('Connected'); 'obs-tile-plugin-status' = @('Installed'); 'obs-tile-source-status' = @('Added to scenes'); 'obs-plugin-install' = @('Reinstall plugin'); 'obs-reconnect' = @('Reconnect') }
        Text = @{ 'obs-done-summary' = @('VB-Cable', 'plays into OBS through an Audio Input Capture'); 'obs-setup-message' = @('Created ''Scene Music''', 'CABLE Output'); 'obs-source-name' = @('Scene Music'); 'obs-status' = @('WebSocket 5.5.0'); 'obs-plugin-state' = @('Loaded in OBS — waiting for a source'); 'obs-plugin-files-status' = @('Files: installed · up to date'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        AnyText = @('OBS plugin (direct) route only')
        AnyNotText = @('Plugin installed and current', 'needs the bundled OBS plugin')
        MinHeight = @{ 'obs-edit-setup' = 38; 'obs-setup-source' = 40; 'obs-remove-source' = 36; 'obs-reconnect' = 40; 'obs-plugin-install' = 40; 'obs-route-plugin' = 76; 'obs-route-cable' = 76; 'obs-tile-connect' = 160 }
    },
    # ---- Live-presence Done: setup complete from the OBS source presence alone (no setup
    # result message): the Done summary shows without any "Set up OBS source" prompt.
    @{
        Scene = 'demo-wizard-live-done'
        Keys = @('settings-tab-obs', 'settings-open-help', 'settings-obs', 'obs-done-card', 'obs-done-title', 'obs-done-summary', 'obs-edit-setup', 'obs-action-tiles', 'obs-tile-connect', 'obs-tile-plugin', 'obs-tile-source', 'obs-tile-connect-status', 'obs-tile-plugin-status', 'obs-tile-source-status', 'obs-route-plugin', 'obs-route-cable', 'obs-manage-title', 'obs-connection-card', 'obs-connection-toggle', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-exclude-0')
        Absent = @('obs-wizard', 'obs-setup-message', 'obs-route-plugin-hint', 'obs-save', 'obs-wizard-step-done', 'obs-plugin-link-state', 'obs-scene-exclusions-offline')
        Visible = @('obs-done-card', 'obs-done-title', 'obs-done-summary', 'obs-edit-setup', 'obs-action-tiles', 'obs-tile-connect', 'obs-tile-plugin', 'obs-tile-source', 'obs-tile-source-status')
        Label = @{ 'obs-tile-source-status' = @('Added to scenes'); 'obs-tile-plugin-status' = @('Connected'); 'obs-tile-connect-status' = @('Connected'); 'obs-edit-setup' = @('Edit setup') }
        Text = @{ 'obs-done-title' = @('set up'); 'obs-done-summary' = @('OBS plugin (direct)', 'plays straight into OBS', 'follows the active scene'); 'obs-plugin-state' = @('Plugin connected (v0.1.0)'); 'obs-plugin-files-status' = @('Files: installed · up to date'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        AnyNotText = @('Ready to add', 'Waiting for plugin', 'Set up the music source')
    },
    # ---- Edit setup: finished setup reopened at Audio route; all rows checked, header shows
    # the clickable Done pill back to the summary.
    @{
        Scene = 'demo-wizard-edit'
        Keys = @('obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-wizard-step-done', 'obs-setup-checklist', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-wizard-step-plugin', 'obs-wizard-step-source', 'obs-step-connect-status', 'obs-step-plugin-status', 'obs-step-source-status', 'obs-wizard-panel', 'obs-wizard-title', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-wizard-back', 'obs-wizard-next', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-details-toggle', 'obs-auto-source-card', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-exclude-0')
        Absent = @('obs-done-card', 'obs-edit-setup', 'obs-wizard-helper', 'obs-setup-badge', 'obs-action-tiles', 'obs-wizard-kicker', 'obs-route-next-hint', 'obs-save', 'obs-audio-route-card', 'obs-route-plugin-hint', 'obs-scene-exclusions-offline')
        Visible = @('obs-wizard', 'obs-wizard-step-done', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-route-plugin', 'obs-route-cable', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-step-plugin', 'obs-wizard-step-source')
        Focusable = @('obs-wizard-step-done', 'obs-wizard-step-connect', 'obs-wizard-step-plugin', 'obs-wizard-step-source')
        SameRow = @('obs-route-plugin', 'obs-route-cable')
        Checked = @{ 'obs-route-plugin' = $true; 'obs-route-cable' = $false }
        Label = @{ 'obs-wizard-step-done' = @('Done', 'setup complete'); 'obs-wizard-step-route' = @('Step 2 of 4', 'Audio route'); 'obs-wizard-step-source' = @('Step 4 of 4', 'Set up OBS source', 'done'); 'obs-wizard-next' = @('Continue') }
        Text = @{ 'obs-setup-progress' = @('4 of 4 done'); 'obs-wizard-title' = @('Choose how audio reaches OBS'); 'obs-step-plugin-status' = @('Plugin connected (v0.1.0)'); 'obs-step-source-status' = @('Added to scenes'); 'obs-plugin-state' = @('Plugin connected (v0.1.0)'); 'obs-plugin-files-status' = @('Files: installed · up to date'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        Help = @{ 'obs-wizard-next' = @('Continue to Install plugin'); 'obs-wizard-step-done' = @('Back to the setup summary') }
        MinHeight = @{ 'obs-route-plugin' = 76; 'obs-route-cable' = 76; 'obs-wizard-back' = 40; 'obs-wizard-next' = 40; 'obs-wizard-step-done' = 36; 'obs-wizard-step-connect' = 36; 'obs-wizard-step-plugin' = 36; 'obs-wizard-step-source' = 36 }
        MinWidth = @{ 'obs-route-plugin' = 320; 'obs-route-cable' = 320 }
    },
    @{
        Scene = 'demo-wizard-done-details'
        Keys = @('obs-done-card', 'obs-action-tiles', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-details-toggle', 'obs-plugin-details', 'obs-plugin-targets', 'obs-plugin-target-0', 'obs-plugin-obs-list', 'obs-plugin-obs-row-0', 'obs-plugin-choose-folder', 'obs-plugin-uninstall', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count')
        Absent = @('obs-wizard')
        Label = @{ 'obs-plugin-details-toggle' = @('Hide install details') }
        Text = @{ 'obs-plugin-state' = @('Plugin connected (v0.1.0)'); 'obs-plugin-files-status' = @('Files: installed · up to date'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected') }
        AnyText = @('C:\ProgramData\obs-studio\plugins\obs-music-manager', 'OBS installations')
    },
    @{
        Scene = 'demo-wizard-connect-error'
        Keys = @('settings-tab-obs', 'obs-wizard', 'obs-wizard-step-connect', 'obs-wizard-panel', 'obs-connect-error', 'obs-connect-error-row', 'obs-host-port-row', 'obs-port', 'obs-connect-save', 'obs-wizard-next', 'obs-wizard-helper', 'obs-wizard-step-route')
        Absent = @('obs-setup-source', 'obs-plugin-install', 'obs-done-card')
        Disabled = @('obs-wizard-next')
        Visible = @('obs-connect-error', 'obs-port', 'obs-connect-save', 'obs-wizard-next', 'obs-wizard-helper', 'obs-wizard-step-route')
        Label = @{ 'obs-connect-save' = @('Save & Connect') }
        Text = @{ 'obs-connect-error' = @('Port must be a number from 1 to 65535'); 'obs-wizard-helper' = @('Connect to OBS to continue') }
        MinHeight = @{ 'obs-connect-save' = 44; 'obs-wizard-next' = 40 }
        A11yNames = @{ 'obs-password' = 'OBS WebSocket password' }
    },
    @{
        Scene = 'demo-wizard-source-offline'
        Keys = @('obs-wizard', 'obs-setup-header', 'obs-setup-progress', 'obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-wizard-step-plugin', 'obs-wizard-step-source', 'obs-wizard-panel', 'obs-source-ready', 'obs-setup-source', 'obs-remove-source', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper', 'obs-source-manage', 'obs-source-name', 'obs-manage-title', 'obs-connection-card', 'obs-connection-header', 'obs-connection-toggle', 'obs-audio-route-card', 'obs-audio-route-options', 'obs-route-plugin', 'obs-route-cable', 'obs-plugin-install-card', 'obs-plugin-bundled', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-manage-row', 'obs-plugin-uninstall', 'obs-plugin-obs-note', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-source-exclusion-empty')
        Absent = @('obs-setup-message', 'obs-done-card', 'obs-plugin-install', 'obs-save', 'obs-route-plugin-hint')
        Disabled = @('obs-setup-source', 'obs-remove-source', 'obs-wizard-next')
        Visible = @('obs-source-ready', 'obs-setup-source', 'obs-remove-source', 'obs-wizard-next', 'obs-wizard-helper', 'obs-wizard-step-connect')
        Label = @{ 'obs-wizard-step-source' = @('Step 4 of 4', 'Set up OBS source'); 'obs-wizard-step-connect' = @('Step 1 of 4', 'Connect to OBS', 'not done'); 'obs-remove-source' = @('Remove source from all scenes'); 'obs-wizard-next' = @('Finish') }
        Text = @{ 'obs-setup-progress' = @('1 of 4 done'); 'obs-source-ready' = @('OBS is offline', 'connect first'); 'obs-wizard-helper' = @('Connect to OBS first'); 'obs-step-connect-status' = @('Not connected'); 'obs-source-exclusion-empty' = @('Connect to OBS to list scenes.'); 'obs-plugin-state' = @('Plugin not installed'); 'obs-plugin-files-status' = @('Files: not installed'); 'obs-plugin-kind-status' = @('OBS: connect to check'); 'obs-plugin-comm-status' = @('Source: waiting for a source') }
        Help = @{ 'obs-setup-source' = @('OBS is offline'); 'obs-remove-source' = @('OBS is offline') }
        MinHeight = @{ 'obs-setup-source' = 44; 'obs-remove-source' = 38; 'obs-wizard-next' = 40 }
    },
    @{
        Scene = 'demo-settings-obs-expanded'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-wizard', 'obs-wizard-step-connect', 'obs-wizard-panel', 'obs-wizard-title', 'obs-status', 'obs-status-row', 'obs-reconnect', 'obs-refresh-scenes', 'obs-connection-card', 'obs-connection-toggle', 'obs-fields-body', 'obs-host', 'obs-port', 'obs-password', 'obs-source', 'obs-save', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-step-route', 'obs-wizard-step-plugin', 'obs-step-route-status', 'obs-plugin-install-card', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions')
        Absent = @('obs-error', 'obs-connect-save', 'obs-status-card', 'obs-done-card', 'obs-wizard-kicker', 'obs-setup-badge', 'obs-scene-exclusions-offline')
        Visible = @('obs-status', 'obs-connection-toggle', 'obs-host', 'obs-port', 'obs-source', 'obs-save', 'obs-wizard-next', 'obs-wizard-back', 'obs-wizard-step-route', 'obs-wizard-step-plugin')
        Label = @{ 'obs-wizard-step-connect' = @('Step 1 of 4', 'Connect to OBS'); 'obs-connection-toggle' = @('127.0.0.1:4455'); 'obs-wizard-next' = @('Continue') }
        Text = @{ 'obs-status' = @('Connected to OBS (WebSocket 5.5.0)'); 'obs-wizard-title' = @('OBS is connected'); 'obs-setup-progress' = @('1 of 4 done'); 'obs-plugin-state' = @('Plugin not installed'); 'obs-plugin-files-status' = @('Files: not installed'); 'obs-plugin-kind-status' = @('OBS: plugin not loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        MinHeight = @{ 'obs-save' = 38; 'obs-connection-toggle' = 38; 'obs-reconnect' = 38; 'obs-refresh-scenes' = 38; 'obs-wizard-next' = 40; 'obs-wizard-back' = 40 }
        A11yNames = @{ 'obs-password' = 'OBS WebSocket password' }
        A11yDescendantRole = @{ 'obs-password' = 'password-input'; 'obs-connection-toggle' = 'button' }
    },
    @{
        Scene = 'demo-plugin-upgrade'
        Keys = @('settings-tab-obs', 'obs-wizard-step-plugin', 'obs-setup-badge', 'obs-setup-progress', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-actions', 'obs-plugin-restart-obs', 'obs-plugin-install', 'obs-plugin-obs-note', 'obs-plugin-details', 'obs-plugin-uninstall', 'obs-wizard-back', 'obs-wizard-next', 'obs-wizard-helper')
        Absent = @('obs-plugin-link-state', 'obs-plugin-detail', 'obs-plugin-pending', 'obs-plugin-details-toggle')
        Disabled = @('obs-plugin-install', 'obs-wizard-next')
        Visible = @('obs-plugin-state', 'obs-plugin-health', 'obs-plugin-restart-obs', 'obs-plugin-install', 'obs-plugin-obs-note', 'obs-wizard-next', 'obs-wizard-helper', 'obs-setup-badge')
        Fit1280 = @('obs-plugin-choose-folder', 'obs-plugin-target-0', 'obs-plugin-obs-row-0', 'obs-plugin-uninstall')
        Focusable = @('obs-wizard-step-connect', 'obs-wizard-step-route', 'obs-wizard-step-source')
        Label = @{ 'obs-plugin-install' = @('Update plugin'); 'obs-plugin-restart-obs' = @('Restart OBS now'); 'obs-wizard-next' = @('Continue'); 'obs-wizard-step-plugin' = @('Step 3 of 4', 'Install the OBS plugin'); 'obs-setup-badge' = @('Needs attention') }
        Text = @{ 'obs-setup-progress' = @('2 of 4 done'); 'obs-plugin-state' = @('older than v0.1.0', 'upgrade staged'); 'obs-plugin-files-status' = @('Files: update staged'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected · older plugin'); 'obs-plugin-obs-note' = @('Restart OBS now', 'close and reopen OBS'); 'obs-wizard-helper' = @('Restart OBS to finish the plugin setup') }
        NotText = @{ 'obs-plugin-state' = @('restart OBS') }
        MinHeight = @{ 'obs-plugin-install' = 44; 'obs-plugin-restart-obs' = 44; 'obs-wizard-next' = 40; 'obs-plugin-uninstall' = 38 }
    },
    @{
        Scene = 'demo-plugin-elevation'
        Keys = @('settings-tab-obs', 'obs-wizard-step-plugin', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-install', 'obs-plugin-choose-folder', 'obs-plugin-obs-note', 'obs-wizard-next', 'obs-setup-badge')
        Absent = @('obs-plugin-link-state', 'obs-plugin-detail', 'obs-plugin-restart-obs', 'obs-plugin-pending')
        Disabled = @('obs-plugin-uninstall')
        Visible = @('obs-plugin-state', 'obs-plugin-health', 'obs-plugin-install', 'obs-plugin-obs-note', 'obs-wizard-next', 'obs-wizard-helper')
        Fit1280 = @('obs-plugin-choose-folder', 'obs-plugin-target-0', 'obs-plugin-obs-row-0')
        Label = @{ 'obs-plugin-install' = @('Install plugin'); 'obs-wizard-next' = @('Continue'); 'obs-setup-badge' = @('Needs attention') }
        Text = @{ 'obs-setup-progress' = @('2 of 4 done'); 'obs-plugin-state' = @('Administrator permission required'); 'obs-plugin-files-status' = @('Files: permission needed'); 'obs-plugin-kind-status' = @('OBS: plugin not loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-plugin-obs-note' = @('Click Install plugin and accept the UAC prompt', 'portable OBS folder'); 'obs-wizard-helper' = @('Install the plugin to continue') }
        MinHeight = @{ 'obs-plugin-install' = 44; 'obs-plugin-choose-folder' = 38; 'obs-wizard-next' = 40; 'obs-plugin-uninstall' = 38 }
    },
    @{
        Scene = 'demo-plugin-deferred'
        Keys = @('settings-tab-obs', 'obs-wizard-step-plugin', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-restart-obs', 'obs-plugin-obs-note', 'obs-plugin-install', 'obs-wizard-next', 'obs-wizard-helper')
        Absent = @('obs-plugin-link-state', 'obs-plugin-pending', 'obs-plugin-clear-folder', 'obs-plugin-detail')
        Disabled = @('obs-plugin-restart-obs', 'obs-plugin-install', 'obs-wizard-next')
        Label = @{ 'obs-plugin-install' = @('Update plugin'); 'obs-plugin-restart-obs' = @('Restart OBS now'); 'obs-wizard-next' = @('Continue') }
        Text = @{ 'obs-setup-progress' = @('2 of 4 done'); 'obs-plugin-state' = @('older than v0.1.0', 'upgrade staged'); 'obs-plugin-files-status' = @('Files: update waiting for OBS'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected · older plugin'); 'obs-plugin-obs-note' = @('Restart OBS now', 'when it is safe'); 'obs-wizard-helper' = @('Restart OBS to finish the plugin setup') }
        MinHeight = @{ 'obs-plugin-install' = 44; 'obs-plugin-restart-obs' = 44; 'obs-wizard-next' = 40 }
    },
    @{
        Scene = 'demo-plugin-error'
        Keys = @('settings-tab-obs', 'obs-wizard', 'obs-wizard-step-connect', 'obs-step-connect-status', 'obs-wizard-step-plugin', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-invalid-folder', 'obs-plugin-detail', 'obs-plugin-clear-folder', 'obs-plugin-choose-folder', 'obs-plugin-obs-empty', 'obs-plugin-install', 'obs-wizard-next', 'obs-wizard-helper')
        Absent = @('obs-plugin-link-state', 'obs-plugin-selected-obs', 'obs-plugin-obs-note', 'obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-obs-row-0', 'obs-remove-source', 'obs-setup-source', 'obs-setup-message')
        Disabled = @('obs-plugin-install', 'obs-wizard-next', 'obs-plugin-uninstall')
        Visible = @('obs-plugin-state', 'obs-plugin-invalid-folder', 'obs-plugin-detail', 'obs-plugin-clear-folder', 'obs-plugin-choose-folder', 'obs-plugin-install', 'obs-wizard-next', 'obs-wizard-helper', 'obs-setup-badge')
        Fit1280 = @('obs-plugin-obs-empty', 'obs-plugin-obs-list', 'obs-plugin-uninstall')
        Label = @{ 'obs-wizard-step-connect' = @('Step 1 of 4', 'Connect to OBS', 'not done'); 'obs-plugin-install' = @('Install plugin'); 'obs-wizard-next' = @('Continue'); 'obs-setup-badge' = @('Action needed') }
        Text = @{ 'obs-plugin-detail' = @('Invalid OBS folder:'); 'obs-plugin-state' = @('Plugin setup error'); 'obs-plugin-files-status' = @('Files: setup error'); 'obs-plugin-kind-status' = @('OBS: connect to check'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-wizard-helper' = @('Install the plugin to continue'); 'obs-setup-progress' = @('1 of 4 done'); 'obs-step-connect-status' = @('Not connected') }
        Help = @{ 'obs-plugin-install' = @('Use automatic discovery or choose a valid OBS folder first'); 'obs-wizard-next' = @('Install the plugin to continue') }
        MinHeight = @{ 'obs-plugin-install' = 44; 'obs-plugin-clear-folder' = 34; 'obs-plugin-choose-folder' = 38 }
    },
    @{
        Scene = 'demo-plugin-rejected'
        Keys = @('settings-tab-obs', 'obs-wizard-step-plugin', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-invalid-folder', 'obs-plugin-detail', 'obs-plugin-clear-folder', 'obs-plugin-choose-folder', 'obs-plugin-obs-row-0', 'obs-plugin-install', 'obs-wizard-next', 'toast', 'toast-message')
        Absent = @('obs-plugin-link-state', 'obs-plugin-selected-obs', 'obs-plugin-obs-note', 'obs-plugin-restart-obs', 'obs-plugin-pending')
        Disabled = @('obs-plugin-install', 'obs-wizard-next')
        Visible = @('obs-plugin-detail', 'obs-plugin-clear-folder', 'obs-plugin-choose-folder', 'obs-plugin-install', 'obs-wizard-helper')
        Label = @{ 'obs-setup-badge' = @('Action needed') }
        Text = @{ 'obs-plugin-detail' = @('Invalid OBS folder:'); 'toast-message' = @('No obs64.exe found'); 'obs-plugin-state' = @('Plugin setup error'); 'obs-plugin-files-status' = @('Files: setup error'); 'obs-plugin-kind-status' = @('OBS: plugin not loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-setup-progress' = @('2 of 4 done') }
        Help = @{ 'obs-plugin-install' = @('Use automatic discovery or choose a valid OBS folder first') }
        MinHeight = @{ 'obs-plugin-clear-folder' = 34; 'obs-plugin-choose-folder' = 38 }
    },
    @{
        Scene = 'demo-plugin-working'
        Keys = @('settings-tab-obs', 'obs-wizard-step-plugin', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-detail', 'obs-plugin-pending', 'obs-plugin-install', 'obs-plugin-obs-list', 'obs-wizard-next', 'obs-wizard-helper')
        Absent = @('obs-plugin-link-state', 'obs-plugin-obs-note', 'obs-plugin-restart-obs')
        Disabled = @('obs-plugin-install', 'obs-wizard-next', 'obs-plugin-uninstall')
        Label = @{ 'obs-plugin-install' = @('Install plugin'); 'obs-wizard-next' = @('Continue') }
        Text = @{ 'obs-plugin-state' = @('Working'); 'obs-plugin-files-status' = @('Files: updating…'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-plugin-detail' = @('Copying plugin files'); 'obs-plugin-pending' = @('Pending: upgrade'); 'obs-wizard-helper' = @('Waiting for the plugin install to finish'); 'obs-setup-progress' = @('2 of 4 done') }
        MinHeight = @{ 'obs-plugin-install' = 44; 'obs-wizard-next' = 40 }
    },
    @{
        Scene = 'demo-plugin-outdated'
        Keys = @('settings-tab-obs', 'obs-wizard-step-plugin', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-target-0', 'obs-plugin-install', 'obs-plugin-obs-note', 'obs-wizard-next', 'obs-wizard-helper')
        Absent = @('obs-plugin-link-state', 'obs-plugin-detail', 'obs-plugin-restart-obs', 'obs-plugin-pending')
        Label = @{ 'obs-plugin-install' = @('Update plugin'); 'obs-wizard-next' = @('Continue'); 'obs-setup-badge' = @('Needs attention') }
        Text = @{ 'obs-plugin-state' = @('older than v0.1.0', 'upgrade available'); 'obs-plugin-files-status' = @('Files: update available'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected · older plugin'); 'obs-plugin-obs-note' = @('Update plugin will close and reopen OBS'); 'obs-wizard-helper' = @('Update the plugin to continue') }
        MinHeight = @{ 'obs-plugin-install' = 44 }
    },
    @{
        Scene = 'demo-plugin-nohandshake'
        Keys = @('settings-tab-obs', 'obs-wizard-step-plugin', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-detail', 'obs-plugin-target-0', 'obs-plugin-install', 'obs-wizard-next', 'obs-wizard-helper')
        Absent = @('obs-plugin-link-state', 'obs-plugin-link-detail', 'obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-obs-note')
        Label = @{ 'obs-plugin-install' = @('Reinstall plugin'); 'obs-wizard-next' = @('Continue') }
        Text = @{ 'obs-plugin-state' = @('restart OBS to load it'); 'obs-plugin-files-status' = @('Files: installed'); 'obs-plugin-kind-status' = @('OBS: plugin not loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-plugin-detail' = @('Restart OBS to load the plugin, then set up OBS source.'); 'obs-wizard-helper' = @('Restart OBS to load the plugin'); 'obs-setup-progress' = @('2 of 4 done') }
        MinHeight = @{ 'obs-plugin-install' = 44 }
    },
    @{
        Scene = 'demo-plugin-loaded-waiting'
        Keys = @('settings-tab-obs', 'obs-wizard-step-plugin', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-detail', 'obs-plugin-target-0', 'obs-plugin-install', 'obs-wizard-next', 'obs-setup-progress', 'obs-step-connect-status', 'obs-step-route-status', 'obs-step-source-status')
        Absent = @('obs-plugin-link-state', 'obs-plugin-link-detail', 'obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-obs-note', 'obs-wizard-helper')
        Label = @{ 'obs-plugin-install' = @('Reinstall plugin'); 'obs-wizard-next' = @('Continue') }
        Text = @{ 'obs-plugin-state' = @('Loaded in OBS — waiting for a source'); 'obs-plugin-files-status' = @('Files: installed'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-plugin-detail' = @('Set up OBS source to connect to the plugin.'); 'obs-setup-progress' = @('3 of 4 done'); 'obs-step-source-status' = @('Ready to add'); 'obs-step-route-status' = @('OBS plugin (direct)'); 'obs-step-connect-status' = @('Connected to OBS (WebSocket 5.5.0)') }
        MinHeight = @{ 'obs-plugin-install' = 44 }
    },
    @{
        Scene = 'demo-plugin-unsupported'
        Keys = @('settings-tab-obs', 'obs-wizard-step-plugin', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-obs-row-0', 'obs-plugin-install', 'obs-plugin-obs-note', 'obs-wizard-next', 'obs-wizard-helper')
        Absent = @('obs-plugin-link-state', 'obs-plugin-detail', 'obs-plugin-restart-obs', 'obs-plugin-pending')
        Disabled = @('obs-plugin-install', 'obs-wizard-next')
        Label = @{ 'obs-plugin-install' = @('Install plugin'); 'obs-wizard-next' = @('Continue') }
        Text = @{ 'obs-plugin-state' = @('OBS 33+ required for the plugin'); 'obs-plugin-files-status' = @('Files: not checked'); 'obs-plugin-kind-status' = @('OBS: plugin not loaded'); 'obs-plugin-comm-status' = @('Source: waiting for a source'); 'obs-plugin-obs-note' = @('VB-Cable works with OBS 28+', 'switch Audio route above'); 'obs-wizard-helper' = @('Switch to VB-Cable') }
        MinHeight = @{ 'obs-plugin-install' = 44 }
    },
    @{
        Scene = 'demo-plugin-selected-folder'
        Keys = @('settings-tab-obs', 'obs-wizard-step-plugin', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-selected-obs', 'obs-plugin-clear-folder', 'obs-plugin-obs-row-0', 'obs-plugin-target-0', 'obs-plugin-install', 'obs-plugin-obs-note', 'obs-wizard-next')
        Absent = @('obs-plugin-link-state', 'obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-detail')
        Label = @{ 'obs-plugin-install' = @('Update plugin') }
        Text = @{ 'obs-plugin-state' = @('older than v0.1.0', 'upgrade available'); 'obs-plugin-files-status' = @('Files: update available'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected · older plugin'); 'obs-plugin-selected-obs' = @('D:\PortableOBS'); 'obs-plugin-obs-note' = @('Update plugin will close and reopen OBS') }
        NotText = @{ 'obs-plugin-selected-obs' = @('(not valid)') }
        MinHeight = @{ 'obs-plugin-install' = 44; 'obs-plugin-clear-folder' = 34; 'obs-plugin-choose-folder' = 38 }
    },
    @{
        Scene = 'demo-plugin-incompatible'
        Keys = @('settings-tab-obs', 'obs-wizard-step-plugin', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-bundled', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-plugin-install', 'obs-wizard-next', 'obs-wizard-helper')
        Absent = @('obs-plugin-detail', 'obs-plugin-link-state', 'obs-plugin-restart-obs', 'obs-plugin-pending', 'obs-plugin-obs-note')
        Disabled = @('obs-plugin-install', 'obs-wizard-next')
        Label = @{ 'obs-plugin-install' = @('Update plugin'); 'obs-setup-badge' = @('Action needed') }
        Text = @{ 'obs-plugin-state' = @('OBS plugin incompatible'); 'obs-plugin-files-status' = @('Files: incompatible'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: handshake rejected'); 'obs-wizard-helper' = @('Update the app, or uninstall and reinstall the plugin'); 'obs-setup-progress' = @('2 of 4 done') }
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
        Scene = 'demo-settings-source-management'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-done-card', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-scene-0', 'obs-source-scene-name-0', 'obs-source-tracks-0', 'obs-source-status-0', 'obs-source-exclude-0', 'obs-source-scene-1', 'obs-source-scene-name-1', 'obs-source-tracks-1', 'obs-source-status-1', 'obs-source-exclude-1', 'obs-source-scene-2', 'obs-source-scene-name-2', 'obs-source-tracks-2', 'obs-source-status-2', 'obs-source-exclude-2', 'obs-source-scene-3', 'obs-source-scene-name-3', 'obs-source-tracks-3', 'obs-source-status-3', 'obs-source-exclude-3')
        Absent = @('obs-source-exclusion-empty', 'obs-scene-exclusions-offline', 'obs-auto-source-error', 'obs-auto-source-paused')
        Text = @{
            'obs-source-status-0' = @('Present')
            'obs-source-status-1' = @('Disabled in OBS')
            'obs-source-status-2' = @('Excluded')
            'obs-source-status-3' = @('No songs — skipped')
            'obs-scene-exclusions-count' = @('1 of 4 scenes excluded')
            'obs-source-tracks-0' = @('4 tracks')
            'obs-source-tracks-3' = @('No songs yet')
        }
        Checked = @{ 'obs-auto-source-manage' = $true; 'obs-source-exclude-0' = $false; 'obs-source-exclude-1' = $false; 'obs-source-exclude-2' = $true; 'obs-source-exclude-3' = $false }
        Label = @{ 'obs-source-exclude-2' = @('Exclude Scene 3') }
        MinHeight = @{ 'obs-source-exclude-0' = 30; 'obs-auto-source-manage' = 30 }
        AnyText = @('Excluded scenes are skipped by automatic source management and music playback', 'Scene exclusions', 'No songs — skipped')
        A11yRoles = @('switch')
    },
    @{
        Scene = 'demo-settings-source-management-offline'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-wizard-step-connect', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-source-exclusion-empty', 'obs-plugin-install-card', 'obs-plugin-status-block', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status')
        Absent = @('obs-source-exclusions', 'obs-source-exclude-0', 'obs-source-status-0', 'obs-done-card', 'obs-route-plugin-hint', 'obs-save', 'obs-scene-exclusions-count', 'obs-scene-exclusions-offline')
        Text = @{
            'obs-source-exclusion-empty' = @('Connect to OBS to list scenes.')
            'obs-plugin-state' = @('Installed — connect to OBS to check')
            'obs-plugin-files-status' = @('Files: installed · up to date')
            'obs-plugin-kind-status' = @('OBS: connect to check')
            'obs-plugin-comm-status' = @('Source: waiting for a source')
        }
        Checked = @{ 'obs-auto-source-manage' = $false }
    },
    @{
        Scene = 'demo-source-no-scenes'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-done-card', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-source-exclusion-empty')
        Absent = @('obs-source-exclusions', 'obs-source-exclude-0', 'obs-source-status-0', 'obs-auto-source-error', 'obs-auto-source-paused', 'obs-scene-exclusions-count', 'obs-scene-exclusions-offline')
        Text = @{ 'obs-source-exclusion-empty' = @('No scenes reported by OBS.') }
    },
    @{
        Scene = 'demo-source-stale-exclusion'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-done-card', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-scene-0', 'obs-source-scene-1', 'obs-source-scene-2', 'obs-source-scene-3', 'obs-source-scene-4', 'obs-source-scene-name-4', 'obs-source-tracks-4', 'obs-source-status-3', 'obs-source-status-4', 'obs-source-exclude-2', 'obs-source-exclude-4')
        Absent = @('obs-source-exclusion-empty', 'obs-scene-exclusions-offline', 'obs-auto-source-error', 'obs-auto-source-paused')
        Text = @{
            'obs-source-status-3' = @('No songs', 'skipped')
            'obs-source-status-4' = @('Not in OBS')
            'obs-source-scene-name-4' = @('Deleted Scene')
            'obs-source-tracks-4' = @('Not in OBS')
            'obs-scene-exclusions-count' = @('1 of 4 scenes excluded · 1 not in OBS')
        }
        Label = @{ 'obs-source-exclude-4' = @('Exclude Deleted Scene'); 'obs-source-exclude-2' = @('Exclude Scene 3') }
        Checked = @{ 'obs-source-exclude-2' = $true; 'obs-source-exclude-4' = $true; 'obs-source-exclude-0' = $false }
        AnyText = @('Deleted Scene')
    },
    @{
        Scene = 'demo-source-paused'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-done-card', 'obs-auto-source-card', 'obs-auto-source-paused', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-exclude-0')
        Absent = @('obs-auto-source-error', 'obs-source-exclusion-empty', 'obs-scene-exclusions-offline')
        Text = @{ 'obs-auto-source-paused' = @('Automatic placement paused after manual removal', 'Set up OBS source, switch route, or toggle automatic management to resume.'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        Checked = @{ 'obs-auto-source-manage' = $true }
    },
    @{
        Scene = 'demo-auto-source-error'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-done-card', 'obs-auto-source-card', 'obs-auto-source-error', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-exclude-0')
        Absent = @('obs-auto-source-paused', 'obs-wizard-auto-source-error', 'obs-scene-exclusions-offline')
        Text = @{ 'obs-auto-source-error' = @('Could not add the source to scene "Scene 2"', 'OBS refused the scene item request'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
    },
    @{
        Scene = 'demo-wizard-auto-source-error'
        Keys = @('settings-tab-obs', 'settings-obs', 'obs-wizard', 'obs-wizard-step-source', 'obs-source-ready', 'obs-wizard-auto-source-error', 'obs-setup-badge', 'obs-auto-source-error', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions')
        Absent = @('obs-done-card', 'obs-edit-setup', 'obs-step-source-status', 'obs-scene-exclusions-offline')
        Text = @{
            'obs-source-ready' = @('The last automatic source change failed', 'check the error below')
            'obs-wizard-auto-source-error' = @('Could not add the source to scene "Scene 2"')
            'obs-scene-exclusions-count' = @('No scenes excluded')
        }
        Label = @{ 'obs-setup-badge' = @('Action needed') }
    },
    @{
        Scene = 'demo-setup-failed'
        Keys = @('settings-tab-obs', 'obs-wizard', 'obs-wizard-step-source', 'obs-source-ready', 'obs-setup-message', 'obs-setup-source', 'obs-remove-source', 'obs-wizard-next', 'obs-wizard-helper', 'obs-setup-badge', 'obs-setup-progress', 'obs-manage-title', 'obs-connection-card', 'obs-audio-route-card', 'obs-route-plugin', 'obs-route-cable', 'obs-plugin-install-card', 'obs-plugin-status-block', 'obs-plugin-state-row', 'obs-plugin-state', 'obs-plugin-health', 'obs-plugin-files-status', 'obs-plugin-kind-status', 'obs-plugin-comm-status', 'obs-auto-source-card', 'obs-auto-source-manage', 'obs-scene-exclusions-card', 'obs-scene-exclusions-title', 'obs-scene-exclusions-desc', 'obs-scene-exclusions-count', 'obs-source-exclusions', 'obs-source-exclude-0')
        Absent = @('obs-done-card', 'obs-edit-setup', 'obs-plugin-install', 'obs-scene-exclusions-offline')
        Disabled = @('obs-wizard-next')
        Visible = @('obs-source-ready', 'obs-setup-message', 'obs-setup-source', 'obs-wizard-next', 'obs-setup-badge')
        Fit1280 = @('obs-remove-source', 'obs-source-manage')
        Label = @{ 'obs-wizard-step-source' = @('Step 4 of 4', 'Set up OBS source'); 'obs-wizard-next' = @('Finish'); 'obs-setup-badge' = @('Action needed') }
        Text = @{ 'obs-wizard-helper' = @('Set up the source to finish'); 'obs-setup-progress' = @('3 of 4 done'); 'obs-source-ready' = @('The last source change failed'); 'obs-plugin-state' = @('Plugin connected (v0.1.0)'); 'obs-plugin-files-status' = @('Files: installed · up to date'); 'obs-plugin-kind-status' = @('OBS: plugin loaded'); 'obs-plugin-comm-status' = @('Source: connected'); 'obs-scene-exclusions-count' = @('No scenes excluded') }
        AnyText = @('Could not remove the OBS source', 'Nothing was removed')
        MinHeight = @{ 'obs-setup-source' = 44; 'obs-remove-source' = 38 }
    },
    @{
        Scene = 'demo-confirm-remove-obs-source'
        Keys = @('confirm-remove-obs-source-dialog', 'confirm-remove-obs-source-ok', 'confirm-remove-obs-source-layer', 'confirm-remove-obs-source-scrim', 'screen-settings', 'settings-obs', 'obs-remove-source', 'obs-wizard-step-source', 'close')
        Absent = @('confirm-remove-tracks-dialog', 'confirm-delete-theme-dialog', 'confirm-delete-group-dialog', 'confirm-uninstall-plugin-dialog', 'obs-done-card')
        Label = @{ 'confirm-remove-obs-source-ok' = @('Remove from all scenes') }
        AnyText = @('Remove OBS source?', 'Scene Music (Direct)', 'from every scene', 'top-level scene items only', 'items inside OBS groups are left in place', 'Other sources and inputs are left alone', 'nothing is deleted from disk', 'Remove from all scenes', 'automatic placement stays paused until you click Set up OBS source')
        MinHeight = @{ 'confirm-remove-obs-source-ok' = 28; 'close' = 28 }
    },
    @{
        Scene = 'demo-confirm-remove-obs-source-cable'
        Keys = @('confirm-remove-obs-source-dialog', 'confirm-remove-obs-source-ok', 'confirm-remove-obs-source-layer', 'confirm-remove-obs-source-scrim', 'screen-settings', 'settings-obs', 'obs-remove-source', 'obs-wizard-step-source', 'close')
        Absent = @('confirm-remove-tracks-dialog', 'confirm-delete-theme-dialog', 'confirm-delete-group-dialog', 'confirm-uninstall-plugin-dialog', 'obs-done-card', 'obs-wizard-step-plugin')
        Label = @{ 'confirm-remove-obs-source-ok' = @('Remove from all scenes') }
        AnyText = @('Remove OBS source?', '"Scene Music"', 'from every scene', 'top-level scene items only', 'Remove from all scenes')
        MinHeight = @{ 'confirm-remove-obs-source-ok' = 28; 'close' = 28 }
    },
    @{
        Scene = 'demo-confirm-uninstall-plugin'
        Keys = @('confirm-uninstall-plugin-dialog', 'confirm-uninstall-plugin-ok', 'confirm-uninstall-plugin-layer', 'confirm-uninstall-plugin-scrim', 'screen-settings', 'settings-tab-obs', 'obs-wizard-step-source', 'close')
        Absent = @('confirm-remove-tracks-dialog', 'confirm-delete-theme-dialog', 'confirm-delete-group-dialog', 'confirm-remove-obs-source-dialog', 'obs-done-card')
        Label = @{ 'confirm-uninstall-plugin-ok' = @('Uninstall plugin') }
        AnyText = @('Uninstall the OBS plugin?', 'Direct audio to OBS stops', 'Audio route to VB-Cable', 'OBS scenes and other plugins are not touched', 'Uninstall plugin')
        MinHeight = @{ 'confirm-uninstall-plugin-ok' = 28; 'close' = 28 }
    },
    @{
        Scene = 'demo-settings-about'
        Keys = @('settings-tab-about', 'settings-open-help', 'settings-about', 'about-app-card', 'about-credits-card', 'about-repo-url', 'about-open-repo', 'about-open-help', 'about-open-obs')
        Absent = @()
        Visible = @('about-app-card', 'about-repo-url', 'about-open-repo', 'about-open-help', 'about-open-obs')
        Fit1280 = @('about-app-card', 'about-credits-card', 'about-open-help', 'about-open-obs')
        AnyText = @('Rune', 'rune-kit', 'Symphonia', 'windows-rs', 'ureq', 'tungstenite', 'serde / serde_json', 'crossbeam-channel', 'sha2', 'base64', 'image', 'lofty', 'yt-dlp', 'VB-Audio Virtual Cable', 'OBS Studio', 'Obs Music Manager OBS plugin', 'GPL-2.0-or-later', 'MIT', 'MPL-2.0', 'Unlicense', 'Donationware', 'GPL-2.0', 'MIT OR Apache-2.0', 'THIRD_PARTY_NOTICES.md')
        AnyNotText = @('Settings live in config/settings.json')
    },
    @{
        Scene = 'demo-settings-youtube'
        Keys = @('settings-tab-youtube', 'settings-open-help', 'settings-youtube', 'youtube-card', 'ytdlp-path', 'ytdlp-save', 'ytdlp-install-status', 'ytdlp-install')
        Absent = @('youtube-path-card', 'youtube-install-card')
        Visible = @('youtube-card', 'ytdlp-path', 'ytdlp-save', 'ytdlp-install-status', 'ytdlp-install')
        Fit1280 = @('youtube-card', 'ytdlp-install')
        MinHeight = @{ 'ytdlp-save' = 38; 'ytdlp-install' = 38 }
        AnyText = @('Not installed by the app yet', 'No path set')
        AnyNotText = @('https://github.com/yt-dlp/yt-dlp/releases', 'Unlicense', 'Why yt-dlp is needed', 'Only needed for YouTube tracks.')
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
        MinHeight = @{ 'ytdlp-install' = 38 }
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
            'The app changes OBS automatically only for source management',
            'Automatic management never installs the plugin.',
            'OBS plugin (direct), the default',
            'Nothing is installed automatically',
            'Remove source from all scenes',
            'Eleven built-in palettes',
            'Theme maker (create & edit)',
            'Automatic source management',
            'Excluded scenes',
            'Two-way sync with OBS',
            'Create JSON template',
            'Reset colours',
            'No songs — skipped',
            'pauses automatic placement',
            'non-blocking text contrast hints'
        )
        AnyNotText = @('OBS plugin (direct) (default)', 'Install / Upgrade plugin for OBS', 'VB-Cable stays the default', 'VB-Cable (default)', 'Keep VB-Cable as the default', 'VB-Cable is the default', 'OBS audio tracks', 'buffered/underrun/overflow stats')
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
                    $tree = Get-Content -Raw -Encoding UTF8 -LiteralPath $treePath | ConvertFrom-Json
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
                    if ($entry.ContainsKey('MinWidth')) {
                        foreach ($mk in $entry.MinWidth.Keys) {
                            if (-not $keyMap.ContainsKey($mk)) { $errors.Add("min-width check missing key '$mk'"); continue }
                            $rect = @($keyMap[$mk].rect)
                            if ($rect.Count -lt 4) { $errors.Add("key '$mk' has no rect"); continue }
                            $mw = [double]$rect[2]
                            $expectedMin = [double]$entry.MinWidth[$mk]
                            if ($mw -lt $expectedMin) { $errors.Add("key '$mk' width $mw < $expectedMin") }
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
