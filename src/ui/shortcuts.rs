//! Keyboard shortcut bindings: canonical chord text, key-event matching, display, recording
//! and runtime registration of the global Play/Pause shortcut.
//!
//! Bindings are stored as canonical lowercase chords (`ctrl+alt+p`, `space`, `backquote`).
//! Recording validates conflicts against the enabled actions through
//! `ShortcutSettings::enabled_conflict`; the OS-level global shortcut is re-registered only
//! when the desired chord (or enabled state) changes.

use rune::{Key, KeyEvent, ShortcutError, Tx};

use super::{toast, toast_error, AppState};
use crate::api::{canonical_shortcut_binding, Command, ShortcutAction, ShortcutSettings};

/// A parsed shortcut chord: canonical key token plus held modifiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ParsedBinding {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    pub key: String,
}

impl ParsedBinding {
    /// Canonical storage/registration string: `ctrl+alt+shift+super+key` (lowercase).
    fn canonical(&self) -> String {
        let mut out = String::new();
        for (on, name) in [
            (self.ctrl, "ctrl"),
            (self.alt, "alt"),
            (self.shift, "shift"),
            (self.super_key, "super"),
        ] {
            if on {
                out.push_str(name);
                out.push('+');
            }
        }
        out.push_str(&self.key);
        out
    }

    fn has_command_modifier(&self) -> bool {
        self.ctrl || self.alt || self.super_key
    }

    /// Function keys and Print Screen may be bound globally without a modifier (Rune rule).
    fn is_standalone_global_key(&self) -> bool {
        self.key == "printscreen"
            || self
                .key
                .strip_prefix('f')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    }
}

/// Parses a binding string (any accepted alias) into a [`ParsedBinding`]. `None` if empty or
/// invalid. The alias/canonicalization rules live in [`canonical_shortcut_binding`].
pub(super) fn parse_binding(raw: &str) -> Option<ParsedBinding> {
    let canonical = canonical_shortcut_binding(raw)?;
    let mut parsed = ParsedBinding {
        ctrl: false,
        alt: false,
        shift: false,
        super_key: false,
        key: String::new(),
    };
    for part in canonical.split('+') {
        match part {
            "ctrl" => parsed.ctrl = true,
            "alt" => parsed.alt = true,
            "shift" => parsed.shift = true,
            "super" => parsed.super_key = true,
            key => parsed.key = key.to_string(),
        }
    }
    if parsed.key.is_empty() {
        return None;
    }
    Some(parsed)
}

/// Canonical storage form of `raw`, or `None` if it is empty/invalid.
pub(super) fn canonical_binding(raw: &str) -> Option<String> {
    canonical_shortcut_binding(raw)
}

/// Canonical key token plus whether the typed character itself implies Shift.
fn char_key(c: char) -> Option<(String, bool)> {
    let lower = c.to_ascii_lowercase();
    if lower.is_ascii_lowercase() {
        return Some((lower.to_string(), c.is_ascii_uppercase()));
    }
    if lower.is_ascii_digit() {
        return Some((lower.to_string(), false));
    }
    let (key, shift) = match c {
        ' ' => ("space", false),
        '`' => ("backquote", false),
        '~' => ("backquote", true),
        ',' => ("comma", false),
        '<' => ("comma", true),
        '.' => ("period", false),
        '>' => ("period", true),
        '/' => ("slash", false),
        '?' => ("slash", true),
        '-' => ("minus", false),
        '_' => ("minus", true),
        '=' => ("equal", false),
        '+' => ("equal", true),
        ';' => ("semicolon", false),
        ':' => ("semicolon", true),
        '\'' => ("quote", false),
        '"' => ("quote", true),
        '[' => ("bracketleft", false),
        '{' => ("bracketleft", true),
        ']' => ("bracketright", false),
        '}' => ("bracketright", true),
        '\\' => ("backslash", false),
        '|' => ("backslash", true),
        '!' => ("1", true),
        '@' => ("2", true),
        '#' => ("3", true),
        '$' => ("4", true),
        '%' => ("5", true),
        '^' => ("6", true),
        '&' => ("7", true),
        '*' => ("8", true),
        '(' => ("9", true),
        ')' => ("0", true),
        _ => return None,
    };
    Some((key.to_string(), shift))
}

