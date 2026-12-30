//! Shortcuts as data.
//!
//! Every chord the shell reacts to comes from JSON: built-in default maps
//! compiled into the binary, then the user folder's files layered on top. Keys
//! live in `keymap.json` and wheel chords in `mousemap.json` — two files
//! because they are two devices, one map because a chord is a chord. A binding
//! is
//! `{ "keys": "primary+shift+p", "command": "show_panel", "args": { … } }`, and
//! commands resolve through [`Command`], the one place a name becomes an
//! `Action`. Nothing here mutates state — dispatch reads input and returns
//! intents like every other part of the render pass.
//!
//! Later bindings win, so a user file only needs the chords it disagrees with.
//! A command with nothing to do right now leaves the key to the binding before
//! it, so one key can mean several things in turn; binding a chord to `"none"`
//! unbinds it, leaving the key to whatever is under the map (Option+W types ∑
//! on a Mac only once nothing binds it).
//!
//! Every map has an overlay per platform (`keymap-macos.json`, `-linux`,
//! `-windows`), read after it: the shared file is written once, and the
//! overlay holds only what that platform's habits disagree with.
//!
//! Each surface that takes the keyboard has a map of its own (`Layer`): the
//! file tree (`keymap-tree.json`, `mousemap-tree.json`), the palette and the
//! find row's fields. One is dispatched over the main map while its surface
//! has the keyboard, so the same chord can be a row there and a line in the
//! editor; what it does not claim falls through. Only keys can be layered — a
//! matched key is consumed, while the wheel and the side buttons are read from
//! state that consuming cannot express — so the other layers refuse those.
//!
//! Chord grammar: `mod+mod+trigger`, case-insensitive.
//!   modifiers  `primary` (⌘ on macOS, Ctrl elsewhere), `ctrl` (the Control
//!              key everywhere), `cmd` or `super` (⌘ on macOS, the Super or
//!              Windows key elsewhere), `alt`, `shift`
//!   triggers   any key name (`a`, `f5`, `escape`, `pageup`, `=`, `+`, `-`),
//!              a wheel direction (`wheelup`, `wheeldown`, `wheelleft`,
//!              `wheelright`), or a click (`click`, `doubleclick`,
//!              `tripleclick`, `middleclick`, `rightclick`)
//! `left_` or `right_` before a modifier asks for that one of the pair
//! (`right_ctrl+j`), and `keypad_` before a key for the one on the keypad
//! (`keypad_enter`, `keypad_5`, `keypad_plus`, `keypad_multiply`); without them
//! either will do. A keypad key is named by what it types, so it is
//! `keypad_home` while Num Lock is off. A right Alt that types characters (AltGr) is not a modifier.
//! Only keys have sides, not clicks nor the wheel.
//! A shifted chord may name the key rather than what it types: `ctrl+shift+/`
//! is matched by where the key sits whenever its `?` is bound to nothing.
//!
//! `keys` may also be a list, a sequence struck one after the other:
//! `["primary+k", "primary+u"]`. The first chord waits for the next (the status
//! line shows what is waiting); a key that completes nothing ends the wait and
//! does nothing, while the chord held down repeating is not a next one. A
//! sequence beats a single binding of its first chord, and a field keeps the
//! keys it types, so none starts on one there. Only
//! keys make a sequence, and Ctrl+C, Ctrl+X and Ctrl+V cannot end one: the
//! backend turns those into clipboard events before they are keys.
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
    /// Two fingers brought together, or apart.
    PinchIn,
    PinchOut,
    /// `count` is 1 for a click, 2 for a double, 3 for a triple.
    Click { button: Button, count: u8 },
}

/// The built-in text of a platform overlay the editor has nothing to put in.
pub(crate) const NO_OVERLAY: &str = "[]";

const MAC: bool = cfg!(target_os = "macos");
/// The Control key, in the shape the backend reports it: off a Mac it is also
/// egui's `command`.
const CONTROL: Modifiers = Modifiers { ctrl: true, command: !MAC, ..Modifiers::NONE };
/// ⌘ on a Mac, Super (the Windows key) elsewhere, as the backend reports it:
/// `mac_cmd` everywhere (`vendor/egui-winit`), and `command` only where it is
/// also the shortcut key.
const CMD: Modifiers = Modifiers { mac_cmd: true, command: MAC, ..Modifiers::NONE };
/// The platform's shortcut modifier: ⌘ on a Mac, Control elsewhere.
pub(crate) const PRIMARY: Modifiers = if MAC { CMD } else { CONTROL };

impl Trigger {
    fn is_wheel(self) -> bool {
        matches!(self, Trigger::WheelUp | Trigger::WheelDown | Trigger::WheelLeft | Trigger::WheelRight | Trigger::PinchIn | Trigger::PinchOut)
    }
}

/// Where on the keyboard a chord is struck, in the numbers `side_of` in
/// `vendor/egui-winit` gives: on the keypad, and with which modifier of each
/// pair. As a binding's, only what it asks for; nothing is anywhere.
#[derive(Copy, Clone, PartialEq, Eq, Default, Debug)]
pub struct Place(u16);

/// Whether one of the two is held, what they are called, and the left one's bit.
type Pair = (fn(Modifiers) -> bool, &'static str, u16);

impl Place {
    const ANYWHERE: Place = Place(0);
    const KEYPAD: Place = Place(1);

    /// The modifiers with two keys. Asked by field: egui's `contains` takes `command` for Control and for ⌘.
    const PAIRS: [Pair; 4] = [
        (|held| held.ctrl, if MAC { "Control" } else { "Ctrl" }, 1 << 1),
        (|held| held.shift, "Shift", 1 << 3),
        (|held| held.alt, if MAC { "Option" } else { "Alt" }, 1 << 5),
        (|held| held.mac_cmd, if MAC { "Command" } else { "Super" }, 1 << 7),
    ];

    fn with(self, other: Place) -> Place {
        Place(self.0 | other.0)
    }

    /// Whether a press made there is one asked for here.
    fn takes(self, at: Place) -> bool {
        self.0 & at.0 == self.0
    }

    /// The sides of the modifiers a name stands for.
    fn side(of: Modifiers, is_right: bool) -> Place {
        let pairs = Place::PAIRS.iter().filter(|(is_held, ..)| is_held(of));
        Place(pairs.fold(0, |bits, (_, _, left)| bits | left << u16::from(is_right)))
    }
}

/// Where the keys of this frame were struck. A frame never has one chord from
/// two places (`ui::in_order`), so the chord is enough to look it up by.
#[derive(Clone, Default, Debug)]
pub struct Struck(Vec<(Modifiers, Key, Place)>);

impl Struck {
    /// What the backend left beside a window's events, one for each press.
    pub fn places(ctx: &egui::Context, viewport: egui::ViewportId) -> Vec<Place> {
        let left = ctx.data_mut(|data| data.remove_temp::<Vec<u16>>(egui::Id::unique(("struck-at", viewport))));
        left.unwrap_or_default().into_iter().map(Place).collect()
    }

    fn id(viewport: egui::ViewportId) -> egui::Id {
        egui::Id::unique(("struck", viewport))
    }

    /// Say it for the frame about to begin.
    pub fn leave(self, ctx: &egui::Context, viewport: egui::ViewportId) {
        ctx.data_mut(|data| match self.0.is_empty() {
            true => data.remove::<Struck>(Struck::id(viewport)),
            false => {
                data.insert_temp(Struck::id(viewport), self);
            }
        });
    }

    fn now(ctx: &egui::Context) -> Struck {
        ctx.data(|data| data.get_temp(Struck::id(ctx.viewport_id()))).unwrap_or_default()
    }

    /// Whether it was in the same place as every other press of the chord.
    pub fn add(&mut self, modifiers: Modifiers, key: Key, place: Place) -> bool {
        match self.0.iter().find(|(held, struck, _)| (*held, *struck) == (modifiers, key)) {
            Some((.., before)) => *before == place,
            None => {
                self.0.push((modifiers, key, place));
                true
            }
        }
    }

    fn of(&self, held: Modifiers, typed: Key) -> Place {
        self.0.iter().find(|(modifiers, key, _)| (*modifiers, *key) == (held, typed)).map_or(Place::ANYWHERE, |(.., place)| *place)
    }
}

/// One key chord: the modifiers held, the key struck, and where.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct Chord {
    modifiers: Modifiers,
    key: Key,
    place: Place,
}

impl From<(Modifiers, Key)> for Chord {
    fn from((modifiers, key): (Modifiers, Key)) -> Chord {
        Chord { modifiers, key, place: Place::ANYWHERE }
    }
}

impl Chord {
    /// As it is shown while the next is waited for: nobody asked where.
    pub fn anywhere(self) -> Chord {
        Chord { place: Place::ANYWHERE, ..self }
    }

    /// Whether striking `struck` strikes this.
    fn takes(&self, struck: &Chord) -> bool {
        (self.modifiers, self.key) == (struck.modifiers, struck.key) && self.place.takes(struck.place)
    }

    /// egui names Super only on a Mac (as ⌘), so elsewhere it is spelled here,
    /// and it has no name at all for a side or for the keypad.
    fn text(&self, ctx: &egui::Context) -> String {
        if self.place == Place::ANYWHERE {
            let text = ctx.format_shortcut(&egui::KeyboardShortcut::new(self.modifiers, self.key));
            return match !MAC && self.modifiers.mac_cmd {
                true => format!("Super+{text}"),
                false => text,
            };
        }
        let mut parts = Vec::new();
        for (_, name, left) in Place::PAIRS.iter().filter(|(is_held, ..)| is_held(self.modifiers)) {
            let sides = [("Left ", *left), ("Right ", left << 1)].into_iter().filter(|(_, bit)| self.place.0 & bit != 0);
            let sided: Vec<String> = sides.map(|(side, _)| format!("{side}{name}")).collect();
            match sided.is_empty() {
                true => parts.push(name.to_string()),
                false => parts.extend(sided),
            }
        }
        parts.push(match Place::KEYPAD.takes(self.place) {
            true if self.key == MULTIPLY => "Keypad *".into(),
            true => format!("Keypad {}", self.key.symbol_or_name()),
            false => self.key.symbol_or_name().into(),
        });
        parts.join("+")
    }
}

/// Whether what was struck is these chords, as far as it goes.
fn begins(chords: &[Chord], struck: &[Chord]) -> bool {
    chords.len() >= struck.len() && chords.iter().zip(struck).all(|(chord, struck)| chord.takes(struck))
}

#[derive(Clone)]
pub struct Binding {
    /// Exactly what the backend reports while the chord is held, so a press
    /// matches by equality and Ctrl+⌘+A is never also ⌘A.
    pub modifiers: Modifiers,
    pub trigger: Trigger,
    pub place: Place,
    pub command: Command,
    /// The chords of a sequence struck before this one; empty for one chord.
    pub prefix: Vec<Chord>,
}

impl Binding {
    /// Whether the two are struck the same way, so one shadows the other.
    fn same_keys(&self, other: &Binding) -> bool {
        self.trigger == other.trigger && self.modifiers == other.modifiers && self.place == other.place && self.prefix == other.prefix
    }

