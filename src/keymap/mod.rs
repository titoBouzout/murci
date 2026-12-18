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
//! The sidebar has a second pair of its own — `keymap-tree.json` and
//! `mousemap-tree.json`, [`Keymap::tree`] — dispatched over this one and only
//! while the file tree has the keyboard, so the same chord can be a row there
//! and a line in the editor. Layering is the keyboard's alone: a matched key is
//! consumed and the map underneath never sees it, while the wheel and the side
//! buttons are read from state that consuming cannot express, so those are
//! refused in that map rather than fired twice. And it is dispatched with
//! `Target::Selection`, which is how `delete` there means the rows that are
//! picked while the same name in `keymap.json` still means the file in front of
//! you.
//!
//! Chord grammar: `mod+mod+trigger`, case-insensitive.
//!   modifiers  `ctrl` (= `cmd` on macOS), `alt`, `shift`
//!   triggers   any key name (`a`, `f5`, `escape`, `pageup`, `=`, `+`, `-`),
//!              a wheel direction (`wheelup`, `wheeldown`, `wheelleft`,
//!              `wheelright`), or a click (`click`, `doubleclick`,
//!              `tripleclick`, `middleclick`, `rightclick`)
//!
//! Clicks are the one trigger dispatch cannot resolve on its own: where a click
//! landed is a character index, and only the widget that laid the text out
//! knows which. So the editor asks [`Keymap::click`] what a chord is bound to
//! and resolves that command against a `Target::Char`. The binding still lives
//! in `mousemap.json` like every other chord — nothing about the click is
//! decided in Rust.

pub mod command;

use std::path::PathBuf;

use egui::{Key, Modifiers};
use serde::Deserialize;
use serde_json::Value;

pub use command::Command;

use crate::state::action::Action;
use crate::state::AppState;
use crate::user;

/// Which mouse button a click chord is about. Named rather than reusing
/// egui's, so a keymap reads in the words the user typed.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Button {
    Left,
    Middle,
    Right,
    /// The side buttons, which a mouse that has them sends as extra buttons.
    /// Unlike the other three these need no target — nothing about "go back"
    /// depends on what is under the pointer — so dispatch resolves them itself
    /// wherever the pointer happens to be, rather than leaving it to the widget
    /// that was hit.
    Back,
    Forward,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Trigger {
    Key(Key),
    WheelUp,
    WheelDown,
    WheelLeft,
    WheelRight,
    /// `count` is 1 for a click, 2 for a double, 3 for a triple.
    Click { button: Button, count: u8 },
}

#[derive(Clone)]
pub struct Binding {
    pub modifiers: Modifiers,
    pub trigger: Trigger,
    pub command: Command,
}

#[derive(Clone)]
pub struct Keymap {
    bindings: Vec<Binding>,
    /// Skips the event scan entirely when nothing binds the wheel.
    has_wheel: bool,
    /// A map about *rows*: the sidebar's. It is dispatched over the top of the
    /// other one, and only the keyboard can be layered that way — a key that
    /// matches is consumed, so the map underneath never sees it, while a wheel
    /// notch and a side button are read from state that consuming cannot
    /// express. Bound in both maps they would fire twice. So they are not
    /// bindable here at all: the chord is rejected when the map is read, with
    /// the error saying where it belongs, and dispatch skips both scans.
    rows_only: bool,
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
    /// Parsed once and copied: every load layers over it, and the JSON is the
    /// binary's, so it cannot have changed since.
    fn default() -> Self {
        static BUILT: std::sync::OnceLock<Keymap> = std::sync::OnceLock::new();
        BUILT
            .get_or_init(|| {
                Keymap::built(&[
                    (user::DEFAULT_KEYMAP, "built-in keymap"),
                    (user::DEFAULT_MOUSEMAP, "built-in mousemap"),
                ])
            })
            .clone()
    }
}

impl Keymap {
    fn extend_all(&mut self, defaults: &[(&str, &str)]) {
        for (text, origin) in defaults {
            self.extend_from_json(text, origin);
        }
    }