/// Canonical chord for a key event, or `None` for modifier-only keys, media keys and keys that
/// cannot be bound. A shifted symbol such as `~` (Shift+`) always carries `shift+`.
pub(super) fn key_event_binding(ev: &KeyEvent) -> Option<String> {
    let ctrl = ev.mods.ctrl || ev.mods.cmd;
    let alt = ev.mods.alt;
    let sup = ev.mods.logo;
    let (key, implied_shift) = match &ev.key {
        Key::Command(c) => char_key(*c)?,
        Key::Text(t) => {
            let mut chars = t.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            char_key(c)?
        }
        Key::Function(n) if (1..=24).contains(n) => (format!("f{n}"), false),
        Key::Enter => ("enter".into(), false),
        Key::Backspace => ("backspace".into(), false),
        Key::Delete => ("delete".into(), false),
        Key::Left => ("left".into(), false),
        Key::Right => ("right".into(), false),
        Key::Up => ("up".into(), false),
        Key::Down => ("down".into(), false),
        Key::Home => ("home".into(), false),
        Key::End => ("end".into(), false),
        Key::PageUp => ("pageup".into(), false),
        Key::PageDown => ("pagedown".into(), false),
        Key::Insert => ("insert".into(), false),
        Key::Tab => ("tab".into(), false),
        Key::Escape => ("escape".into(), false),
        Key::PrintScreen => ("printscreen".into(), false),
        _ => return None,
    };
    let shift = ev.mods.shift || implied_shift;
    Some(
        ParsedBinding {
            ctrl,
            alt,
            shift,
            super_key: sup,
            key,
        }
        .canonical(),
    )
}

/// True when `ev` is exactly the chord in `binding` (modifiers must match).
pub(super) fn binding_matches(ev: &KeyEvent, binding: &str) -> bool {
    if binding.trim().is_empty() {
        return false;
    }
    match (key_event_binding(ev), canonical_binding(binding)) {
        (Some(ev_b), Some(want)) => ev_b == want,
        _ => false,
    }
}

/// App shortcuts whose binding still fires while a text field is focused: chords carrying
/// Ctrl/Alt/Super, plus standalone non-text keys (F1–F24, Print Screen) that cannot type.
/// Plain typing keys (Space, letters, backquote, ...) stay blocked while editing.
pub(super) fn binding_allowed_while_editing(raw: &str) -> bool {
    parse_binding(raw).is_some_and(|b| b.has_command_modifier() || b.is_standalone_global_key())
}

fn display_key(key: &str) -> String {
    match key {
        "space" => "Space".into(),
        "backquote" => "~".into(),
        "comma" => ",".into(),
        "period" => ".".into(),
        "slash" => "/".into(),
        "minus" => "-".into(),
        "equal" => "=".into(),
        "semicolon" => ";".into(),
        "quote" => "'".into(),
        "bracketleft" => "[".into(),
        "bracketright" => "]".into(),
        "backslash" => "\\".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PgUp".into(),
        "pagedown" => "PgDn".into(),
        "insert" => "Ins".into(),
        "delete" => "Del".into(),
        "backspace" => "Backspace".into(),
        "enter" => "Enter".into(),
        "tab" => "Tab".into(),
        "escape" => "Esc".into(),
        "printscreen" => "PrtSc".into(),
        other => other.to_ascii_uppercase(),
    }
}

/// Human-readable keycap text for a binding (`backquote` shows as `~`, so the fullscreen
/// default reads `~`). Returns `""` for an empty binding; invalid text is shown as written.
pub(crate) fn display_binding(raw: &str) -> String {
    let Some(b) = parse_binding(raw) else {
        return raw.trim().to_string();
    };
    let mut parts: Vec<String> = Vec::new();
    if b.ctrl {
        parts.push("Ctrl".into());
    }
    if b.alt {
        parts.push("Alt".into());
    }
    if b.shift {
        parts.push("Shift".into());
    }
    if b.super_key {
        parts.push("Win".into());
    }
    parts.push(display_key(&b.key));
    parts.join("+")
}