    /// The last of its chords, if the binding is keys.
    fn chord(&self) -> Option<Chord> {
        let Trigger::Key(key) = self.trigger else {
            return None;
        };
        Some(Chord { modifiers: self.modifiers, key, place: self.place })
    }

    /// Every chord struck to run it, if the binding is keys.
    fn struck(&self) -> Option<Vec<Chord>> {
        Some(self.prefix.iter().copied().chain([self.chord()?]).collect())
    }
}

/// The keys that run a command, as shown beside it: one chord, or a sequence.
#[derive(Clone, PartialEq, Debug)]
pub struct Shortcut(Vec<Chord>);

impl Shortcut {
    pub fn of(chords: impl IntoIterator<Item = impl Into<Chord>>) -> Shortcut {
        Shortcut(chords.into_iter().map(Into::into).collect())
    }

    /// As the menus, the palette and the status line show it.
    pub fn text(&self, ctx: &egui::Context) -> String {
        self.0.iter().map(|chord| chord.text(ctx)).collect::<Vec<_>>().join(" ")
    }
}

/// What decides whether a sequence's command may run from here, now.
struct Gate<'g, R> {
    places: &'g Struck,
    state: &'g AppState,
    target: &'g command::Target,
    /// A text field has the keyboard and reads bare keys.
    typing: bool,
    runs: R,
}

impl<R: Fn(&Action) -> bool> Gate<'_, R> {
    /// Whether the command resolves, here, to something that may run.
    fn runs(&self, command: &Command) -> bool {
        command.to_action_for(self.state, self.target).is_some_and(|a| (self.runs)(&a))
    }

    /// Whether the command might: it does nothing right now, or what it does may run.
    fn may_run(&self, command: &Command) -> bool {
        command.to_action_for(self.state, self.target).is_none_or(|a| (self.runs)(&a))
    }
}

/// What a key press does to a sequence under way.
enum Step<'a> {
    /// It ends a sequence, which runs this.
    Fire(&'a Command),
    /// It is the next chord of a sequence that goes on.
    Wait(Chord),
    /// Neither.
    Miss,
}

/// Which surface a map is about. Every layer but `Main` is dispatched over it
/// while its surface has the keyboard, so the same chord can mean a row there, a
/// pick in the palette or a search in the find row, and a line in the editor.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Layer {
    Main,
    /// The file tree, while it has the keyboard.
    Tree,
    /// The palette, while it is up.
    Palette,
    /// One of the find row's fields, while it has the keyboard.
    Field,
}

impl Layer {
    pub const ALL: [Layer; 4] = [Layer::Main, Layer::Tree, Layer::Palette, Layer::Field];

    /// The files the layer is read from, in layering order: each one's path in
    /// the user folder, and the built-in text it starts from. The platform's
    /// overlays come last, so the shared files never have to know about them.
    pub fn files(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Layer::Main => &[
                (user::KEYMAP, user::DEFAULT_KEYMAP),
                (user::MOUSEMAP, user::DEFAULT_MOUSEMAP),
                (user::KEYMAP_OS, user::DEFAULT_KEYMAP_OS),
                (user::MOUSEMAP_OS, user::DEFAULT_MOUSEMAP_OS),
            ],
            Layer::Tree => &[
                (user::KEYMAP_TREE, user::DEFAULT_KEYMAP_TREE),
                (user::MOUSEMAP_TREE, user::DEFAULT_MOUSEMAP_TREE),
                (user::KEYMAP_TREE_OS, user::DEFAULT_KEYMAP_TREE_OS),
                (user::MOUSEMAP_TREE_OS, NO_OVERLAY),
            ],
            Layer::Palette => &[
                (user::KEYMAP_PALETTE, user::DEFAULT_KEYMAP_PALETTE),
                (user::KEYMAP_PALETTE_OS, user::DEFAULT_KEYMAP_PALETTE_OS),
            ],
            Layer::Field => &[
                (user::KEYMAP_FIELD, user::DEFAULT_KEYMAP_FIELD),
                (user::KEYMAP_FIELD_OS, NO_OVERLAY),
            ],
        }
    }

    /// Why this layer cannot bind a trigger, if it cannot. Only a key is
    /// consumed when it matches, so the map underneath never sees it; a wheel
    /// notch and a side button are read from state that consuming cannot
    /// express, and bound in two maps they would fire in both.
    fn refuses(self, trigger: Trigger) -> Option<&'static str> {
        let side = matches!(trigger, Trigger::Click { button: Button::Back | Button::Forward, .. });
        let click = matches!(trigger, Trigger::Click { .. });
        match self {
            Layer::Main => None,
            Layer::Tree if side => {
                Some("the sidebar's map is about rows — bind the side buttons in mousemap.json")
            }
            Layer::Tree if !click && !matches!(trigger, Trigger::Key(_)) => {
                Some("the sidebar's map is about rows — bind the wheel in mousemap.json")
            }
            Layer::Tree => None,
            Layer::Palette | Layer::Field if !matches!(trigger, Trigger::Key(_)) => {
                Some("this map is about keys — bind the mouse in mousemap.json")
            }
            Layer::Palette | Layer::Field => None,
        }
    }

    /// The palette's and the find row's maps are their field's own keys, so a
    /// bare Down there is theirs; the other two leave bare keys to a field.
    fn yields_to_fields(self) -> bool {
        matches!(self, Layer::Main | Layer::Tree)
    }
}

#[derive(Clone)]
pub struct Keymap {
    layer: Layer,
    bindings: Vec<Binding>,
    /// Skips the event scan entirely when nothing binds the wheel.
    has_wheel: bool,
    /// User files that were actually read, in the order they were layered.
    pub sources: Vec<PathBuf>,
    /// Bindings that failed to parse, reported rather than silently dropped.
    pub errors: Vec<String>,
}

/// Every layer's map, read together: one reload, because re-reading a map costs
/// a few small files and throws nothing derived away.
#[derive(Clone)]
pub struct Keymaps {
    maps: [Keymap; 4],
}

impl Default for Keymaps {
    /// Built-ins only.
    fn default() -> Self {
        Keymaps {
            maps: Layer::ALL.map(Keymap::built_in),
        }
    }
}

impl Keymaps {
    /// Built-ins, then the user folder's files layered on top.
    pub fn load(last: &Keymaps) -> Keymaps {
        Keymaps {
            maps: Layer::ALL.map(|layer| Keymap::load(layer, last.get(layer))),
        }
    }

    pub fn get(&self, layer: Layer) -> &Keymap {
        &self.maps[layer as usize]
    }

    pub fn errors(&self) -> impl Iterator<Item = &String> {
        self.maps.iter().flat_map(|map| &map.errors)
    }

    /// The chord to show beside a command aimed at this target: the sidebar's
    /// for a row, the main map's for anything else.
    pub fn chord_for(&self, command: &Command, target: &command::Target) -> Option<Shortcut> {
        use command::Target;
        let layer = match target {
            Target::Paths(_) | Target::Row(_) | Target::Selection => Layer::Tree,
            _ => Layer::Main,
        };
        let over = self.get(layer);
        // What the layer does not bind falls through to the main map, unless
        // the layer takes those keys for something else.
        let struck = over.struck_for(command).or_else(|| {
            let struck = self.get(Layer::Main).struck_for(command)?;
            (!over.takes(&struck, 0)).then_some(struck)
        })?;
        Some(Shortcut::of(struck))
    }
}

#[derive(Deserialize)]
struct RawBinding {
    keys: Keys,
    command: String,
    #[serde(default)]
    args: Value,
}

/// One chord, or a sequence of them.
#[derive(Deserialize)]
#[serde(untagged, expecting = "a chord, or a list of chords")]
enum Keys {
    One(String),
    Sequence(Vec<String>),
}

impl std::fmt::Display for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Keys::One(chord) => f.write_str(chord),
            Keys::Sequence(chords) => f.write_str(&chords.join(", ")),
        }
    }
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap::built_in(Layer::Main)
    }
}

impl Keymap {
    /// A layer's built-ins. A failure here is a bug in our own JSON, so it is
    /// carried as an error rather than a panic — an editor that starts with no
    /// shortcuts still beats one that does not start. Parsed once and copied:
    /// the JSON is the binary's, so it cannot have changed since.
    pub fn built_in(layer: Layer) -> Keymap {
        static BUILT: [std::sync::OnceLock<Keymap>; 4] = [const { std::sync::OnceLock::new() }; 4];
        BUILT[layer as usize]
            .get_or_init(|| {
                let mut keymap = Keymap {
                    layer,
                    bindings: Vec::new(),
                    has_wheel: false,
                    sources: Vec::new(),
                    errors: Vec::new(),
                };
                for (name, text) in layer.files() {
                    keymap.extend_from_json(text, &format!("built-in {name}"));
                }
                keymap
            })
            .clone()
    }