    fn built(defaults: &[(&str, &str)]) -> Keymap {
        let mut keymap = Keymap {
            bindings: Vec::new(),
            has_wheel: false,
            rows_only: false,
            sources: Vec::new(),
            errors: Vec::new(),
        };
        keymap.extend_all(defaults);
        keymap
    }

    /// The sidebar's map: what a chord means while the file tree has the
    /// keyboard. Its own map rather than a corner of the other one, because
    /// the same chord means something else in each — it is dispatched first
    /// and only when the tree has the keyboard, so what it does not claim
    /// falls through to `keymap.json` and to the editor.
    pub fn tree() -> Keymap {
        static BUILT: std::sync::OnceLock<Keymap> = std::sync::OnceLock::new();
        BUILT
            .get_or_init(|| {
                let mut keymap = Keymap::built(&[]);
                keymap.rows_only = true;
                keymap.extend_all(&[
                    (user::DEFAULT_KEYMAP_TREE, "built-in tree keymap"),
                    (user::DEFAULT_MOUSEMAP_TREE, "built-in tree mousemap"),
                ]);
                keymap
            })
            .clone()
    }

    /// Built-ins, then the user folder's files layered on top. Two small reads
    /// of files the user wrote by hand; neither is proportional to anything.
    pub fn load() -> Keymap {
        Keymap::default().layer([user::keymap_path(), user::mousemap_path()])
    }

    /// The same for the sidebar's pair.
    pub fn load_tree() -> Keymap {
        Keymap::tree().layer([user::keymap_tree_path(), user::mousemap_tree_path()])
    }