/// Display text for `action` from the current settings (`""` when unbound).
pub(crate) fn shortcut_display(s: &AppState, action: ShortcutAction) -> String {
    display_binding(s.settings().shortcuts.binding(action))
}

fn is_global_shortcut_error(msg: &str) -> bool {
    msg.starts_with("Global shortcut \"")
}

/// Keeps the OS-level global Play/Pause registration in sync with `settings.shortcuts`.
/// Called every poll; no-ops when the desired chord (or disabled state) has not changed.
/// Returns true when visible state (the shortcut error or a toast) changed.
pub(super) fn sync_global_shortcut(s: &mut AppState, tx: &mut Tx) -> bool {
    if s.is_headless {
        return false;
    }
    let shortcuts = s.settings().shortcuts.clone();
    let raw = shortcuts.global_play_pause.trim().to_ascii_lowercase();
    let desired = if shortcuts.global_play_pause_enabled && !raw.is_empty() {
        Some(canonical_binding(&raw).unwrap_or(raw))
    } else {
        None
    };
    if s.registered_global_binding == desired {
        return false;
    }
    let mut changed = false;
    // Always release the previous registration first: the same chord cannot be registered twice,
    // and a different chord must not stay active beside the new one.
    if let Some(id) = s.global_shortcut_id.take() {
        let _ = s.app.unregister_shortcut(id);
    }
    s.registered_global_binding = desired.clone();

    let Some(binding) = desired else {
        if s.shortcut_error
            .as_deref()
            .is_some_and(is_global_shortcut_error)
        {
            s.shortcut_error = None;
            changed = true;
        }
        s.last_shortcut_error_toast = None;
        return changed;
    };

    let shortcut: rune::Shortcut = match binding.parse() {
        Ok(sc) => sc,
        Err(e) => {
            let msg = format!(
                "Global shortcut \"{}\" is not valid: {e}",
                display_binding(&binding)
            );
            s.shortcut_error = Some(msg.clone());
            if s.last_shortcut_error_toast.as_deref() != Some(msg.as_str()) {
                s.last_shortcut_error_toast = Some(msg.clone());
                toast_error(s, tx, msg);
            }
            return true;
        }
    };
    let owner_check = shortcut.clone();
    let result = s
        .app
        .register_shortcut(shortcut, |s: &mut AppState, tx: &mut Tx| {
            global_play_pause(s, tx)
        });
    match result {
        Ok(id) => {
            s.global_shortcut_id = Some(id);
            if s.shortcut_error
                .as_deref()
                .is_some_and(is_global_shortcut_error)
            {
                s.shortcut_error = None;
                changed = true;
            }
            s.last_shortcut_error_toast = None;
        }
        Err(e) => {
            let detail = match &e {
                ShortcutError::Conflict => match s.app.shortcut_owner(&owner_check) {
                    Some(owner) => format!("{e} (already in use by {owner})"),
                    None => format!("{e} (already in use by another app?)"),
                },
                _ => e.to_string(),
            };
            let msg = format!(
                "Global shortcut \"{}\" could not be registered: {detail}",
                display_binding(&binding)
            );
            s.shortcut_error = Some(msg.clone());
            if s.last_shortcut_error_toast.as_deref() != Some(msg.as_str()) {
                s.last_shortcut_error_toast = Some(msg.clone());
                toast_error(s, tx, msg);
            }
            changed = true;
        }
    }
    changed
}

