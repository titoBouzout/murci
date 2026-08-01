//! Shortcuts as data.
//!
//! Every chord the shell reacts to comes from JSON: a built-in default map
//! compiled into the binary, then the user's file layered on top. A binding is
//! `{ "keys": "ctrl+shift+p", "command": "show_panel", "args": { … } }`, and
//! commands resolve through [`Command`], the one place a name becomes an
//! `Action`. Nothing here mutates state — dispatch reads input and returns
//! intents like every other part of the render pass.
//!
//! Later bindings win, so a user file only needs the chords it disagrees with;
//! binding a chord to `"none"` unbinds it.
//!
//! Chord grammar: `mod+mod+trigger`, case-insensitive.
//!   modifiers  `ctrl` (= `cmd` on macOS), `alt`, `shift`
//!   triggers   any key name (`a`, `f5`, `escape`, `pageup`, `=`, `+`, `-`)
//!              or a wheel direction (`wheelup`, `wheeldown`, `wheelleft`,
//!              `wheelright`)

pub mod command;

use std::path::PathBuf;

use egui::{Key, Modifiers};
use serde::Deserialize;
use serde_json::Value;

pub use command::Command;

use crate::state::action::Action;
use crate::state::AppState;

/// The built-in map. Also what gets written out when the user first opens
/// their keymap, so the defaults are the documentation.
pub const DEFAULT_KEYMAP: &str = include_str!("../../assets/keymap.json");

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Trigger {
    Key(Key),
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
}

pub struct Binding {
    pub modifiers: Modifiers,
    pub trigger: Trigger,
    pub command: Command,
}

pub struct Keymap {
    bindings: Vec<Binding>,
    /// Skips the event scan entirely when nothing binds the wheel.
    has_wheel: bool,
    /// The user file, if one was read.
    pub source: Option<PathBuf>,
    /// Bindings that failed to parse, reported rather than silently dropped.
    pub errors: Vec<String>,
}

#[derive(Deserialize)]
struct RawBinding {
    keys: String,
    command: String,
    #[serde(default)]
    args: Value,
}

impl Default for Keymap {
    /// Built-ins only. A failure here is a bug in our own JSON, so it is
    /// carried as an error rather than a panic — an editor that starts with no
    /// shortcuts still beats one that does not start.
    fn default() -> Self {
        let mut keymap = Keymap {
            bindings: Vec::new(),
            has_wheel: false,
            source: None,
            errors: Vec::new(),
        };
        keymap.extend_from_json(DEFAULT_KEYMAP, "built-in keymap");
        keymap
    }
}

impl Keymap {
    /// Built-ins, then the user's file layered on top.
    pub fn load() -> Keymap {
        let mut keymap = Keymap::default();
        let Some(path) = config_path() else {
            return keymap;
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                keymap.extend_from_json(&text, &path.display().to_string());
                keymap.source = Some(path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => keymap
                .errors
                .push(format!("{}: {err}", path.display())),
        }
        keymap
    }

    fn extend_from_json(&mut self, text: &str, origin: &str) {
        let raw: Vec<RawBinding> = match serde_json::from_str(text) {
            Ok(raw) => raw,
            Err(err) => {
                self.errors.push(format!("{origin}: {err}"));
                return;
            }
        };
        for entry in raw {
            match parse_binding(&entry) {
                Ok(binding) => {
                    self.has_wheel |= !matches!(binding.trigger, Trigger::Key(_));
                    self.bindings.push(binding);
                }
                Err(err) => self
                    .errors
                    .push(format!("{origin}: `{}`: {err}", entry.keys)),
            }
        }
    }

    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// The chord to show next to a menu entry, if the command has one.
    pub fn shortcut_for(&self, command: &Command) -> Option<String> {
        self.bindings
            .iter()
            .rev()
            .find(|b| &b.command == command && matches!(b.trigger, Trigger::Key(_)))
            .map(|b| format_chord(b.modifiers, b.trigger))
    }

    /// Match this frame's input against the map. Matched input is consumed, so
    /// a bound chord never also reaches the widget under the pointer — which is
    /// why this runs before anything is rendered.
    pub fn dispatch(&self, state: &AppState, ctx: &egui::Context) -> Vec<Action> {
        let mut fired: Vec<&Command> = Vec::new();
        let mut scaled: Vec<Command> = Vec::new();
        // A focused text field owns bare keys; chorded ones still belong to us.
        let typing = ctx.egui_wants_keyboard_input();

        ctx.input_mut(|input| {
            for binding in self.bindings.iter().rev() {
                let Trigger::Key(key) = binding.trigger else {
                    continue;
                };
                if typing && binding.modifiers.is_none() {
                    continue;
                }
                // Key repeat can deliver the same chord more than once.
                while input.consume_key(binding.modifiers, key) {
                    fired.push(&binding.command);
                }
            }

            if !self.has_wheel {
                return;
            }
            let events = std::mem::take(&mut input.events);
            let mut kept = Vec::with_capacity(events.len());
            for event in events {
                if let egui::Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } = &event
                {
                    let matched = wheel_trigger(*delta).and_then(|trigger| {
                        self.bindings.iter().rev().find(|b| {
                            b.trigger == trigger && modifiers.matches_exact(b.modifiers)
                        })
                    });
                    if let Some(binding) = matched {
                        // A mouse sends one fat notch per turn; a trackpad
                        // sends a stream of small ones. Scale so both feel the
                        // same instead of the trackpad zooming off the scale.
                        scaled.push(binding.command.scaled(wheel_steps(*unit, *delta)));
                        continue;
                    }
                }
                kept.push(event);
            }
            input.events = kept;
        });

        let commands = fired.into_iter().cloned().chain(scaled);
        commands.filter_map(|c| c.to_action(state)).collect()
    }
}