    fn layer(mut self, paths: [Option<PathBuf>; 2]) -> Keymap {
        let keymap = &mut self;
        for path in paths.into_iter().flatten() {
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
        self
    }

    fn extend_from_json(&mut self, text: &str, origin: &str) {
        let raw: Vec<RawBinding> = match crate::user::jsonc::from_str(text) {
            Ok(raw) => raw,
            Err(err) => {
                self.errors.push(format!("{origin}: {err}"));
                return;
            }
        };
        for entry in raw {
            match parse_binding(&entry) {
                // A map about rows cannot claim the two triggers that are not
                // read from consumable events, or a chord bound in both maps
                // would fire in both. Rejected where it was written, so the
                // status line says so rather than the wheel quietly doing two
                // things at once.
                Ok(binding)
                    if self.rows_only
                        && !matches!(binding.trigger, Trigger::Key(_) | Trigger::Click { .. }) =>
                {
                    self.errors.push(format!(
                        "{origin}: `{}`: the sidebar's map is about rows — bind the wheel in mousemap.json",
                        entry.keys
                    ));
                }
                Ok(binding)
                    if self.rows_only
                        && matches!(
                            binding.trigger,
                            Trigger::Click { button: Button::Back | Button::Forward, .. }
                        ) =>
                {
                    self.errors.push(format!(
                        "{origin}: `{}`: the sidebar's map is about rows — bind the side buttons in mousemap.json",
                        entry.keys
                    ));
                }
                Ok(binding) => {
                    self.has_wheel |= matches!(
                        binding.trigger,
                        Trigger::WheelUp
                            | Trigger::WheelDown
                            | Trigger::WheelLeft
                            | Trigger::WheelRight
                    );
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

    /// What a click chord is bound to, or `None` when nothing claims it. Later
    /// bindings win, exactly as they do for keys.
    pub fn click(&self, modifiers: Modifiers, button: Button, count: u8) -> Option<&Command> {
        let trigger = Trigger::Click { button, count };
        self.bindings
            .iter()
            .rev()
            .find(|b| b.trigger == trigger && modifiers.matches_exact(b.modifiers))
            .map(|b| &b.command)
    }

    /// Match this frame's input against the map. Matched input is consumed, so
    /// a bound chord never also reaches the widget under the pointer — which is
    /// why this runs before anything is rendered.
    pub fn dispatch(&self, state: &AppState, ctx: &egui::Context) -> Vec<Action> {
        self.dispatch_for(state, ctx, &command::Target::None)
    }

    /// The same, saying what a chord in *this* map is about when it does not
    /// name something itself. A key press points at nothing, so a command
    /// resolved from one falls back to what is active — and which "what is
    /// active" it means is the map's, not the command's: the sidebar's map is
    /// dispatched with the tree's selection, so `delete` there is the rows that
    /// are picked, while the same command from the same name in `keymap.json`
    /// is still the file in front of you.
    pub fn dispatch_for(
        &self,
        state: &AppState,
        ctx: &egui::Context,
        target: &command::Target,
    ) -> Vec<Action> {
        let mut fired: Vec<&Command> = Vec::new();
        // Commands built during the scan rather than borrowed from a binding:
        // a wheel notch is scaled, a side button is cloned.
        let mut resolved: Vec<Command> = Vec::new();
        // Set when a fired chord is one the platform also spells as a character.
        let mut also_text = false;
        // A focused text field owns bare keys; chorded ones still belong to us.
        // A *text field* — not merely something focused: the editor itself
        // holds egui's focus while it is the view being typed into, and a bare
        // F5 or Escape has to keep working there.
        let typing = ctx.text_edit_focused();

        ctx.input_mut(|input| {
            for binding in self.bindings.iter().rev() {
                let Trigger::Key(key) = binding.trigger else {
                    continue;
                };
                if typing && binding.modifiers.is_none() {
                    continue;
                }
                // A chord with nothing to do right now does not eat the key:
                // Escape bound to "collapse the extra carets" must still close
                // a menu on the frames where there are no extra carets.
                // Gated on the chord having actually been pressed, so resolving —
                // which builds an `Action` — happens for the one or two chords
                // in play, not for every binding on every frame.
                let pressed = input
                    .events
                    .iter()
                    .any(|e| key_chord_pressed(e, binding.modifiers, key));
                if !pressed {
                    continue;
                }
                // And an edit is the field's while one has the keyboard: the
                // view it would land in is the text behind the field.
                match binding.command.to_action_for(state, target) {
                    None => continue,
                    Some(Action::Edit { .. }) if typing => continue,
                    Some(_) => {}
                }
                // Key repeat can deliver the same chord more than once.
                for _ in 0..consume_key_exact(input, binding.modifiers, key) {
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

            // Ctrl+X, Ctrl+C and Ctrl+V do not arrive as keys: the backend
            // turns them into `Cut`, `Copy` and `Paste` events and drops the
            // press, because that is what a text field wants. The sidebar has
            // no text field and no other way to hear them, so its map reads
            // the events as the chords they are and takes what it claims.
            //
            // The editor's map must *not*: those events are the editor's own
            // reading of cut, copy and paste, and a map that claimed
            // `Event::Paste` would eat the text before the buffer saw it — and
            // `paste` would ask the clipboard for files, find none, ask the
            // backend to paste, and be handed the same event again. Ctrl+V
            // still reaches `keymap.json`, as a key, in the one case there is
            // no event at all: a clipboard holding files and no text, which is
            // what `vendor/egui-winit` exists for.
            let mut claimed = Vec::new();
            if self.rows_only {
                input.events.retain(|event| {
                    let key = match event {
                        egui::Event::Cut => Key::X,
                        egui::Event::Copy => Key::C,
                        egui::Event::Paste(_) => Key::V,
                        _ => return true,
                    };
                    let binding = self.bindings.iter().rev().find(|b| {
                        b.trigger == Trigger::Key(key)
                            && Modifiers::COMMAND.matches_exact(b.modifiers)
                            && b.command.to_action_for(state, target).is_some()
                    });
                    match binding {
                        Some(binding) => {
                            claimed.push(binding.command.clone());
                            false
                        }
                        None => true,
                    }
                });
            }
            resolved.extend(claimed);

            // The side buttons and the wheel are not this map's when it is the
            // sidebar's: see `rows_only`. Neither is read from an event a
            // match can consume, so layering cannot keep them from firing
            // twice — they are rejected at the file instead, and skipped here.
            if self.rows_only {
                return;
            }

            // The side buttons. They are clicks, so they are bound in
            // `mousemap.json` like every other click — but they are the two
            // clicks whose meaning does not depend on what was under the
            // pointer, so they resolve here instead of in whichever widget the
            // pointer happened to be over. Two lookups, only on the frames a
            // side button was actually pressed.
            for (button, side) in [
                (Button::Back, egui::PointerButton::Extra1),
                (Button::Forward, egui::PointerButton::Extra2),
            ] {
                if !input.pointer.button_pressed(side) {
                    continue;
                }
                let modifiers = input.modifiers;
                if let Some(command) = self.click(modifiers, button, 1) {
                    resolved.push(command.clone());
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
                        resolved.push(binding.command.scaled(wheel_steps(*unit, *delta)));
                        continue;
                    }
                }
                kept.push(event);
            }
            input.events = kept;
        });

        // Against the map's target, the same one the scan gated on: a command
        // that was let through because it had something to do must resolve to
        // that same something. Resolved against `Target::None` instead, the
        // sidebar's `delete` was let through for the rows that were picked and
        // then went off to delete the file in the other half of the window.
        let commands = fired.into_iter().cloned().chain(resolved);
        commands
            .filter_map(|c| c.to_action_for(state, target))
            .collect()
    }
}

/// Is this event a press of exactly this chord?
///
/// Exactly, because egui's own `key_pressed` ignores modifiers entirely and
/// its `consume_key` matches them *logically* — extra shift and alt are
/// ignored, so a binding for `ctrl+d` swallows `ctrl+shift+d` and the chord
/// that adds a modifier never gets to run. A map where a chord means what it
/// says cannot be built on that: `matches_exact`, the same test clicks
/// already use.
fn key_chord_pressed(event: &egui::Event, modifiers: Modifiers, key: Key) -> bool {
    matches!(
        event,
        egui::Event::Key {
            key: ev_key,
            modifiers: ev_mods,
            pressed: true,
            ..
        } if *ev_key == key && ev_mods.matches_exact(modifiers)
    )
}

/// Take every press of this chord out of the frame's events, and say how many
/// there were — key repeat can deliver the same chord more than once.
fn consume_key_exact(input: &mut egui::InputState, modifiers: Modifiers, key: Key) -> usize {
    let mut count = 0;
    input.events.retain(|event| {
        let hit = key_chord_pressed(event, modifiers, key);
        count += hit as usize;
        !hit
    });
    count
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
    if let Some(trigger) = click_trigger(name) {
        return Ok(trigger);
    }
    key_from_name(name)
        .map(Trigger::Key)
        .ok_or_else(|| format!("unknown key `{name}`"))
}

/// `"doubleclick"`, `"middleclick"`, `"click"` … -> a click trigger. Both
/// spellings of every name are accepted (`double_click`, `dblclick`) because
/// this file is written by hand.
fn click_trigger(name: &str) -> Option<Trigger> {
    let name = name.replace('_', "");
    let (count, rest) = match name.strip_prefix("triple") {
        Some(rest) => (3, rest),
        None => match name.strip_prefix("double").or(name.strip_prefix("dbl")) {
            Some(rest) => (2, rest),
            None => (1, name.as_str()),
        },
    };
    let button = match rest {
        "click" | "leftclick" | "primaryclick" => Button::Left,
        "middleclick" | "wheelclick" => Button::Middle,
        "rightclick" | "secondaryclick" => Button::Right,
        "back" | "backclick" | "mouseback" | "button4" => Button::Back,
        "forward" | "forwardclick" | "mouseforward" | "button5" => Button::Forward,
        _ => return None,
    };
    Some(Trigger::Click { button, count })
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

    /// The sidebar's pair the same way, and with the clicks it needs actually
    /// bound: the tree resolves a click by asking this map what it is, so a
    /// map with no `click` in it is a tree that cannot be selected in.
    #[test]
    fn the_trees_defaults_parse_cleanly() {
        let keymap = Keymap::tree();
        assert!(keymap.errors.is_empty(), "{:?}", keymap.errors);
        assert!(keymap.click(Modifiers::NONE, Button::Left, 1).is_some());
        assert!(keymap.click(Modifiers::NONE, Button::Left, 2).is_some());
        // And nothing in it turns the wheel, which is what lets dispatch skip
        // the event scan for this map every frame.
        assert!(!keymap.has_wheel);
    }

    /// And the two triggers layering cannot keep from firing twice are refused
    /// there, with the error saying where they belong. A key is consumed when
    /// it matches, so the map underneath never sees it; a wheel notch and a
    /// side button are not, and bound in both maps they would each do their
    /// thing.
    #[test]
    fn the_trees_map_refuses_the_wheel_and_the_side_buttons() {
        let mut keymap = Keymap::tree();
        keymap.extend_from_json(
            r#"[{ "keys": "ctrl+wheelup", "command": "adjust_zoom" },
                { "keys": "back", "command": "navigate_back" },
                { "keys": "ctrl+shift+delete", "command": "delete" }]"#,
            "a user file",
        );
        assert_eq!(keymap.errors.len(), 2, "{:?}", keymap.errors);
        assert!(keymap.errors.iter().all(|e| e.contains("mousemap.json")));
        // The key beside them is bound: one bad line is one bad line.
        assert!(!keymap.has_wheel);
        assert!(keymap.bindings.iter().any(|b| b.command == Command::Delete));
    }

    /// The backend under us is upstream with nine lines changed, and Ctrl+V on
    /// a clipboard holding files depends on them: without the patch that chord
    /// arrives as no event at all — not a paste, not a key — and there is
    /// nothing to bind. Re-vendored without it, everything still builds and
    /// every other test still passes, which is exactly why this one is here.
    ///
    /// `vendor/PATCH.md` says what the change is and how to put it back. The
    /// marker is what this looks for, so it stays in the file it marks.
    #[test]
    fn the_vendored_backend_is_still_patched() {
        let vendored = include_str!("../../vendor/egui-winit/src/lib.rs");
        assert!(
            vendored.contains("MURCI PATCH"),
            "vendor/egui-winit has been re-vendored without our patch — see \
             vendor/PATCH.md and workflow rule 5"
        );
        // And the shape of it, so the marker cannot outlive what it marks: the
        // `return` belongs *inside* the branch that pushed the event, which is
        // the whole change — upstream returns whether or not it pushed one.
        let paste = vendored
            .split_once("is_paste_command(self.modifiers, active_key)")
            .expect("the paste branch has been rewritten upstream")
            .1;
        let branch = &paste[..paste.find("\n                }").unwrap_or(paste.len())];
        let returns_after = |push: &str| {
            branch
                .split_once(push)
                .is_some_and(|(_, after)| after.trim_start().starts_with("return;"))
        };
        assert!(
            returns_after("events.push(egui::Event::Paste(contents));")
                && returns_after(".push(egui::Event::PasteImage(std::sync::Arc::new(image)));")
                && !branch.trim_end().ends_with("return;"),
            "the patch is not in force: Ctrl+V is swallowed when the clipboard \
             holds no text — see vendor/PATCH.md"
        );
    }

    /// The ordinary three, and nothing beside them. Cut and copy are not bound
    /// in `keymap.json` at all — they arrive as events the editor answers
    /// itself — and Ctrl+V is bound to the one paste that asks what the
    /// clipboard *holds*, for the case the backend hands us a key instead of
    /// an event. The sidebar binds all three, because none of them mean there
    /// what they mean in the text.
    ///
    /// There is no `shift+insert` here any more: it was the chord that could
    /// be *seen* before `vendor/egui-winit` was patched, and a second way to
    /// paste is a second thing to explain.
    #[test]
    fn the_clipboard_chords_are_the_ordinary_three() {
        let bound = |keymap: &Keymap, modifiers: Modifiers, key: Key| {
            keymap
                .bindings
                .iter()
                .rev()
                .find(|b| b.trigger == Trigger::Key(key) && modifiers.matches_exact(b.modifiers))
                .map(|b| b.command.clone())
        };

        let keymap = Keymap::default();
        assert_eq!(bound(&keymap, Modifiers::COMMAND, Key::V), Some(Command::Paste));
        assert_eq!(bound(&keymap, Modifiers::COMMAND, Key::C), None);
        assert_eq!(bound(&keymap, Modifiers::COMMAND, Key::X), None);
        for (modifiers, key) in [
            (Modifiers::SHIFT, Key::Insert),
            (Modifiers::COMMAND, Key::Insert),
            (Modifiers::SHIFT, Key::Delete),
        ] {
            assert_eq!(bound(&keymap, modifiers, key), None, "{modifiers:?} {key:?}");
        }

        let tree = Keymap::tree();
        use crate::state::action::ClipOp;
        for (key, op) in [
            (Key::X, ClipOp::Cut),
            (Key::C, ClipOp::Copy),
            (Key::V, ClipOp::Paste),
        ] {
            assert_eq!(
                bound(&tree, Modifiers::COMMAND, key),
                Some(Command::ClipboardFiles(op))
            );
        }
        assert_eq!(bound(&tree, Modifiers::SHIFT, Key::Insert), None);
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
        assert_eq!(
            parse_chord("ctrl+click").unwrap(),
            (
                Modifiers::COMMAND,
                Trigger::Click {
                    button: Button::Left,
                    count: 1
                }
            )
        );
        assert_eq!(
            parse_chord("DoubleClick").unwrap(),
            (
                Modifiers::NONE,
                Trigger::Click {
                    button: Button::Left,
                    count: 2
                }
            )
        );
        assert_eq!(
            parse_chord("triple_click").unwrap(),
            (
                Modifiers::NONE,
                Trigger::Click {
                    button: Button::Left,
                    count: 3
                }
            )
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
            source: egui::MouseWheelSource::Wheel,
            modifiers,
        };
        let ctrl = Modifiers {
            ctrl: true,
            command: true,
            ..Modifiers::NONE
        };

        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::ModifiersChanged(ctrl));
        input.events.push(wheel(ctrl));
        let mut actions = Vec::new();
        let mut leftover = 0;
        let _ = crate::testing::frame(&ctx, input, |ui| {
            actions = keymap.dispatch(&state, ui.ctx());
            leftover = ui.ctx().input(|i| {
                i.events.iter().filter(|e| matches!(e, egui::Event::MouseWheel { .. })).count()
            });
        });
        assert!(matches!(actions.as_slice(), [Action::AdjustZoom(d)] if *d > 0.0));
        assert_eq!(leftover, 0, "the wheel event should have been consumed");

        // Unmodified scrolling is left alone for the editor to handle.
        let mut input = egui::RawInput::default();
        input.events.push(wheel(Modifiers::NONE));
        let mut actions = Vec::new();
        let mut leftover = 0;
        let _ = crate::testing::frame(&ctx, input, |ui| {
            actions = keymap.dispatch(&state, ui.ctx());
            leftover = ui.ctx().input(|i| {
                i.events.iter().filter(|e| matches!(e, egui::Event::MouseWheel { .. })).count()
            });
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
        input.events.push(egui::Event::ModifiersChanged(alt));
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
        let _ = crate::testing::frame(&ctx, input, |ui| {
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

    /// While a field has the keyboard an editing chord is the field's: Ctrl+Delete
    /// in the find row deletes a word of the query, not of the file behind it.
    #[test]
    fn an_editing_chord_is_left_to_a_focused_field() {
        let keymap = Keymap::default();
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let press = || {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::ModifiersChanged(Modifiers::COMMAND));
            input.events.push(egui::Event::Key {
                key: Key::Delete,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            });
            input
        };
        let fire = |ctx: &egui::Context, field: bool| {
            let mut actions = Vec::new();
            let _ = crate::testing::frame(ctx, press(), |ui| {
                actions = keymap.dispatch(&state, ui.ctx());
                if field {
                    let mut text = String::from("query");
                    ui.add(egui::TextEdit::singleline(&mut text).id(egui::Id::unique("field")));
                }
            });
            actions
        };

        let free = egui::Context::default();
        assert!(matches!(fire(&free, false).as_slice(), [Action::Edit { .. }]));

        let typing = egui::Context::default();
        let _ = crate::testing::frame(&typing, egui::RawInput::default(), |ui| {
            let mut text = String::from("query");
            ui.add(egui::TextEdit::singleline(&mut text).id(egui::Id::unique("field"))).request_focus();
        });
        assert!(fire(&typing, true).is_empty());
    }

    /// Adding a modifier means a different chord, not the same chord with an
    /// extra key held. Ctrl+Shift+O must open a folder even when Ctrl+O is
    /// bound later — which is how Ctrl+Shift+D used to be eaten by Ctrl+D.
    #[test]
    fn a_chord_is_not_shadowed_by_the_one_with_fewer_modifiers() {
        let mut keymap = Keymap::default();
        // Later bindings win, so this is the worst case: the shorter chord is
        // the one dispatch looks at first.
        keymap.extend_from_json(r#"[{ "keys": "ctrl+o", "command": "open_file" }]"#, "test");
        let state = AppState::default();
        let ctx = egui::Context::default();

        let ctrl_shift = Modifiers {
            shift: true,
            ..Modifiers::COMMAND
        };
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::ModifiersChanged(ctrl_shift));
        input.events.push(egui::Event::Key {
            key: Key::O,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: ctrl_shift,
        });

        let mut actions = Vec::new();
        let _ = crate::testing::frame(&ctx, input, |ui| {
            actions = keymap.dispatch(&state, ui.ctx());
        });
        assert!(matches!(actions.as_slice(), [Action::AddFolderDialog]));
    }

    #[test]
    fn bad_command_is_reported_not_fatal() {
        let mut keymap = Keymap::default();
        let before = keymap.bindings.len();
        keymap.extend_from_json(r#"[{ "keys": "ctrl+j", "command": "nope" }]"#, "test");
        assert_eq!(keymap.bindings.len(), before);
        assert_eq!(keymap.errors.len(), 1);
    }

    /// A click chord resolves to a command, and modifiers are matched exactly:
    /// Ctrl+click must not also fire whatever plain click is bound to, or a
    /// modified click would place a caret and drop it in the same frame.
    #[test]
    fn click_chords_match_their_modifiers_exactly() {
        let keymap = Keymap::default();
        let plain = keymap.click(Modifiers::NONE, Button::Left, 1);
        let ctrl = keymap.click(Modifiers::COMMAND, Button::Left, 1);
        assert_eq!(plain, Some(&Command::PlaceCursor));
        assert_eq!(ctrl, Some(&Command::AddCaret));
        assert_eq!(
            keymap.click(Modifiers::NONE, Button::Left, 2),
            Some(&Command::SelectWord { add: false })
        );
        // The modified double click adds a word rather than replacing — the
        // `add` argument is what makes it multi-caret, and it is a binding.
        assert_eq!(
            keymap.click(Modifiers::COMMAND, Button::Left, 2),
            Some(&Command::SelectWord { add: true })
        );
        assert_eq!(
            keymap.click(Modifiers::COMMAND, Button::Left, 3),
            Some(&Command::SelectLine { add: true })
        );
        // Nothing is bound to the middle button by default, and an unbound
        // chord is silence rather than a fallback to some other binding.
        assert_eq!(keymap.click(Modifiers::NONE, Button::Middle, 1), None);
    }
}
