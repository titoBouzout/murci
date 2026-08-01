//! Shortcuts as data.
//!
//! Every chord the shell reacts to comes from JSON: built-in default maps
//! compiled into the binary, then the user folder's files layered on top. Keys
//! live in `keymap.json` and wheel chords in `mousemap.json` — two files
//! because they are two devices, one map because a chord is a chord. A binding
//! is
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
use crate::user;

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
    /// User files that were actually read, in the order they were layered.
    pub sources: Vec<PathBuf>,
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
            sources: Vec::new(),
            errors: Vec::new(),
        };
        keymap.extend_from_json(user::DEFAULT_KEYMAP, "built-in keymap");
        keymap.extend_from_json(user::DEFAULT_MOUSEMAP, "built-in mousemap");
        keymap
    }
}

impl Keymap {
    /// Built-ins, then the user folder's files layered on top. Two small reads
    /// of files the user wrote by hand; neither is proportional to anything.
    pub fn load() -> Keymap {
        let mut keymap = Keymap::default();
        for path in [user::keymap_path(), user::mousemap_path()]
            .into_iter()
            .flatten()
        {
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    keymap.extend_from_json(&text, &path.display().to_string());
                    keymap.sources.push(path);
                }
                // Not having a user file is the normal case, not an error.
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => keymap.errors.push(format!("{}: {err}", path.display())),
            }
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

    /// Match this frame's input against the map. Matched input is consumed, so
    /// a bound chord never also reaches the widget under the pointer — which is
    /// why this runs before anything is rendered.
    pub fn dispatch(&self, state: &AppState, ctx: &egui::Context) -> Vec<Action> {
        let mut fired: Vec<&Command> = Vec::new();
        let mut scaled: Vec<Command> = Vec::new();
        // Set when a fired chord is one the platform also spells as a character.
        let mut also_text = false;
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
                    also_text |= binding.modifiers.alt;
                    fired.push(&binding.command);
                }
            }

            // Alt+letter arrives as a `Text` event as well as a key press —
            // the backend drops those only for ctrl/cmd. Consuming the chord
            // is not enough: without this, Alt+W toggles word wrap *and* types
            // a `w` into the document.
            if also_text {
                input.events.retain(|e| !matches!(e, egui::Event::Text(_)));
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

    /// Alt+W must toggle word wrap without also typing a `w`: the backend
    /// hands us both a key press and the character it produces.
    #[test]
    fn an_alt_chord_eats_the_character_it_also_produces() {
        let keymap = Keymap::default();
        let state = AppState::default();
        let ctx = egui::Context::default();

        let alt = Modifiers {
            alt: true,
            ..Modifiers::NONE
        };
        let mut input = egui::RawInput::default();
        input.modifiers = alt;
        input.events.push(egui::Event::Key {
            key: Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: alt,
        });
        input.events.push(egui::Event::Text("w".into()));

        let mut actions = Vec::new();
        let mut leftover = Vec::new();
        let _ = ctx.run_ui(input, |ui| {
            actions = keymap.dispatch(&state, ui.ctx());
            leftover = ui.ctx().input(|i| i.events.clone());
        });
        assert!(matches!(actions.as_slice(), [Action::ToggleWordWrap]));
        assert!(
            !leftover
                .iter()
                .any(|e| matches!(e, egui::Event::Text(_))),
            "{leftover:?}"
        );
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