/// How much of a "notch" one wheel event is worth.
fn wheel_steps(unit: egui::MouseWheelUnit, delta: egui::Vec2) -> f32 {
    let amount = delta.x.abs().max(delta.y.abs());
    match unit {
        egui::MouseWheelUnit::Line | egui::MouseWheelUnit::Page => amount.clamp(0.25, 3.0),
        // Pixels: a trackpad flick is dozens of these.
        egui::MouseWheelUnit::Point => (amount / 40.0).clamp(0.05, 1.0),
    }
}

fn wheel_trigger(delta: egui::Vec2) -> Option<Trigger> {
    // One notch at a time: the dominant axis decides.
    if delta.y.abs() >= delta.x.abs() {
        match delta.y {
            y if y > 0.0 => Some(Trigger::WheelUp),
            y if y < 0.0 => Some(Trigger::WheelDown),
            _ => None,
        }
    } else if delta.x > 0.0 {
        Some(Trigger::WheelRight)
    } else {
        Some(Trigger::WheelLeft)
    }
}

fn parse_binding(raw: &RawBinding) -> Result<Binding, String> {
    let (modifiers, trigger) = parse_chord(&raw.keys)?;
    let command = Command::parse(&raw.command.to_lowercase(), &raw.args)?;
    Ok(Binding {
        modifiers,
        trigger,
        command,
    })
}

/// `"ctrl+shift+p"` -> modifiers + trigger. `+` is both the separator and a
/// legal key, so `"ctrl++"` binds Ctrl and the plus key.
fn parse_chord(chord: &str) -> Result<(Modifiers, Trigger), String> {
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in chord.trim().to_lowercase().chars() {
        match ch {
            '+' if !current.is_empty() => parts.push(std::mem::take(&mut current)),
            '+' => current.push('+'),
            ' ' | '\t' => {}
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    let Some((trigger, mods)) = parts.split_last() else {
        return Err("empty chord".into());
    };

    let mut modifiers = Modifiers::NONE;
    for name in mods {
        match name.as_str() {
            // `command` maps to ctrl everywhere but macOS, where it is ⌘.
            "ctrl" | "control" | "cmd" | "command" | "mod" | "primary" => {
                modifiers = modifiers.plus(Modifiers::COMMAND)
            }
            "alt" | "option" => modifiers = modifiers.plus(Modifiers::ALT),
            "shift" => modifiers = modifiers.plus(Modifiers::SHIFT),
            other => return Err(format!("unknown modifier `{other}`")),
        }
    }
    Ok((modifiers, parse_trigger(trigger)?))
}

fn parse_trigger(name: &str) -> Result<Trigger, String> {
    match name {
        "wheelup" | "wheel_up" | "scrollup" | "scroll_up" => return Ok(Trigger::WheelUp),
        "wheeldown" | "wheel_down" | "scrolldown" | "scroll_down" => {
            return Ok(Trigger::WheelDown)
        }
        "wheelleft" | "wheel_left" => return Ok(Trigger::WheelLeft),
        "wheelright" | "wheel_right" => return Ok(Trigger::WheelRight),
        _ => {}
    }
    key_from_name(name)
        .map(Trigger::Key)
        .ok_or_else(|| format!("unknown key `{name}`"))
}

/// `Key::from_name` wants the canonical spelling (`PageUp`); keymaps are
/// written in lower case, so try the spellings a human would use.
fn key_from_name(name: &str) -> Option<Key> {
    let canonical = match name {
        "esc" | "escape" => "Escape",
        "enter" | "return" => "Enter",
        "tab" => "Tab",
        "space" => "Space",
        "backspace" => "Backspace",
        "delete" | "del" => "Delete",
        "insert" | "ins" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" | "page_up" | "pgup" => "PageUp",
        "pagedown" | "page_down" | "pgdn" => "PageDown",
        "up" | "arrowup" => "ArrowUp",
        "down" | "arrowdown" => "ArrowDown",
        "left" | "arrowleft" => "ArrowLeft",
        "right" | "arrowright" => "ArrowRight",
        "plus" => "+",
        "minus" => "-",
        "equals" | "equal" => "=",
        other => {
            return Key::from_name(other).or_else(|| Key::from_name(&other.to_uppercase()));
        }
    };
    Key::from_name(canonical)
}

fn format_chord(modifiers: Modifiers, trigger: Trigger) -> String {
    let mut out = String::new();
    if modifiers.command || modifiers.ctrl || modifiers.mac_cmd {
        out.push_str(if cfg!(target_os = "macos") { "⌘+" } else { "Ctrl+" });
    }
    if modifiers.alt {
        out.push_str("Alt+");
    }
    if modifiers.shift {
        out.push_str("Shift+");
    }
    match trigger {
        Trigger::Key(key) => out.push_str(key.symbol_or_name()),
        Trigger::WheelUp => out.push_str("Wheel Up"),
        Trigger::WheelDown => out.push_str("Wheel Down"),
        Trigger::WheelLeft => out.push_str("Wheel Left"),
        Trigger::WheelRight => out.push_str("Wheel Right"),
    }
    out
}

/// `$TEXTEDITOR_KEYMAP`, else the platform config directory.
pub fn config_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("TEXTEDITOR_KEYMAP") {
        return Some(PathBuf::from(path));
    }
    let dir = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    }?;
    Some(dir.join("text-editor").join("keymap.json"))
}