/// While recording a shortcut, translates the key event into a binding, validates it and
/// saves it. Swallows every key so nothing else fires during recording.
pub(super) fn capture_shortcut(
    s: &mut AppState,
    ev: &KeyEvent,
    tx: &mut Tx,
    action: ShortcutAction,
) -> bool {
    match &ev.key {
        Key::Modifier { .. } | Key::Media(_) => return true,
        Key::Escape => {
            s.recording_shortcut = None;
            s.shortcut_error = None;
            return true;
        }
        _ => {}
    }
    let Some(canon) = key_event_binding(ev) else {
        s.shortcut_error = Some(
            "That key can't be used as a shortcut. Try a letter, digit, function key, Space, arrow or punctuation with optional Ctrl/Alt/Shift."
                .into(),
        );
        return true;
    };
    let Some(parsed) = parse_binding(&canon) else {
        s.shortcut_error = Some("That key can't be used as a shortcut.".into());
        return true;
    };
    if parsed.key == "escape" {
        s.shortcut_error = Some(
            "Escape is reserved for closing dialogs, clearing selection and going back. Press another combination or Esc to cancel."
                .into(),
        );
        return true;
    }
    if action == ShortcutAction::GlobalPlayPause
        && !parsed.has_command_modifier()
        && !parsed.is_standalone_global_key()
    {
        s.shortcut_error =
            Some("Global shortcuts need Ctrl, Alt or Win/Super (F-keys can be used alone).".into());
        return true;
    }
    if let Err(e) = canon.parse::<rune::Shortcut>() {
        s.shortcut_error = Some(format!(
            "That key combination can't be used as a shortcut: {e}"
        ));
        return true;
    }
    // Conflicts with any other enabled action (a disabled global shortcut does not conflict).
    let shortcuts: ShortcutSettings = s.settings().shortcuts.clone();
    if let Some(other) = shortcuts.enabled_conflict(action, &canon) {
        let shown = display_binding(&canon);
        s.shortcut_error = Some(format!(
            "\"{shown}\" is already used by {}. Press another combination or Esc to cancel.",
            other.label()
        ));
        return true;
    }
    let shown = display_binding(&canon);
    s.update_settings(move |st| {
        *st.shortcuts.binding_mut(action) = canon;
    });
    s.recording_shortcut = None;
    s.shortcut_error = None;
    s.last_shortcut_error_toast = None;
    toast(s, tx, format!("{} set to {shown}", action.label()));
    true
}