    /// Built-ins, then the user folder's files layered on top. A few small
    /// reads of files the user wrote by hand; none is proportional to anything.
    ///
    /// With one of them unreadable, what they all came to in `last` stands: the
    /// shortcuts must not go while a comma is missing.
    pub fn load(layer: Layer, last: &Keymap) -> Keymap {
        let mut keymap = Keymap::built_in(layer);
        let mut whole = true;
        for path in layer.files().iter().filter_map(|(name, _)| user::path_for(name)) {
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    match keymap.extend_from_json(&text, &path.display().to_string()) {
                        true => keymap.sources.push(path),
                        false => whole = false,
                    }
                }
                // Not having a user file is the normal case, not an error.
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    whole = false;
                    keymap.errors.push(format!("{}: {err}", path.display()));
                }
            }
        }
        match whole || last.sources.is_empty() {
            true => keymap,
            false => Keymap { errors: keymap.errors, ..last.clone() },
        }
    }

    /// Whether the text could be read as a whole.
    fn extend_from_json(&mut self, text: &str, origin: &str) -> bool {
        let raw: Vec<Value> = match crate::user::jsonc::from_str(text) {
            Ok(raw) => raw,
            Err(err) => {
                self.errors.push(format!("{origin}: {err}"));
                return false;
            }
        };
        // One entry at a time, so a mistyped one costs itself and not the file.
        for (at, value) in raw.into_iter().enumerate() {
            let entry: RawBinding = match serde_json::from_value(value) {
                Ok(entry) => entry,
                Err(err) => {
                    self.errors.push(format!("{origin}: binding {}: {err}", at + 1));
                    continue;
                }
            };
            match parse_binding(&entry) {
                // An unbinding takes the chord out of the map, so the key
                // reaches what is under it: a map below, or the text.
                Ok(binding) if binding.command == Command::None => {
                    self.bindings.retain(|b| !b.same_keys(&binding));
                    // Of one place, while the chord is still bound for the rest.
                    if binding.place != Place::ANYWHERE && binding.prefix.is_empty() {
                        self.bindings.push(binding);
                    }
                    self.has_wheel = self.bindings.iter().any(|b| b.trigger.is_wheel());
                }
                // Rejected where it was written, so the status line says so
                // rather than the wheel quietly doing two things at once.
                Ok(binding) => match self.layer.refuses(binding.trigger) {
                    Some(why) => self.errors.push(format!("{origin}: `{}`: {why}", entry.keys)),
                    None => {
                        self.has_wheel |= binding.trigger.is_wheel();
                        self.bindings.push(binding);
                    }
                },
                Err(err) => self
                    .errors
                    .push(format!("{origin}: `{}`: {err}", entry.keys)),
            }
        }
        true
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
            .find(|b| b.trigger == trigger && modifiers == b.modifiers)
            .map(|b| &b.command)
    }

    /// The keys that run this command, to show beside its name: the latest
    /// binding of it whose keys no later binding takes for something else, nor
    /// a sequence goes on past. Bounded by the map, which is a file written by
    /// hand.
    fn struck_for(&self, command: &Command) -> Option<Vec<Chord>> {
        self.bindings.iter().enumerate().rev().find_map(|(at, binding)| {
            let struck = binding.struck().filter(|_| binding.command == *command)?;
            (!self.takes(&struck, at + 1)).then_some(struck)
        })
    }

    /// Whether striking these keys does something else here: a binding from
    /// `from` on is struck the same way, or any sequence goes on past them.
    fn takes(&self, struck: &[Chord], from: usize) -> bool {
        self.bindings[from..].iter().any(|b| b.struck().is_some_and(|chords| chords.len() == struck.len() && begins(&chords, struck)))
            || self.bindings.iter().any(|b| begins(&b.prefix, struck))
    }

    /// Match this frame's input against the map. Matched input is consumed, so
    /// a bound chord never also reaches the widget under the pointer — which is
    /// why this runs before anything is rendered.
    ///
    /// `target` says what a chord in *this* map is about when it does not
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
        self.dispatch_only(state, ctx, target, |_| true)
    }

    /// The same, taking only the chords whose action `wanted` accepts; the rest
    /// are left in the input, as for a command with nothing to do.
    pub fn dispatch_only(
        &self,
        state: &AppState,
        ctx: &egui::Context,
        target: &command::Target,
        wanted: impl Fn(&Action) -> bool,
    ) -> Vec<Action> {
        let mut fired: Vec<&Command> = Vec::new();
        // Commands built during the scan rather than borrowed from a binding:
        // a wheel notch is scaled, a side button is cloned.
        let mut resolved: Vec<Command> = Vec::new();
        // A focused text field owns the bare keys it reads; chorded ones still
        // belong to us. A *text field* — not merely something focused: the
        // editor itself holds egui's focus while it is the view being typed
        // into, and a bare F5 or Escape has to keep working there.
        let field = ctx.text_edit_focused();
        let typing = field && self.layer.yields_to_fields();
        // And the text is not what the keys are moving while a field or the
        // tree has them: a chord that edits it, or walks a caret through it, is
        // left for whatever does have them.
        let text_elsewhere = field || state.tree_has_keyboard();
        // Whether this action may run from here, now.
        let runs = |action: &Action| !(text_elsewhere && moves_the_text(action)) && wanted(action);
        let pending = &state.win().pending_keys;
        let mut keys = pending.clone();
        let places = Struck::now(ctx);

        ctx.input_mut(|input| {
            // Most frames strike no key, and the scans below are over the map.
            let struck = input.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. }));
            if struck && (!pending.is_empty() || self.bindings.iter().any(|b| !b.prefix.is_empty())) {
                let gate = Gate { places: &places, state, target, typing, runs: &runs };
                self.sequences(&mut keys, input, &gate, &mut fired);
            }

            // What a key typed first, then where it sits: Shift+/ arrives as
            // `?`, and only the key's place still says `ctrl+shift+/`. Not
            // while a sequence is under way: every key is the sequence's.
            let singles = struck && pending.is_empty() && keys.is_empty();
            for physical in [false, true].into_iter().filter(|_| singles) {
                // Taken out of the map in one place only.
                let mut freed: Vec<Chord> = Vec::new();
                for binding in self.bindings.iter().rev().filter(|b| b.prefix.is_empty()) {
                    let Some(chord) = binding.chord() else {
                        continue;
                    };
                    if binding.command == Command::None {
                        freed.push(chord);
                        continue;
                    }
                    if typing && a_field_reads(chord) {
                        continue;
                    }
                    // Gated on the chord having actually been pressed, so
                    // resolving — which builds an `Action` — happens for the one
                    // or two chords in play, not for every binding every frame.
                    let pressed = |e: &egui::Event| {
                        self.pressed(e, chord, &places, physical) && !freed.iter().any(|freed| self.pressed(e, *freed, &places, false))
                    };
                    if !input.events.iter().any(pressed) {
                        continue;
                    }
                    // A command with nothing to do right now leaves the key
                    // alone, so Escape bound to "collapse the extra carets"
                    // still closes a menu when there are none.
                    if !binding.command.to_action_for(state, target).is_some_and(|a| runs(&a)) {
                        continue;
                    }
                    // Key repeat can deliver the same chord more than once.
                    let mut its_text = false;
                    input.events.retain(|e| {
                        if pressed(e) {
                            fired.push(&binding.command);
                            its_text = true;
                            return false;
                        }
                        let keep = !(its_text && matches!(e, egui::Event::Text(_)));
                        its_text = false;
                        keep
                    });
                }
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
            if self.layer == Layer::Tree {
                input.events.retain(|event| {
                    let key = match event {
                        egui::Event::Cut => Key::X,
                        egui::Event::Copy => Key::C,
                        egui::Event::Paste(_) => Key::V,
                        _ => return true,
                    };
                    let binding = self.bindings.iter().rev().find(|b| {
                        b.trigger == Trigger::Key(key)
                            && b.modifiers == PRIMARY
                            && b.prefix.is_empty()
                            && b.place == Place::ANYWHERE
                            && b.command.to_action_for(state, target).is_some_and(|a| wanted(&a))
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

            // The side buttons and the wheel are the main map's alone: see
            // `Layer::refuses`.
            if self.layer != Layer::Main {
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
                if let Some(command) = self.click(modifiers, button, 1)
                    && command.to_action_for(state, target).is_some_and(|a| wanted(&a))
                {
                    resolved.push(command.clone());
                }
            }

            if !self.has_wheel {
                return;
            }
            let events = std::mem::take(&mut input.events);
            let mut kept = Vec::with_capacity(events.len());
            for event in events {
                let turned = match &event {
                    egui::Event::MouseWheel { unit, delta, modifiers, .. } => {
                        wheel_trigger(*delta).map(|trigger| (trigger, wheel_steps(*unit, *delta), *modifiers))
                    }
                    // A tenth larger is one step, as a notch is.
                    egui::Event::Zoom(by) if *by != 1.0 => {
                        let trigger = if *by > 1.0 { Trigger::PinchOut } else { Trigger::PinchIn };
                        Some((trigger, ((by - 1.0).abs() * 10.0).min(3.0), input.modifiers))
                    }
                    _ => None,
                };
                if let Some((trigger, steps, modifiers)) = turned {
                    let matched = self.bindings.iter().rev().find(|b| b.trigger == trigger && modifiers == b.modifiers);
                    // A mouse sends one fat notch per turn; a trackpad sends a
                    // stream of small ones. Scale so both feel the same instead
                    // of the trackpad zooming off the scale.
                    let command = matched.map(|b| b.command.scaled(steps));
                    if let Some(command) = command
                        && command.to_action_for(state, target).is_some_and(|a| wanted(&a))
                    {
                        resolved.push(command);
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
        let mut actions: Vec<Action> = commands.filter_map(|c| c.to_action_for(state, target)).collect();
        if keys != *pending {
            actions.push(Action::PendingKeys(state.win().id, keys));
        }
        actions
    }

    /// Walk this frame's key presses through the sequences: each one ends a
    /// sequence, goes on with one, or, while one is under way here and in
    /// nothing else, ends it with nothing run. A key consumed takes the `Text`
    /// its press typed with it, which a bare second chord would otherwise type.
    /// Only the main map ends a sequence on a miss; another map leaves the key
    /// to it, which may hold the sequence.
    fn sequences<'a>(
        &'a self,
        keys: &mut Vec<Chord>,
        input: &mut egui::InputState,
        gate: &Gate<impl Fn(&Action) -> bool>,
        fired: &mut Vec<&'a Command>,
    ) {
        let mut its_text = false;
        for event in std::mem::take(&mut input.events) {
            let egui::Event::Key { pressed: true, repeat, .. } = event else {
                if !(its_text && matches!(event, egui::Event::Text(_))) {
                    input.events.push(event);
                }
                its_text = false;
                continue;
            };
            its_text = false;
            if !keys.is_empty() {
                // A map holds the sequence if any of its own go on from, or
                // end after, what was struck.
                let mine = self.layer == Layer::Main || self.bindings.iter().any(|b| begins(&b.prefix, keys));
                if !mine {
                    input.events.push(event);
                    continue;
                }
                // The chord just struck, still held, repeating: not a next one.
                if repeat {
                    its_text = true;
                    continue;
                }
            }
            match self.step(keys, &event, gate) {
                Step::Fire(command) => {
                    fired.push(command);
                    keys.clear();
                }
                Step::Wait(chord) => keys.push(chord),
                Step::Miss if !keys.is_empty() && self.layer == Layer::Main => keys.clear(),
                Step::Miss => {
                    input.events.push(event);
                    continue;
                }
            }
            its_text = true;
        }
    }

    /// The bindings of sequences that go on past these chords.
    fn goes_on<'a>(&'a self, keys: &'a [Chord]) -> impl Iterator<Item = &'a Binding> {
        self.bindings.iter().filter(|b| b.prefix.len() > keys.len() && begins(&b.prefix, keys))
    }

    /// What one key press does after these chords. Ending a sequence comes
    /// first, then going on with one; a sequence that could not run its
    /// command from here does not wait for a key.
    fn step<'a>(&'a self, keys: &[Chord], event: &egui::Event, gate: &Gate<impl Fn(&Action) -> bool>) -> Step<'a> {
        let struck = |chord: Chord| {
            self.pressed(event, chord, gate.places, false) || self.pressed(event, chord, gate.places, true)
        };
        if !keys.is_empty() {
            let ends = self.bindings.iter().rev().find(|b| {
                b.prefix.len() == keys.len()
                    && begins(&b.prefix, keys)
                    && b.chord().is_some_and(struck)
                    && gate.runs(&b.command)
            });
            if let Some(binding) = ends {
                return Step::Fire(&binding.command);
            }
        }
        // A field keeps the keys it types: a sequence cannot start on one.
        self.goes_on(keys)
            .filter(|b| gate.may_run(&b.command))
            .map(|b| b.prefix[keys.len()])
            .filter(|chord| !(keys.is_empty() && gate.typing && a_field_reads(*chord)))
            .find(|chord| struck(*chord))
            // Where it really was, for a sequence that asks to go on from it.
            .map(|chord| match event {
                egui::Event::Key { key, modifiers, .. } => Chord { place: gate.places.of(*modifiers, *key), ..chord },
                _ => chord,
            })
            .map_or(Step::Miss, Step::Wait)
    }

    /// Is this event a press of exactly this chord?
    ///
    /// Exactly, because egui's own `key_pressed` ignores modifiers entirely and
    /// its `consume_key` matches them *logically* — extra shift and alt are
    /// ignored, so a binding for `ctrl+d` swallows `ctrl+shift+d` and the chord
    /// that adds a modifier never gets to run.
    ///
    /// Shift that only served to type the character is no part of the chord:
    /// a German Ctrl+/ is Ctrl+Shift+7. See `typed_with`.
    ///
    /// `physical` is the second reading of a shifted press this map binds to
    /// nothing by what it typed: by where the key sits, since Shift made it
    /// type something else, or with that Shift counted. Never by where a
    /// letter sits, which is a different layout and keeps its own meaning.
    fn pressed(&self, event: &egui::Event, Chord { modifiers, key, place }: Chord, places: &Struck, physical: bool) -> bool {
        let egui::Event::Key {
            key: typed,
            physical_key,
            modifiers: held,
            pressed: true,
            ..
        } = event
        else {
            return false;
        };
        let at = places.of(*held, *typed);
        if !place.takes(at) {
            return false;
        }
        let meant = typed_with(*held, *typed, *physical_key);
        if !physical {
            return *typed == key && meant == modifiers;
        }
        let otherwise = match *typed == key {
            true => meant != *held,
            false => *physical_key == Some(key) && !is_letter(key) && !is_letter(*typed),
        };
        held.shift
            && *held == modifiers
            && otherwise
            && !self
                .bindings
                .iter()
                .any(|b| b.trigger == Trigger::Key(*typed) && meant == b.modifiers && b.place.takes(at))
    }
}

/// The modifiers a press means: without the Shift a layout needs to type a
/// character that takes none where chords are written for.
fn typed_with(held: Modifiers, typed: Key, physical: Option<Key>) -> Modifiers {
    let digit = |key: Key| matches!(key.name().as_bytes(), [b'0'..=b'9']);
    let bare = digit(typed)
        || matches!(
            typed,
            Key::Slash
                | Key::Backslash
                | Key::OpenBracket
                | Key::CloseBracket
                | Key::Semicolon
                | Key::Quote
                | Key::Comma
                | Key::Period
                | Key::Minus
                | Key::Equals
                | Key::Backtick
        );
    let by_shift = held.shift && bare && physical.is_some_and(|physical| physical != typed);
    Modifiers { shift: held.shift && !by_shift, ..held }
}

fn is_letter(key: Key) -> bool {
    matches!(key.name().as_bytes(), [b'A'..=b'Z'])
}

/// Whether a focused text field reads this chord as typing: a key with no
/// modifier but Shift, which only picks a letter's case. Escape and the
/// function keys type nothing and move nothing, so a field leaves them to us.
fn a_field_reads(Chord { modifiers, key, .. }: Chord) -> bool {
    if !(Modifiers { shift: false, ..modifiers }).is_none() {
        return false;
    }
    let function = key.name().strip_prefix('F').is_some_and(|n| n.parse::<u8>().is_ok());
    !function
        && !matches!(
            key,
            Key::Escape | Key::BrowserBack | Key::BrowserForward | Key::BrowserRefresh
        )
}

/// Whether an action edits the text or walks a caret through it — what is left
/// alone while the keyboard is in a field or the tree.
fn moves_the_text(action: &Action) -> bool {
    matches!(
        action,
        Action::Edit { .. }
            | Action::MoveCursor { .. }
            | Action::SelectAll { .. }
            | Action::InvertSelection { .. }
            | Action::Undo { .. }
            | Action::Redo { .. }
    )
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
    let chords: Vec<&str> = match &raw.keys {
        Keys::One(chord) => vec![chord],
        Keys::Sequence(chords) => chords.iter().map(String::as_str).collect(),
    };
    let Some((last, earlier)) = chords.split_last() else {
        return Err("no keys".into());
    };
    let (modifiers, trigger, place) = parse_chord(last)?;
    let key_only = |(modifiers, trigger, place)| match trigger {
        Trigger::Key(key) => Ok(Chord { modifiers, key, place }),
        _ => Err("a sequence is keys only".to_string()),
    };
    let prefix = earlier
        .iter()
        .map(|chord| parse_chord(chord).and_then(key_only))
        .collect::<Result<Vec<Chord>, String>>()?;
    if !prefix.is_empty() {
        key_only((modifiers, trigger, place))?;
    }
    let command = Command::parse(&raw.command.to_lowercase(), &raw.args)?;
    Ok(Binding {
        modifiers,
        trigger,
        place,
        command,
        prefix,
    })
}

/// `"primary+shift+p"` -> modifiers + trigger, and the place it asks for. `+` is both the separator and a
/// legal key, so `"ctrl++"` binds Ctrl and the plus key.
fn parse_chord(chord: &str) -> Result<(Modifiers, Trigger, Place), String> {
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
    let mut place = Place::ANYWHERE;
    for name in mods {
        let left = name.strip_prefix("left");
        let side = left.or_else(|| name.strip_prefix("right"));
        let modifier = match side.map_or(name.as_str(), |rest| rest.trim_start_matches('_')) {
            "primary" => PRIMARY,
            "ctrl" | "control" => CONTROL,
            "cmd" | "command" | "super" | "win" => CMD,
            "alt" | "option" => Modifiers::ALT,
            "shift" => Modifiers::SHIFT,
            _ => return Err(format!("unknown modifier `{name}`")),
        };
        modifiers = modifiers.plus(modifier);
        if side.is_some() {
            place = place.with(Place::side(modifier, left.is_none()));
        }
    }
    let trigger = match trigger.strip_prefix("keypad").or_else(|| trigger.strip_prefix("numpad")) {
        Some(name) => {
            place = place.with(Place::KEYPAD);
            Trigger::Key(keypad_key(name.trim_start_matches('_')).ok_or_else(|| format!("unknown key `{trigger}`"))?)
        }
        None => parse_trigger(trigger)?,
    };
    if place != Place::ANYWHERE && !matches!(trigger, Trigger::Key(_)) {
        return Err("only keys tell left from right".into());
    }
    Ok((modifiers, trigger, place))
}

fn parse_trigger(name: &str) -> Result<Trigger, String> {
    match name {
        "wheelup" | "wheel_up" | "scrollup" | "scroll_up" => return Ok(Trigger::WheelUp),
        "wheeldown" | "wheel_down" | "scrolldown" | "scroll_down" => {
            return Ok(Trigger::WheelDown)
        }
        "wheelleft" | "wheel_left" => return Ok(Trigger::WheelLeft),
        "wheelright" | "wheel_right" => return Ok(Trigger::WheelRight),
        "pinchin" | "pinch_in" => return Ok(Trigger::PinchIn),
        "pinchout" | "pinch_out" => return Ok(Trigger::PinchOut),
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

/// The `*` of the keypad, which egui has no key for, as `vendor/egui-winit` says it.
const MULTIPLY: Key = Key::F35;

fn keypad_key(name: &str) -> Option<Key> {
    key_from_name(match name {
        "add" => "plus",
        "subtract" => "minus",
        "divide" => "slash",
        "decimal" => "period",
        "multiply" | "*" => return Some(MULTIPLY),
        other => other,
    })
}

/// `Key::from_name` wants egui's spelling (`PageUp`, `Comma`); keymaps are
/// written in lower case, so any key's name is matched ignoring case, beside
/// the short spellings a human would use.
fn key_from_name(name: &str) -> Option<Key> {
    let name = match name {
        "esc" => "Escape",
        "del" => "Delete",
        "ins" => "Insert",
        "page_up" | "pgup" => "PageUp",
        "page_down" | "pgdn" => "PageDown",
        "equal" => "=",
        "return" => "Enter",
        "arrowup" => "Up",
        "arrowdown" => "Down",
        "arrowleft" => "Left",
        "arrowright" => "Right",
        other => other,
    };
    Key::from_name(name).or_else(|| Key::ALL.iter().copied().find(|key| key.name().eq_ignore_ascii_case(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chord that asks for no place.
    fn parse_chord(chord: &str) -> Result<(Modifiers, Trigger), String> {
        let (modifiers, trigger, place) = super::parse_chord(chord)?;
        assert_eq!(place, Place::ANYWHERE, "{chord}");
        Ok((modifiers, trigger))
    }

    /// What a text that cannot be read whole says of itself, for the maps it
    /// was laid over to stand.
    #[test]
    fn a_map_half_typed_is_told_from_one_bad_binding() {
        let mut map = Keymap::built_in(Layer::ALL[0]);
        let known = map.bindings().len();
        assert!(!map.extend_from_json("[{ \"keys\": ", "mine"));
        assert!(map.extend_from_json("[{ \"keys\": 3 }]", "mine"));
        assert_eq!((map.bindings().len(), map.errors.len()), (known, 2));
    }

    #[test]
    fn defaults_parse_cleanly() {
        let keymap = Keymap::default();
        assert!(keymap.errors.is_empty(), "{:?}", keymap.errors);
        assert!(keymap.has_wheel);
    }

    /// What a Mac keeps for itself never reaches a program, or hides it.
    #[cfg(target_os = "macos")]
    #[test]
    fn no_command_is_on_a_chord_the_system_takes() {
        let taken = [
            "cmd+space", "cmd+alt+space", "cmd+tab", "cmd+shift+tab", "cmd+`", "cmd+h", "cmd+alt+h", "cmd+alt+d", "cmd+alt+escape",
            "ctrl+cmd+q", "cmd+shift+q", "cmd+shift+3", "cmd+shift+4", "cmd+shift+5", "ctrl+left", "ctrl+right", "ctrl+up", "ctrl+down", "f11",
        ];
        for layer in Layer::ALL {
            let keymap = Keymap::built_in(layer);
            for chord in taken {
                let (modifiers, Trigger::Key(on)) = parse_chord(chord).unwrap() else { panic!("{chord}") };
                let runs = keymap.bindings().iter().rev().find(|bound| bound.struck() == Some(vec![(modifiers, on).into()])).map(|bound| &bound.command);
                assert!(matches!(runs, None | Some(Command::None)), "{chord} is {runs:?}");
            }
        }
    }

    /// The keys a Mac's own programs have for these.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_macs_own_chords_do_what_they_do_elsewhere() {
        let runs = |layer: Layer, chord: &str| {
            let (modifiers, Trigger::Key(on)) = parse_chord(chord).unwrap() else { panic!("{chord}") };
            fire(&Keymap::built_in(layer), &editing(), vec![key(on, on, modifiers)], &command::Target::None, false).0
        };
        assert!(matches!(runs(Layer::Main, "cmd+m").as_slice(), [Action::MinimizeWindow(_)]));
        assert!(matches!(runs(Layer::Main, "cmd+q").as_slice(), [Action::Quit]));
        let tree = Keymap::built_in(Layer::Tree);
        assert_eq!(shown(&tree, &Command::Delete), Some(Shortcut::of([(CMD, Key::Backspace)])));
    }

    /// The sidebar's pair the same way, and with the clicks it needs actually
    /// bound: the tree resolves a click by asking this map what it is, so a
    /// map with no `click` in it is a tree that cannot be selected in.
    #[test]
    fn the_trees_defaults_parse_cleanly() {
        let keymap = Keymap::built_in(crate::keymap::Layer::Tree);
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
        let mut keymap = Keymap::built_in(crate::keymap::Layer::Tree);
        keymap.extend_from_json(
            r#"[{ "keys": "primary+wheelup", "command": "adjust_zoom" },
                { "keys": "back", "command": "navigate_back" },
                { "keys": "primary+shift+delete", "command": "delete" }]"#,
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
             vendor/PATCH.md and the workflow in AGENTS.md"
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
        assert!(
            vendored.contains(r#"egui::Id::unique(("struck-at", self.viewport_id))"#) && vendored.contains("true => Some(egui::Key::F35)") && vendored.contains("fn side_of("),
            "the patch is not in force: the keypad and the sides of modifiers are not told apart — see vendor/PATCH.md"
        );
        assert!(
            vendored.contains("logical_key.or(by_place)") && vendored.contains("modifiers.shift = false;"),
            "the patch is not in force: Compose opens a menu, or Shift selects with Num Lock's arrows — see vendor/PATCH.md"
        );
        assert!(vendored.contains("WindowEvent::DroppedText(text, at)") && vendored.contains("takes-dropped-text"), "text dragged from another program is lost — see vendor/PATCH.md");
        assert!(vendored.contains(".with_accepts_first_mouse(false)"), "the click that brings a Mac's window forward moves the caret too — see vendor/PATCH.md");
        // What it goes by: logic run without a ui completes no pass.
        let undrawn = egui::Context::default().run_logic(&egui::RawInput::default(), |_| {});
        assert!(
            undrawn.platform_output.num_completed_passes == 0
                && vendored.contains("if num_completed_passes == 0 {\n            return;"),
            "the patch is not in force: what is being composed is lost when a frame is late — see vendor/PATCH.md"
        );
        assert!(
            vendored.contains("self.modifiers.mac_cmd = super_;"),
            "the patch is not in force: Super is dropped off a Mac, and `super+` \
             chords never fire — see vendor/PATCH.md"
        );
        assert!(
            vendored.contains("if self.control_click { egui::PointerButton::Secondary }"),
            "the patch is not in force: a Mac's Control-click is a left click — see vendor/PATCH.md"
        );
        assert!(
            vendored.contains(r#"egui::Id::unique(("native-window", self.viewport_id))"#),
            "the patch is not in force: no window knows its virtual desktop — see vendor/PATCH.md"
        );
        let clipboard = include_str!("../../vendor/egui-winit/src/clipboard.rs");
        assert!(
            clipboard.contains("self.not_copied = Some(err.to_string());")
                && vendored.contains(&format!("egui::Id::unique({:?})", crate::app::NOT_COPIED)),
            "the patch is not in force: a copy that failed says nothing — see vendor/PATCH.md"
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
        assert_eq!(bound(&keymap, PRIMARY, Key::V), Some(Command::Paste));
        assert_eq!(bound(&keymap, PRIMARY, Key::C), None);
        assert_eq!(bound(&keymap, PRIMARY, Key::X), None);
        for (modifiers, key) in [
            (Modifiers::SHIFT, Key::Insert),
            (PRIMARY, Key::Insert),
            (Modifiers::SHIFT, Key::Delete),
        ] {
            assert_eq!(bound(&keymap, modifiers, key), None, "{modifiers:?} {key:?}");
        }

        let tree = Keymap::built_in(crate::keymap::Layer::Tree);
        use crate::state::action::ClipOp;
        for (key, op) in [
            (Key::X, ClipOp::Cut),
            (Key::C, ClipOp::Copy),
            (Key::V, ClipOp::Paste),
        ] {
            assert_eq!(
                bound(&tree, PRIMARY, key),
                Some(Command::ClipboardFiles(op))
            );
        }
        assert_eq!(bound(&tree, Modifiers::SHIFT, Key::Insert), None);
    }

    /// A key that types something unbound is not the bound key that sits in
    /// its place on another layout: Dvorak's Ctrl+X (where QWERTY's B sits) is
    /// not Ctrl+B.
    #[test]
    fn another_layouts_key_keeps_its_own_meaning() {
        let keymap = Keymap::default();
        let press = vec![key(Key::X, Key::B, PRIMARY)];
        let (fired, left) = fire(&keymap, &AppState::default(), press.clone(), &command::Target::None, false);
        assert!(fired.is_empty(), "{}", fired.len());
        assert_eq!(left, press);
    }

    /// Every key egui names can be written in lower case, as a keymap is.
    #[test]
    fn every_key_is_reachable_by_its_name_in_lower_case() {
        for key in Key::ALL {
            assert_eq!(key_from_name(&key.name().to_lowercase()), Some(*key), "{}", key.name());
        }
        for (name, key) in [
            ("comma", Key::Comma),
            ("backtick", Key::Backtick),
            ("pgdn", Key::PageDown),
            ("f13", Key::F13),
            ("up", Key::ArrowUp),
            ("arrowleft", Key::ArrowLeft),
            ("return", Key::Enter),
            ("esc", Key::Escape),
            ("space", Key::Space),
            ("plus", Key::Plus),
            ("minus", Key::Minus),
            ("equals", Key::Equals),
            ("equal", Key::Equals),
        ] {
            assert_eq!(key_from_name(name), Some(key));
        }
    }

    #[test]
    fn chords() {
        assert_eq!(
            parse_chord("primary+shift+p").unwrap(),
            (PRIMARY.plus(Modifiers::SHIFT), Trigger::Key(Key::P))
        );
        assert_eq!(
            parse_chord("primary++").unwrap(),
            (PRIMARY, Trigger::Key(Key::Plus))
        );
        assert_eq!(
            parse_chord("PRIMARY+WheelDown").unwrap(),
            (PRIMARY, Trigger::WheelDown)
        );
        assert_eq!(
            parse_chord("f5").unwrap(),
            (Modifiers::NONE, Trigger::Key(Key::F5))
        );
        assert_eq!(
            parse_chord("primary+click").unwrap(),
            (
                PRIMARY,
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
            r#"[{ "keys": "primary+b", "command": "quit" }]"#,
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

    /// Two fingers on a trackpad are bound like the wheel, a tenth larger to a step.
    #[test]
    fn a_pinch_is_a_trigger() {
        let mut keymap = Keymap::built_in(Layer::Main);
        assert!(keymap.extend_from_json(include_str!("../../assets/shortcuts/mousemap-macos.json"), "mousemap-macos.json"));
        assert!(keymap.errors.is_empty(), "{:?}", keymap.errors);
        let state = AppState::default();
        let ctx = egui::Context::default();
        for (by, wanted) in [(1.05, 0.05), (0.98, -0.02)] {
            let input = egui::RawInput { events: vec![egui::Event::Zoom(by)], ..Default::default() };
            let mut actions = Vec::new();
            let _ = crate::testing::frame(&ctx, input, |ui| actions = keymap.dispatch_for(&state, ui.ctx(), &command::Target::None));
            assert!(matches!(actions.as_slice(), [Action::AdjustZoom(d)] if (d - wanted).abs() < 1e-4), "{by}");
        }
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
        let ctrl = PRIMARY;

        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::ModifiersChanged(ctrl));
        input.events.push(wheel(ctrl));
        let mut actions = Vec::new();
        let mut leftover = 0;
        let _ = crate::testing::frame(&ctx, input, |ui| {
            actions = keymap.dispatch_for(&state, ui.ctx(), &command::Target::None);
            leftover = ui.ctx().input(|i| {
                i.events.iter().filter(|e| matches!(e, egui::Event::MouseWheel { .. })).count()
            });
        });
        // On a Mac it scrolls.
        let zooms = cfg!(not(target_os = "macos"));
        assert_eq!(matches!(actions.as_slice(), [Action::AdjustZoom(d)] if *d > 0.0), zooms);
        assert_eq!(leftover, usize::from(!zooms), "consumed when it zooms");

        // Unmodified scrolling is left alone for the editor to handle.
        let mut input = egui::RawInput::default();
        input.events.push(wheel(Modifiers::NONE));
        let mut actions = Vec::new();
        let mut leftover = 0;
        let _ = crate::testing::frame(&ctx, input, |ui| {
            actions = keymap.dispatch_for(&state, ui.ctx(), &command::Target::None);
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

        // Alt alone types letters on a Mac, so its map asks for Control too.
        let alt = Modifiers {
            alt: true,
            ctrl: cfg!(target_os = "macos"),
            ..Modifiers::NONE
        };
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::ModifiersChanged(alt));
        // Typed in the same frame, before the chord: not the chord's to eat.
        input.events.push(egui::Event::Text("a".into()));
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
            actions = keymap.dispatch_for(&state, ui.ctx(), &command::Target::None);
            leftover = ui.ctx().input(|i| i.events.clone());
        });
        assert!(matches!(actions.as_slice(), [Action::ToggleWordWrap]));
        let texts: Vec<_> = leftover.iter().filter(|e| matches!(e, egui::Event::Text(_))).collect();
        assert_eq!(texts, [&egui::Event::Text("a".into())]);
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
            input.events.push(egui::Event::ModifiersChanged(PRIMARY));
            input.events.push(egui::Event::Key {
                key: Key::Delete,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: PRIMARY,
            });
            input
        };
        let fire = |ctx: &egui::Context, field: bool| {
            let mut actions = Vec::new();
            let _ = crate::testing::frame(ctx, press(), |ui| {
                actions = keymap.dispatch_for(&state, ui.ctx(), &command::Target::None);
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
        keymap.extend_from_json(r#"[{ "keys": "primary+o", "command": "open_file" }]"#, "test");
        let state = AppState::default();
        let ctx = egui::Context::default();

        let ctrl_shift = Modifiers {
            shift: true,
            ..PRIMARY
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
            actions = keymap.dispatch_for(&state, ui.ctx(), &command::Target::None);
        });
        assert!(matches!(actions.as_slice(), [Action::AddFolderDialog]));
    }

    #[test]
    fn bad_command_is_reported_not_fatal() {
        let mut keymap = Keymap::default();
        let before = keymap.bindings.len();
        keymap.extend_from_json(r#"[{ "keys": "primary+j", "command": "nope" }]"#, "test");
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
        let ctrl = keymap.click(PRIMARY, Button::Left, 1);
        assert_eq!(plain, Some(&Command::PlaceCursor));
        assert_eq!(ctrl, Some(&Command::AddCaret));
        assert_eq!(
            keymap.click(Modifiers::NONE, Button::Left, 2),
            Some(&Command::SelectWord { add: false })
        );
        // The modified double click adds a word rather than replacing — the
        // `add` argument is what makes it multi-caret, and it is a binding.
        assert_eq!(
            keymap.click(PRIMARY, Button::Left, 2),
            Some(&Command::SelectWord { add: true })
        );
        assert_eq!(
            keymap.click(PRIMARY, Button::Left, 3),
            Some(&Command::SelectLine { add: true })
        );
        // An unbound chord is silence rather than a fallback to some other
        // binding.
        assert_eq!(keymap.click(PRIMARY, Button::Middle, 1), None);
    }

    fn key(key: Key, physical: Key, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(physical),
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// One frame with these events, dispatched through `keymap` over `target`;
    /// a text field holds the keyboard when `field` says so. What it fired, and
    /// the key events left for the widgets.
    fn fire(
        keymap: &Keymap,
        state: &AppState,
        events: Vec<egui::Event>,
        target: &command::Target,
        field: bool,
    ) -> (Vec<Action>, Vec<egui::Event>) {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("field");
        if field {
            let _ = crate::testing::frame(&ctx, egui::RawInput::default(), |ui| {
                let mut text = String::new();
                ui.add(egui::TextEdit::singleline(&mut text).id(id)).request_focus();
            });
        }
        let input = egui::RawInput { events, ..Default::default() };
        let mut fired = Vec::new();
        let mut left = Vec::new();
        let _ = crate::testing::frame(&ctx, input, |ui| {
            fired = keymap.dispatch_for(state, ui.ctx(), target);
            left = ui.ctx().input(|i| {
                i.events.iter().filter(|e| matches!(e, egui::Event::Key { .. })).cloned().collect()
            });
            if field {
                let mut text = String::new();
                ui.add(egui::TextEdit::singleline(&mut text).id(id));
            }
        });
        (fired, left)
    }

    const LEFT_CTRL: Place = Place(1 << 1);
    const RIGHT_CTRL: Place = Place(1 << 2);

    /// The commands these bindings, over nothing, run for presses made at these places.
    fn struck_at(bindings: &str, presses: &[(Modifiers, Key, Place)]) -> Vec<Action> {
        let mut keymap = Keymap { bindings: Vec::new(), ..Keymap::default() };
        assert!(keymap.extend_from_json(bindings, "mine") && keymap.errors.is_empty(), "{:?}", keymap.errors);
        let (w, _rx) = crate::workers::Workers::new();
        let ctx = egui::Context::default();
        ctx.add_plugin(crate::ui::in_order::InOrder::default());
        let mut state = AppState::default();
        let mut events: Vec<egui::Event> = presses.iter().map(|(held, struck, _)| key(*struck, *struck, *held)).collect();
        // As the backend leaves them.
        let places: Vec<u16> = presses.iter().map(|(.., place)| place.0).collect();
        ctx.data_mut(|data| data.insert_temp(egui::Id::unique(("struck-at", egui::ViewportId::ROOT)), places));
        let mut all = Vec::new();
        for _ in 0..presses.len() + 1 {
            let input = egui::RawInput { events: std::mem::take(&mut events), ..Default::default() };
            let mut fired = Vec::new();
            let _ = crate::testing::frame(&ctx, input, |ui| fired = keymap.dispatch_for(&state, ui.ctx(), &command::Target::None));
            for action in fired {
                match action {
                    action @ Action::PendingKeys(..) => state.apply(action, &w),
                    action => all.push(action),
                }
            }
        }
        all
    }

    /// `n` for a new file and `w` for a new window, in the order they ran.
    fn ran(bindings: &str, presses: &[(Modifiers, Key, Place)]) -> String {
        let name = |action: &Action| match action {
            Action::NewFile => 'n',
            Action::NewWindow => 'w',
            _ => '?',
        };
        struck_at(bindings, presses).iter().map(name).collect()
    }

    #[test]
    fn the_keypad_is_bound_apart() {
        let there = Place::KEYPAD;
        let here = Place::ANYWHERE;
        let none = Modifiers::NONE;
        let both = r#"[{ "keys": "f5", "command": "new_file" }, { "keys": "keypad_enter", "command": "new_window" }]"#;
        assert_eq!(ran(both, &[(none, Key::Enter, there), (none, Key::Enter, here)]), "w");
        // Without a place either will do, and the later of two wins.
        let over = r#"[{ "keys": "ctrl+5", "command": "new_file" }, { "keys": "ctrl+numpad5", "command": "new_window" }]"#;
        let struck = [(CONTROL, Key::Num5, there), (CONTROL, Key::Num5, here), (CONTROL, Key::Num5, there)];
        assert_eq!(ran(over, &struck), "wnw", "in one slow frame, in their order");
        let under = r#"[{ "keys": "ctrl+numpad5", "command": "new_window" }, { "keys": "ctrl+5", "command": "new_file" }]"#;
        assert_eq!(ran(under, &struck), "nnn");
        // Taken out of the map there only.
        let freed = r#"[{ "keys": "ctrl+5", "command": "new_file" }, { "keys": "ctrl+keypad_5", "command": "none" }]"#;
        assert_eq!(ran(freed, &struck), "n");
        let again = r#"[{ "keys": "ctrl+keypad_5", "command": "none" }, { "keys": "ctrl+5", "command": "new_file" }]"#;
        assert_eq!(ran(again, &struck), "nnn");
    }

    #[test]
    fn each_of_a_pair_of_modifiers_is_bound_apart() {
        let j = |place| (CONTROL, Key::J, place);
        let map = r#"[{ "keys": "ctrl+j", "command": "new_file" }, { "keys": "right_ctrl+j", "command": "new_window" }]"#;
        assert_eq!(ran(map, &[j(LEFT_CTRL), j(RIGHT_CTRL)]), "nw");
        assert_eq!(ran(map, &[j(LEFT_CTRL.with(RIGHT_CTRL))]), "w", "both are held");
        assert_eq!(ran(map, &[j(Place::ANYWHERE)]), "n", "nobody says which");
        // The Shift is asked about too, or not.
        let shifted = r#"[{ "keys": "right_ctrl+shift+j", "command": "new_file" }]"#;
        let held = CONTROL.plus(Modifiers::SHIFT);
        let left_shift = Place(1 << 3);
        assert_eq!(ran(shifted, &[(held, Key::J, RIGHT_CTRL.with(left_shift)), (held, Key::J, LEFT_CTRL.with(left_shift))]), "n");
    }

    #[test]
    fn a_sequence_asks_for_places_too() {
        let map = r#"[
            { "keys": ["ctrl+k", "keypad_1"], "command": "new_file" },
            { "keys": ["right_ctrl+k", "2"], "command": "new_window" }
        ]"#;
        let k = |place| (CONTROL, Key::K, place);
        let digit = |key, place| (Modifiers::NONE, key, place);
        assert_eq!(ran(map, &[k(LEFT_CTRL), digit(Key::Num1, Place::KEYPAD)]), "n");
        assert_eq!(ran(map, &[k(LEFT_CTRL), digit(Key::Num1, Place::ANYWHERE)]), "");
        assert_eq!(ran(map, &[k(RIGHT_CTRL), digit(Key::Num2, Place::ANYWHERE)]), "w");
        assert_eq!(ran(map, &[k(RIGHT_CTRL), digit(Key::Num1, Place::KEYPAD)]), "n", "it is a Ctrl+K as well");
        assert_eq!(ran(map, &[k(LEFT_CTRL), digit(Key::Num2, Place::ANYWHERE)]), "");
    }

    #[test]
    fn places_are_read_and_shown() {
        let parsed = |chord| super::parse_chord(chord).unwrap();
        assert_eq!(parsed("left_ctrl+j"), (CONTROL, Trigger::Key(Key::J), LEFT_CTRL));
        assert_eq!(parsed("RightControl+j"), (CONTROL, Trigger::Key(Key::J), RIGHT_CTRL));
        assert_eq!(parsed("left_ctrl+right_ctrl+j").2, LEFT_CTRL.with(RIGHT_CTRL));
        for (name, key) in [("keypad_plus", Key::Plus), ("numpad_divide", Key::Slash), ("keypad7", Key::Num7), ("keypad_home", Key::Home), ("keypad_decimal", Key::Period), ("keypad_multiply", super::MULTIPLY), ("keypad_*", super::MULTIPLY)] {
            assert_eq!(parsed(name), (Modifiers::NONE, Trigger::Key(key), Place::KEYPAD), "{name}");
        }
        // The arrows are keys, not sides.
        assert_eq!(parsed("ctrl+left"), (CONTROL, Trigger::Key(Key::ArrowLeft), Place::ANYWHERE));
        for wrong in ["keypad", "keypad_click", "left+j", "right_ctrl+click", "left_alt+wheelup", "left_hyper+j"] {
            assert!(super::parse_chord(wrong).is_err(), "{wrong}");
        }
        let ctx = egui::Context::default();
        let shown = |chord| {
            let (modifiers, Trigger::Key(key), place) = parsed(chord) else { panic!("{chord}") };
            Chord { modifiers, key, place }.text(&ctx)
        };
        if !MAC {
            assert_eq!(shown("right_ctrl+shift+keypad_5"), "Right Ctrl+Shift+Keypad 5");
            assert_eq!(shown("ctrl+keypad_multiply"), "Ctrl+Keypad *");
            assert_eq!(shown("left_super+j"), "Left Super+J");
            assert_eq!(shown("ctrl+j"), "Ctrl+J");
        }
    }

    /// Beside a command: a chord taken over in one place still runs it.
    #[test]
    fn a_chord_taken_in_one_place_is_still_shown() {
        let mut keymap = Keymap { bindings: Vec::new(), ..Keymap::default() };
        keymap.extend_from_json(r#"[{ "keys": "ctrl+j", "command": "new_file" }, { "keys": "right_ctrl+j", "command": "new_window" }]"#, "mine");
        assert_eq!(shown(&keymap, &Command::NewFile), Some(Shortcut::of([(CONTROL, Key::J)])));
        keymap.extend_from_json(r#"[{ "keys": "ctrl+j", "command": "quit" }]"#, "mine");
        assert_eq!(shown(&keymap, &Command::NewFile), None);
        assert_eq!(shown(&keymap, &Command::NewWindow), None);
    }

    fn editing() -> AppState {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state
    }

    /// `none` takes the built-in binding away and leaves the key to what is
    /// under the map: on a Mac, Option+W has to type its ∑.
    #[test]
    fn none_unbinds_a_key() {
        let mut keymap = Keymap::default();
        keymap.extend_from_json(
            r#"[{ "keys": "primary+b", "command": "none" }, { "keys": "alt+w", "command": "none" }]"#,
            "test",
        );
        let press = vec![key(Key::B, Key::B, PRIMARY), key(Key::W, Key::W, Modifiers::ALT)];
        let (fired, left) = fire(&keymap, &AppState::default(), press.clone(), &command::Target::None, false);
        assert!(fired.is_empty(), "{}", fired.len());
        assert_eq!(left, press, "an unbound chord is not taken");
    }

    /// Control and the platform's shortcut key are one key off a Mac, and a
    /// Mac's ⌘ is named only where a Mac reads it.
    #[test]
    fn the_modifiers_are_the_platforms_keys() {
        let (primary, _) = parse_chord("primary+a").unwrap();
        let (ctrl, _) = parse_chord("ctrl+a").unwrap();
        let (cmd, _) = parse_chord("cmd+a").unwrap();
        assert_eq!(primary == ctrl, !MAC);
        assert_eq!(primary == cmd, MAC);
        let (both, _) = parse_chord("ctrl+primary+a").unwrap();
        assert_eq!(both == primary, !MAC);
    }

    /// Every platform's overlay parses wherever the tests run, since only one
    /// of them is compiled into a build.
    #[test]
    fn every_platforms_keymap_parses() {
        for (os, text) in [
            ("macos", include_str!("../../assets/shortcuts/keymap-macos.json")),
            ("macos tree", include_str!("../../assets/shortcuts/keymap-tree-macos.json")),
            ("macos palette", include_str!("../../assets/shortcuts/keymap-palette-macos.json")),
            ("linux", include_str!("../../assets/shortcuts/keymap-linux.json")),
            ("windows", include_str!("../../assets/shortcuts/keymap-windows.json")),
        ] {
            let mut keymap = Keymap::default();
            keymap.extend_from_json(text, os);
            assert!(keymap.errors.is_empty(), "{os}: {:?}", keymap.errors);
        }
    }

    /// Shift+/ types `?`, so `ctrl+shift+/` is matched by where the key sits —
    /// unless `?` itself is bound, which then is what the user meant.
    #[test]
    fn a_shifted_chord_is_matched_by_where_the_key_sits() {
        let ctrl_shift = PRIMARY.plus(Modifiers::SHIFT);
        let press = vec![key(Key::Questionmark, Key::Slash, ctrl_shift)];
        let mut keymap = Keymap::default();
        keymap.extend_from_json(r#"[{ "keys": "primary+shift+/", "command": "toggle_sidebar" }]"#, "test");
        let (fired, _) = fire(&keymap, &AppState::default(), press.clone(), &command::Target::None, false);
        assert!(matches!(fired.as_slice(), [Action::ToggleSidebar]), "{}", fired.len());

        keymap.extend_from_json(r#"[{ "keys": "primary+shift+?", "command": "toggle_fullscreen" }]"#, "test");
        let (fired, _) = fire(&keymap, &AppState::default(), press, &command::Target::None, false);
        assert!(matches!(fired.as_slice(), [Action::ToggleFullscreen(_)]), "{}", fired.len());
    }

    /// Where a character takes Shift, the chord is the character's, and one
    /// written with Shift as well is left for a map without the plain one.
    #[test]
    fn a_chord_is_its_character_on_any_layout() {
        let ctrl_shift = PRIMARY.plus(Modifiers::SHIFT);
        let state = AppState::default();
        let map = |json: &str| {
            let mut keymap = Keymap::default();
            keymap.extend_from_json(json, "test");
            assert!(keymap.errors.is_empty(), "{:?}", keymap.errors);
            keymap
        };
        let runs = |keymap: &Keymap, event| fire(keymap, &state, vec![event], &command::Target::None, false).0;
        let both = map(
            r#"[{ "keys": "primary+/", "command": "toggle_sidebar" },
                { "keys": "primary+shift+/", "command": "toggle_fullscreen" }]"#,
        );
        // German: / is Shift+7, and the key where a US keyboard has it is -.
        let german = key(Key::Slash, Key::Num7, ctrl_shift);
        assert!(matches!(runs(&both, german.clone()).as_slice(), [Action::ToggleSidebar]));
        assert!(matches!(runs(&both, key(Key::Slash, Key::Slash, ctrl_shift)).as_slice(), [Action::ToggleFullscreen(_)]));
        let shifted = map(
            r#"[{ "keys": "primary+/", "command": "none" },
                { "keys": "primary+shift+/", "command": "toggle_fullscreen" }]"#,
        );
        assert!(matches!(runs(&shifted, german).as_slice(), [Action::ToggleFullscreen(_)]));

        // French: the digits take Shift, on the keys that have them.
        let digit = map(r#"[{ "keys": "primary+shift+1", "command": "toggle_sidebar" }]"#);
        assert!(matches!(runs(&digit, key(Key::Num1, Key::Num1, ctrl_shift)).as_slice(), [Action::ToggleSidebar]));

        // A letter is the one typed, never the one a US keyboard has there.
        let letter = map(
            r#"[{ "keys": "primary+shift+u", "command": "none" },
                { "keys": "primary+shift+f", "command": "toggle_sidebar" }]"#,
        );
        assert!(runs(&letter, key(Key::U, Key::F, ctrl_shift)).is_empty());
        assert_eq!(runs(&letter, key(Key::F, Key::Y, ctrl_shift)).len(), 1);
    }

    /// Every default chord with Shift and a key whose shifted character egui
    /// names differently is still reachable on a US layout.
    #[test]
    fn every_shifted_default_is_reachable_on_a_us_layout() {
        let shifted = [
            (Key::Slash, Key::Questionmark),
            (Key::OpenBracket, Key::OpenCurlyBracket),
            (Key::CloseBracket, Key::CloseCurlyBracket),
            (Key::Backslash, Key::Pipe),
            (Key::Semicolon, Key::Colon),
            (Key::Equals, Key::Plus),
            (Key::Num1, Key::Exclamationmark),
        ];
        for layer in Layer::ALL {
            let keymap = Keymap::built_in(layer);
            for binding in &keymap.bindings {
                let Trigger::Key(bound) = binding.trigger else { continue };
                let Some((_, typed)) = shifted.iter().find(|(k, _)| *k == bound) else { continue };
                if !binding.modifiers.shift {
                    continue;
                }
                let event = key(*typed, bound, binding.modifiers);
                assert!(
                    keymap.pressed(&event, (binding.modifiers, bound).into(), &Struck::default(), false)
                        || keymap.pressed(&event, (binding.modifiers, bound).into(), &Struck::default(), true)
                        || keymap.bindings.iter().any(|b| b.trigger == Trigger::Key(*typed)),
                    "{layer:?}: {:?}+{bound:?} cannot be typed",
                    binding.modifiers
                );
            }
        }
    }

    /// A field owns the bare keys it reads, and not Escape or the function
    /// keys, which type nothing in it.
    #[test]
    fn a_field_leaves_escape_and_the_function_keys_to_the_map() {
        let mut keymap = Keymap::default();
        keymap.extend_from_json(
            r#"[{ "keys": "f3", "command": "toggle_sidebar" },
                { "keys": "home", "command": "toggle_fullscreen" }]"#,
            "test",
        );
        let state = AppState::default();
        let (fired, _) = fire(&keymap, &state, vec![key(Key::F3, Key::F3, Modifiers::NONE)], &command::Target::None, true);
        assert!(matches!(fired.as_slice(), [Action::ToggleSidebar]), "{}", fired.len());
        let (fired, left) =
            fire(&keymap, &state, vec![key(Key::Home, Key::Home, Modifiers::NONE)], &command::Target::None, true);
        assert!(fired.is_empty(), "{}", fired.len());
        assert_eq!(left.len(), 1, "Home is the field's");
    }

    /// The editor's own keys are bindings, matched with their modifiers
    /// exactly, and left to a field that has the keyboard.
    #[test]
    fn the_editors_keys_are_bindings() {
        use crate::state::tab::{EditOp, Motion};
        let keymap = Keymap::default();
        let state = editing();
        let none = command::Target::None;
        let one = |k: Key, m: Modifiers| fire(&keymap, &state, vec![key(k, k, m)], &none, false).0;
        let by_word = if cfg!(target_os = "macos") { Modifiers::ALT } else { PRIMARY };

        assert!(matches!(
            one(Key::ArrowLeft, Modifiers::NONE).as_slice(),
            [Action::MoveCursor { motion: Motion::Left, extend: false, .. }]
        ));
        assert!(matches!(
            one(Key::ArrowRight, by_word.plus(Modifiers::SHIFT)).as_slice(),
            [Action::MoveCursor { motion: Motion::WordRight, extend: true, .. }]
        ));
        assert!(matches!(
            one(Key::End, PRIMARY).as_slice(),
            [Action::MoveCursor { motion: Motion::DocEnd, extend: false, .. }]
        ));
        assert!(matches!(
            one(Key::Backspace, Modifiers::NONE).as_slice(),
            [Action::Edit { op: EditOp::Backspace, .. }]
        ));
        assert!(matches!(one(Key::Z, PRIMARY).as_slice(), [Action::Undo { .. }]));
        // A modifier nothing binds is not the key without it.
        assert!(one(Key::Backspace, PRIMARY.plus(Modifiers::ALT).plus(Modifiers::SHIFT)).is_empty());

        // In a field, Shift+Left selects in the field and not in the text.
        let (fired, left) = fire(
            &keymap,
            &state,
            vec![key(Key::ArrowLeft, Key::ArrowLeft, Modifiers::SHIFT)],
            &none,
            true,
        );
        assert!(fired.is_empty(), "{}", fired.len());
        assert_eq!(left.len(), 1);
    }

    /// The chord shown beside a command is the one that runs it: the latest,
    /// and none at all once a later binding takes it for something else.
    #[test]
    fn the_chord_shown_is_the_one_that_runs_it() {
        let mut keymap = Keymap::default();
        assert_eq!(
            shown(&keymap, &Command::CommandPalette),
            Some(Shortcut::of([(PRIMARY | Modifiers::SHIFT, Key::P)]))
        );
        assert_eq!(
            shown(&keymap, &Command::GotoAnything { prefix: String::new() }),
            Some(Shortcut::of([(PRIMARY, Key::P)]))
        );
        assert!(shown(&keymap, &Command::ToggleSidebar).is_some());
        keymap.extend_from_json(r#"[{ "keys": "primary+b", "command": "quit" }]"#, "test");
        assert_eq!(shown(&keymap, &Command::ToggleSidebar), None);
        assert_eq!(
            shown(&keymap, &Command::Quit),
            Some(Shortcut::of([(PRIMARY, Key::B)]))
        );
    }

    /// A tree row shows the main map's chord for what the tree's map leaves
    /// to it, and not one the tree's map takes for something else.
    #[test]
    fn a_row_shows_the_chord_that_falls_through_to_it() {
        let mut keymaps = Keymaps::default();
        let row = command::Target::Selection;
        let save = Some(Shortcut::of([(PRIMARY, Key::S)]));
        assert_eq!(keymaps.chord_for(&Command::Save, &row), save);
        keymaps.maps[Layer::Tree as usize].extend_from_json(r#"[{ "keys": ["primary+s", "x"], "command": "rename" }]"#, "test");
        assert_eq!(keymaps.chord_for(&Command::Save, &row), None, "a sequence of the tree's starts there");
        let mut keymaps = Keymaps::default();
        keymaps.maps[Layer::Tree as usize].extend_from_json(r#"[{ "keys": "primary+s", "command": "rename" }]"#, "test");
        assert_eq!(keymaps.chord_for(&Command::Save, &row), None);
    }

    /// Dispatching for some actions only leaves every other chord where it was.
    #[test]
    fn a_chord_not_wanted_is_left_in_the_input() {
        let keymap = Keymap::default();
        let ctx = egui::Context::default();
        let state = AppState::default();
        let press = vec![
            key(Key::B, Key::B, PRIMARY),
            key(Key::Num0, Key::Num0, PRIMARY),
        ];
        let mut fired = Vec::new();
        let mut left = Vec::new();
        let input = egui::RawInput { events: press, ..Default::default() };
        let _ = crate::testing::frame(&ctx, input, |ui| {
            fired = keymap.dispatch_only(&state, ui.ctx(), &command::Target::None, |a| {
                matches!(a, Action::SetZoom(_))
            });
            left = ui.ctx().input(|i| i.events.clone());
        });
        assert!(matches!(fired.as_slice(), [Action::SetZoom(_)]));
        assert_eq!(left, [key(Key::B, Key::B, PRIMARY)]);
    }

    /// A field reads Shift+letter as a capital, so a map binding it waits.
    #[test]
    fn a_shifted_letter_is_left_to_a_focused_field() {
        let mut keymap = Keymap::default();
        keymap.extend_from_json(r#"[{ "keys": "shift+a", "command": "toggle_sidebar" }]"#, "test");
        let press = || vec![key(Key::A, Key::A, Modifiers::SHIFT)];
        let state = AppState::default();
        let none = command::Target::None;
        assert!(fire(&keymap, &state, press(), &none, true).0.is_empty());
        assert!(!fire(&keymap, &state, press(), &none, false).0.is_empty());
    }

    /// What a map shows beside a command.
    fn shown(keymap: &Keymap, command: &Command) -> Option<Shortcut> {
        keymap.struck_for(command).map(Shortcut::of)
    }

    /// A mistyped entry is reported and skipped; the rest of the file stands.
    #[test]
    fn a_bad_entry_costs_only_itself() {
        let mut keymap = Keymap::default();
        keymap.extend_from_json(
            r#"[{ "keys": 5, "command": "quit" },
                { "keys": "primary+j" },
                { "keys": "primary+b", "command": "quit" }]"#,
            "test",
        );
        assert_eq!(keymap.errors.len(), 2, "{:?}", keymap.errors);
        assert!(keymap.errors[0].contains("a chord, or a list of chords"), "{:?}", keymap.errors);
        assert_eq!(shown(&keymap, &Command::Quit), Some(Shortcut::of([(PRIMARY, Key::B)])));
    }

    /// A map with `primary+k primary+u` toggling the sidebar.
    fn with_sequence() -> Keymap {
        let mut keymap = Keymap::default();
        keymap.extend_from_json(r#"[{ "keys": ["primary+k", "primary+u"], "command": "toggle_sidebar" }]"#, "test");
        assert!(keymap.errors.is_empty(), "{:?}", keymap.errors);
        keymap
    }

    /// A state whose window has these chords of a sequence struck.
    fn waiting(keys: Vec<Chord>) -> AppState {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let id = state.win().id;
        state.apply(Action::PendingKeys(id, keys), &w);
        state
    }

    #[test]
    fn a_sequence_is_keys_only() {
        let mut keymap = Keymap::default();
        keymap.extend_from_json(r#"[{ "keys": ["primary+k", "click"], "command": "toggle_sidebar" },
                                    { "keys": ["wheelup", "a"], "command": "toggle_sidebar" }]"#, "test");
        assert_eq!(keymap.errors.len(), 2, "{:?}", keymap.errors);
    }

    /// The first chord waits, and beats the single binding it shares a key with.
    #[test]
    fn a_sequences_first_chord_waits() {
        let keymap = with_sequence();
        let press = vec![key(Key::K, Key::K, PRIMARY)];
        let (fired, left) = fire(&keymap, &waiting(Vec::new()), press, &command::Target::None, false);
        assert!(left.is_empty(), "{left:?}");
        assert!(matches!(fired.as_slice(), [Action::PendingKeys(_, keys)] if keys == &[Chord::from((PRIMARY, Key::K))]));
    }

    #[test]
    fn the_next_chord_ends_the_sequence() {
        let keymap = with_sequence();
        let state = waiting(vec![(PRIMARY, Key::K).into()]);
        let (fired, left) = fire(&keymap, &state, vec![key(Key::U, Key::U, PRIMARY)], &command::Target::None, false);
        assert!(left.is_empty(), "{left:?}");
        assert!(matches!(fired.as_slice(), [Action::ToggleSidebar, Action::PendingKeys(_, keys)] if keys.is_empty()));
    }

    /// A key that completes nothing ends the wait and runs nothing, not even
    /// what it is bound to alone.
    #[test]
    fn a_key_that_completes_nothing_ends_the_wait() {
        let keymap = with_sequence();
        let state = waiting(vec![(PRIMARY, Key::K).into()]);
        let (fired, left) = fire(&keymap, &state, vec![key(Key::B, Key::B, PRIMARY)], &command::Target::None, false);
        assert!(left.is_empty(), "{left:?}");
        assert!(matches!(fired.as_slice(), [Action::PendingKeys(_, keys)] if keys.is_empty()));
    }

    /// A bare second chord is consumed with the character it typed.
    #[test]
    fn a_bare_second_chord_types_nothing() {
        let mut keymap = Keymap::default();
        keymap.extend_from_json(r#"[{ "keys": ["primary+k", "u"], "command": "toggle_sidebar" }]"#, "test");
        let state = waiting(vec![(PRIMARY, Key::K).into()]);
        let ctx = egui::Context::default();
        let events = vec![key(Key::U, Key::U, Modifiers::NONE), egui::Event::Text("u".into())];
        let mut fired = Vec::new();
        let mut left = Vec::new();
        let _ = crate::testing::frame(&ctx, egui::RawInput { events, ..Default::default() }, |ui| {
            fired = keymap.dispatch_for(&state, ui.ctx(), &command::Target::None);
            left = ui.ctx().input(|i| i.events.clone());
        });
        assert!(left.is_empty(), "{left:?}");
        assert!(matches!(fired.first(), Some(Action::ToggleSidebar)));
    }

    /// A map that holds nothing of a sequence under way leaves its keys to the
    /// main map, and does not read them as its own chords either.
    #[test]
    fn another_maps_sequence_is_left_to_it() {
        let tree = Keymap::built_in(Layer::Tree);
        let state = waiting(vec![(PRIMARY, Key::K).into()]);
        let press = vec![key(Key::ArrowDown, Key::ArrowDown, Modifiers::NONE)];
        let (fired, left) = fire(&tree, &state, press.clone(), &command::Target::Selection, false);
        assert!(fired.is_empty(), "{}", fired.len());
        assert_eq!(left, press);
    }

    /// A surface's map ends a sequence of its own, rather than leaving its
    /// last key to the main map.
    #[test]
    fn a_surfaces_sequence_ends_there() {
        let mut tree = Keymap::built_in(Layer::Tree);
        tree.extend_from_json(r#"[{ "keys": ["primary+k", "primary+u"], "command": "toggle_sidebar" }]"#, "test");
        let state = waiting(vec![(PRIMARY, Key::K).into()]);
        let (fired, left) = fire(&tree, &state, vec![key(Key::U, Key::U, PRIMARY)], &command::Target::Selection, false);
        assert!(left.is_empty(), "{left:?}");
        assert!(matches!(fired.as_slice(), [Action::ToggleSidebar, Action::PendingKeys(_, keys)] if keys.is_empty()));
    }

    /// The first chord held down repeats; that is not the next chord.
    #[test]
    fn a_held_chord_repeating_keeps_the_wait() {
        let keymap = with_sequence();
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        // One context, so egui sees K still down and calls the second press a repeat.
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let input = egui::RawInput { events: vec![key(Key::K, Key::K, PRIMARY)], ..Default::default() };
            let mut fired = Vec::new();
            let _ = crate::testing::frame(&ctx, input, |ui| fired = keymap.dispatch_for(&state, ui.ctx(), &command::Target::None));
            for action in fired {
                state.apply(action, &w);
            }
        }
        assert_eq!(state.win().pending_keys, [Chord::from((PRIMARY, Key::K))]);
    }

    /// A field keeps the keys it types, so a sequence cannot start on one there.
    #[test]
    fn a_bare_first_chord_is_left_to_a_field() {
        let mut keymap = Keymap::default();
        keymap.extend_from_json(r#"[{ "keys": ["g", "g"], "command": "toggle_sidebar" }]"#, "test");
        let press = || vec![key(Key::G, Key::G, Modifiers::NONE)];
        let state = waiting(Vec::new());
        let none = command::Target::None;
        let (fired, left) = fire(&keymap, &state, press(), &none, true);
        assert!(fired.is_empty() && left == press(), "{left:?}");
        let (fired, _) = fire(&keymap, &state, press(), &none, false);
        assert!(matches!(fired.as_slice(), [Action::PendingKeys(..)]));
    }

    #[test]
    fn a_sequence_is_shown_chord_by_chord() {
        let keymap = with_sequence();
        let sequence = shown(&keymap, &Command::ToggleSidebar).unwrap();
        assert_eq!(sequence, Shortcut::of([(PRIMARY, Key::K), (PRIMARY, Key::U)]));
        // And Ctrl+K alone no longer runs what it was bound to, so it is not shown.
        assert_eq!(shown(&keymap, &Command::SelectOccurrence(crate::state::tab::Occurrence::Skip)), None);
    }

    /// The palette's keys are its map's, and mean nothing while it is down.
    #[test]
    fn the_palette_walks_and_answers_through_its_map() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let keymap = Keymap::built_in(Layer::Palette);
        let none = command::Target::None;
        let down = || vec![key(Key::ArrowDown, Key::ArrowDown, Modifiers::NONE)];
        assert!(fire(&keymap, &state, down(), &none, false).0.is_empty());

        state.apply(Action::OpenPalette(crate::state::palette::Kind::Command), &w);
        let (fired, _) = fire(&keymap, &state, down(), &none, true);
        assert!(matches!(fired.as_slice(), [Action::MovePaletteSelection { by: 1 }]), "{}", fired.len());
        let (fired, _) =
            fire(&keymap, &state, vec![key(Key::Enter, Key::Enter, Modifiers::NONE)], &none, true);
        assert!(matches!(fired.as_slice(), [Action::AcceptPalette(None)]), "{}", fired.len());
    }

    /// The find row's history is about the question: Up walks it from the
    /// query field and is left to the replacement box.
    #[test]
    fn the_find_rows_history_belongs_to_the_query_field() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = editing();
        let find = Command::FindInFile.to_action(&state).expect("a file to search");
        state.apply(find, &w);
        let keymap = Keymap::built_in(Layer::Field);
        let up = || vec![key(Key::ArrowUp, Key::ArrowUp, Modifiers::NONE)];
        let (fired, _) = fire(&keymap, &state, up(), &command::Target::Question, true);
        assert!(matches!(fired.as_slice(), [Action::ShelfHistory { older: true, .. }]), "{}", fired.len());
        let (fired, left) = fire(&keymap, &state, up(), &command::Target::Beside, true);
        assert!(fired.is_empty(), "{}", fired.len());
        assert_eq!(left.len(), 1);
    }
}