/// Create the user keymap from the defaults if it is not there yet, then hand
/// back the path to open. Runs off the UI thread: it touches the filesystem.
pub fn ensure_config_file() -> Result<PathBuf, String> {
    let path = config_path().ok_or("no config directory")?;
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, DEFAULT_KEYMAP).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_parse_cleanly() {
        let keymap = Keymap::default();
        assert!(keymap.errors.is_empty(), "{:?}", keymap.errors);
        assert!(keymap.has_wheel);
    }

    #[test]
    fn chords() {
        assert_eq!(
            parse_chord("ctrl+shift+p").unwrap(),
            (Modifiers::COMMAND.plus(Modifiers::SHIFT), Trigger::Key(Key::P))
        );
        assert_eq!(
            parse_chord("ctrl++").unwrap(),
            (Modifiers::COMMAND, Trigger::Key(Key::Plus))
        );
        assert_eq!(
            parse_chord("CTRL+WheelDown").unwrap(),
            (Modifiers::COMMAND, Trigger::WheelDown)
        );
        assert_eq!(
            parse_chord("f5").unwrap(),
            (Modifiers::NONE, Trigger::Key(Key::F5))
        );
        assert!(parse_chord("hyper+x").is_err());
        assert!(parse_chord("ctrl+nosuchkey").is_err());
    }

    #[test]
    fn later_bindings_win() {
        let mut keymap = Keymap::default();
        keymap.extend_from_json(
            r#"[{ "keys": "ctrl+b", "command": "quit" }]"#,
            "test",
        );
        assert!(keymap.errors.is_empty(), "{:?}", keymap.errors);
        let hit = keymap
            .bindings
            .iter()
            .rev()
            .find(|b| b.trigger == Trigger::Key(Key::B))
            .unwrap();
        assert_eq!(hit.command, Command::Quit);
    }

    /// Ctrl+wheel end to end: it zooms, and the event is eaten so the editor
    /// under the pointer does not also scroll.
    #[test]
    fn ctrl_wheel_zooms_and_is_consumed() {
        let keymap = Keymap::default();
        let state = AppState::default();
        let ctx = egui::Context::default();

        let wheel = |modifiers: Modifiers| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            modifiers,
        };
        let ctrl = Modifiers {
            ctrl: true,
            command: true,
            ..Modifiers::NONE
        };

        let mut input = egui::RawInput::default();
        input.events.push(wheel(ctrl));
        input.modifiers = ctrl;
        let mut actions = Vec::new();
        let mut leftover = 0;
        let _ = ctx.run_ui(input, |ui| {
            actions = keymap.dispatch(&state, ui.ctx());
            leftover = ui.ctx().input(|i| i.events.len());
        });
        assert!(matches!(actions.as_slice(), [Action::AdjustZoom(d)] if *d > 0.0));
        assert_eq!(leftover, 0, "the wheel event should have been consumed");

        // Unmodified scrolling is left alone for the editor to handle.
        let mut input = egui::RawInput::default();
        input.events.push(wheel(Modifiers::NONE));
        let mut actions = Vec::new();
        let mut leftover = 0;
        let _ = ctx.run_ui(input, |ui| {
            actions = keymap.dispatch(&state, ui.ctx());
            leftover = ui.ctx().input(|i| i.events.len());
        });
        assert!(actions.is_empty());
        assert_eq!(leftover, 1);
    }

    #[test]
    fn bad_command_is_reported_not_fatal() {
        let mut keymap = Keymap::default();
        let before = keymap.bindings.len();
        keymap.extend_from_json(r#"[{ "keys": "ctrl+j", "command": "nope" }]"#, "test");
        assert_eq!(keymap.bindings.len(), before);
        assert_eq!(keymap.errors.len(), 1);
    }
}