/// Global Play/Pause shortcut handler (registered dynamically by [`sync_global_shortcut`]).
fn global_play_pause(s: &mut AppState, _tx: &mut Tx) {
    s.app.wake();
    s.send(Command::TogglePause);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ShortcutSettings;
    use rune::{Key, KeyEvent, MediaKey, Mods};

    fn key_ev(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent { key, mods }
    }

    #[test]
    fn shortcut_bindings_canonicalize_aliases_and_reject_garbage() {
        assert_eq!(
            canonical_binding("Control+Shift+A").as_deref(),
            Some("ctrl+shift+a")
        );
        assert_eq!(
            canonical_binding("Alt+Ctrl+P").as_deref(),
            Some("ctrl+alt+p")
        );
        assert_eq!(
            canonical_binding("Win+Space").as_deref(),
            Some("super+space")
        );
        assert_eq!(canonical_binding("Ctrl+, ").as_deref(), Some("ctrl+comma"));
        assert_eq!(canonical_binding("ctrl+.").as_deref(), Some("ctrl+period"));
        assert_eq!(canonical_binding("backquOTE").as_deref(), Some("backquote"));
        assert_eq!(canonical_binding("f12").as_deref(), Some("f12"));
        assert_eq!(canonical_binding(""), None);
        assert_eq!(canonical_binding("   "), None);
        assert_eq!(canonical_binding("ctrl+ctrl+a"), None);
        assert_eq!(canonical_binding("ctrl+a+b"), None);
        assert_eq!(canonical_binding("f25"), None);
        assert_eq!(canonical_binding("f01"), None);
        assert_eq!(canonical_binding("ctrl+unknown"), None);

        let standalone = parse_binding("f5").unwrap();
        assert!(standalone.is_standalone_global_key());
        assert!(!standalone.has_command_modifier());
        assert!(parse_binding("printscreen")
            .unwrap()
            .is_standalone_global_key());
        assert!(!parse_binding("space").unwrap().is_standalone_global_key());
        assert!(!parse_binding("ctrl+space")
            .unwrap()
            .is_standalone_global_key());
        assert!(parse_binding("ctrl+space").unwrap().has_command_modifier());
    }

    #[test]
    fn binding_allowed_while_editing_permits_commands_and_function_keys_only() {
        assert!(binding_allowed_while_editing("f1"));
        assert!(binding_allowed_while_editing("F2"));
        assert!(binding_allowed_while_editing("f24"));
        assert!(binding_allowed_while_editing("printscreen"));
        assert!(binding_allowed_while_editing("ctrl+alt+p"));
        assert!(binding_allowed_while_editing("alt+backquote"));
        assert!(binding_allowed_while_editing("super+space"));
        // Plain typing keys stay blocked while a text field is focused.
        assert!(!binding_allowed_while_editing("space"));
        assert!(!binding_allowed_while_editing("backquote"));
        assert!(!binding_allowed_while_editing("a"));
        assert!(!binding_allowed_while_editing("shift+a"));
        assert!(!binding_allowed_while_editing("delete"));
        assert!(!binding_allowed_while_editing(""));
        assert!(!binding_allowed_while_editing("not a binding"));
    }

    #[test]
    fn shortcut_display_and_defaults_are_valid() {
        assert_eq!(display_binding("backquote"), "~");
        assert_eq!(display_binding("ctrl+comma"), "Ctrl+,");
        assert_eq!(display_binding("ctrl+alt+p"), "Ctrl+Alt+P");
        assert_eq!(display_binding("f1"), "F1");
        assert_eq!(display_binding("f2"), "F2");
        assert_eq!(display_binding("ctrl+right"), "Ctrl+Right");
        assert_eq!(display_binding("shift+backquote"), "Shift+~");
        assert_eq!(display_binding(""), "");

        let defaults = ShortcutSettings::default();
        assert_eq!(display_binding(&defaults.fullscreen), "~");
        assert_eq!(display_binding(&defaults.help), "F1");
        assert_eq!(display_binding(&defaults.shortcuts), "F2");
        assert_eq!(defaults.shortcuts, "f2");
        for action in ShortcutAction::ALL {
            let raw = defaults.binding(action);
            let canon = canonical_binding(raw).unwrap_or_else(|| panic!("{action:?}: {raw}"));
            assert_eq!(canon, raw, "{action:?} default is already canonical");
            assert!(
                canon.parse::<rune::Shortcut>().is_ok(),
                "{action:?} default parses as a Rune accelerator: {canon}"
            );
        }
    }

    #[test]
    fn shortcut_event_matching_handles_modifiers_and_shifted_backquote() {
        let space = key_ev(Key::Text(" ".into()), Mods::NONE);
        assert_eq!(key_event_binding(&space).as_deref(), Some("space"));
        assert!(binding_matches(&space, "space"));

        // Unmodified backtick triggers the default fullscreen binding.
        let backtick = key_ev(Key::Text("`".into()), Mods::NONE);
        assert_eq!(key_event_binding(&backtick).as_deref(), Some("backquote"));
        assert!(binding_matches(&backtick, "backquote"));

        // Shift+` (typed "~") must NOT trigger the unshifted backquote default.
        let tilde = key_ev(Key::Text("~".into()), Mods::SHIFT);
        assert_eq!(
            key_event_binding(&tilde).as_deref(),
            Some("shift+backquote")
        );
        assert!(!binding_matches(&tilde, "backquote"));
        assert!(binding_matches(&tilde, "shift+backquote"));

        // Ctrl+, arrives as Key::Command(',') with ctrl+cmd on Windows.
        let ctrl_comma = key_ev(
            Key::Command(','),
            Mods {
                ctrl: true,
                cmd: true,
                ..Mods::NONE
            },
        );
        assert_eq!(
            key_event_binding(&ctrl_comma).as_deref(),
            Some("ctrl+comma")
        );
        assert!(binding_matches(&ctrl_comma, "ctrl+comma"));

        let ctrl_alt_p = key_ev(
            Key::Text("p".into()),
            Mods {
                ctrl: true,
                cmd: true,
                alt: true,
                ..Mods::NONE
            },
        );
        assert_eq!(
            key_event_binding(&ctrl_alt_p).as_deref(),
            Some("ctrl+alt+p")
        );
        let ctrl_alt_p_cmd = key_ev(
            Key::Command('p'),
            Mods {
                ctrl: true,
                cmd: true,
                alt: true,
                ..Mods::NONE
            },
        );
        assert!(binding_matches(&ctrl_alt_p_cmd, "ctrl+alt+p"));

        let f1 = key_ev(Key::Function(1), Mods::NONE);
        assert_eq!(key_event_binding(&f1).as_deref(), Some("f1"));
        assert!(binding_matches(&f1, "f1"));

        let ctrl_right = key_ev(Key::Right, Mods::CTRL);
        assert_eq!(
            key_event_binding(&ctrl_right).as_deref(),
            Some("ctrl+right")
        );

        // Modifier-only and media events cannot be recorded as a chord.
        let modifier = key_ev(
            Key::Modifier {
                modifier: rune::Modifier::ShiftLeft,
                pressed: true,
            },
            Mods::SHIFT,
        );
        assert_eq!(key_event_binding(&modifier), None);
        let media = key_ev(Key::Media(MediaKey::PlayPause), Mods::NONE);
        assert_eq!(key_event_binding(&media), None);

        // Exact modifier matching: extra modifiers do not match.
        let shift_space = key_ev(Key::Text(" ".into()), Mods::SHIFT);
        assert!(!binding_matches(&shift_space, "space"));
        assert!(binding_matches(&shift_space, "shift+space"));
    }

    #[test]
    fn enabled_conflict_ignores_own_action_and_disabled_bindings() {
        let mut sc = ShortcutSettings::default();
        // PlayPause vs the enabled global Ctrl+Alt+P.
        assert_eq!(
            sc.enabled_conflict(ShortcutAction::PlayPause, "ctrl+alt+p"),
            Some(ShortcutAction::GlobalPlayPause)
        );
        // A disabled global binding never conflicts.
        sc.global_play_pause_enabled = false;
        assert_eq!(
            sc.enabled_conflict(ShortcutAction::PlayPause, "ctrl+alt+p"),
            None
        );
        // Re-enabling the global shortcut against a locally bound same chord conflicts.
        sc.play_pause = "ctrl+alt+p".into();
        assert_eq!(
            sc.enabled_conflict(ShortcutAction::GlobalPlayPause, "ctrl+alt+p"),
            Some(ShortcutAction::PlayPause)
        );
        // An action never conflicts with its own current binding.
        assert_eq!(
            sc.enabled_conflict(ShortcutAction::PlayPause, "ctrl+alt+p"),
            None
        );
    }

    #[test]
    fn enabled_conflict_rejects_aliased_chords_end_to_end() {
        // Even an unnormalized stored alias still conflicts with canonical or alias text.
        let mut sc = ShortcutSettings {
            play_pause: " control + option + p ".into(),
            ..ShortcutSettings::default()
        };
        assert_eq!(
            sc.enabled_conflict(ShortcutAction::GlobalPlayPause, "alt+ctrl+p"),
            Some(ShortcutAction::PlayPause)
        );
        assert_eq!(
            sc.enabled_conflict(ShortcutAction::GlobalPlayPause, "CTRL + ALT + P"),
            Some(ShortcutAction::PlayPause)
        );
        // With global disabled, PlayPause self-exclusion holds through aliases too.
        sc.global_play_pause_enabled = false;
        assert_eq!(
            sc.enabled_conflict(ShortcutAction::PlayPause, "control+option+p"),
            None
        );
        // GlobalPlayPause still sees the enabled PlayPause chord while disabled.
        assert_eq!(
            sc.enabled_conflict(ShortcutAction::GlobalPlayPause, "alt+ctrl+p"),
            Some(ShortcutAction::PlayPause)
        );
        // Canonical stored binding conflicts with aliased candidate (Global Enabled switch).
        sc.play_pause = "ctrl+alt+p".into();
        assert_eq!(
            sc.enabled_conflict(ShortcutAction::GlobalPlayPause, "option+control+p"),
            Some(ShortcutAction::PlayPause)
        );
        assert_eq!(
            sc.enabled_conflict(ShortcutAction::PlayPause, "alt+ctrl+p"),
            None
        );
        // Invalid/duplicate-modifier candidate text never conflicts with a valid chord.
        assert_eq!(
            sc.enabled_conflict(ShortcutAction::GlobalPlayPause, "ctrl+alt+alt+p"),
            None
        );
    }
}
