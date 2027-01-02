//! The user folder: one directory holding everything the editor reads that the
//! user owns, sorted into one folder per question it answers — `settings/` how
//! the editor behaves, `theme/` how it looks and the colours it is drawn in,
//! `shortcuts/` and `menus/` what an input means, `session/` where you were.
//!
//! The defaults are built into the binary and never copied out: a file of the
//! user's holds only what they changed, read over the built-in answers, so a
//! default that changes in a later build reaches them. Each built-in file is
//! the documentation, shown read-only by "Default …" in the palette.
//!
//! **The editor is portable.** Everything it keeps lives beside the binary —
//! `<the folder the executable is in>/user`, `…/servers`, `…/run` — so an
//! install is one directory you can move to another disk, copy to another
//! machine or delete, and nothing of the editor's is left anywhere else.
//! Location, in order: `$MURCI_USER_DIR`, else beside the executable when
//! that folder can be written to, else the platform's config directory —
//! `%APPDATA%\murci`, `$XDG_CONFIG_HOME/murci`,
//! `~/.config/murci` — for the case where it cannot, which is a binary
//! in `/usr/bin` put there by a package manager.
//! Every function here touches the filesystem, so none of them may be called
//! from the UI thread — dispatch through the fs worker or a one-shot thread.

pub mod colors;
pub mod editor_config;
pub mod external;
pub mod find;
pub mod folders;
pub mod highlights;
pub mod format;
pub mod git;
pub mod jsonc;
pub mod language_tool;
pub mod lsp;
pub mod menus;
pub mod places;
pub mod color_scheme;
pub mod session;
pub mod settings;
pub mod theme;
pub mod undo;

use std::path::{Path, PathBuf};

/// The platform a map overlay is named for, as a literal so paths can be `concat!`ed.
#[cfg(target_os = "macos")]
macro_rules! os {
    () => {
        "macos"
    };
    (name) => {
        "macOS"
    };
}
#[cfg(target_os = "windows")]
macro_rules! os {
    () => {
        "windows"
    };
    (name) => {
        "Windows"
    };
}
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
macro_rules! os {
    () => {
        "linux"
    };
    (name) => {
        "Linux"
    };
}

/// The built-in maps. Also what gets written into a fresh user folder.
pub const DEFAULT_KEYMAP: &str = include_str!("../../assets/shortcuts/keymap.json");
pub const DEFAULT_MOUSEMAP: &str = include_str!("../../assets/shortcuts/mousemap.json");
/// And the sidebar's, which are a map of their own: the same grammar and the
/// same commands, read only while the file tree has the keyboard.
pub const DEFAULT_KEYMAP_TREE: &str = include_str!("../../assets/shortcuts/keymap-tree.json");
pub const DEFAULT_MOUSEMAP_TREE: &str = include_str!("../../assets/shortcuts/mousemap-tree.json");
/// The palette's and the find row's: what a key means in the field they type in.
pub const DEFAULT_KEYMAP_PALETTE: &str = include_str!("../../assets/shortcuts/keymap-palette.json");
pub const DEFAULT_KEYMAP_FIELD: &str = include_str!("../../assets/shortcuts/keymap-field.json");
/// What this platform's keys mean that the others' do not, read over the
/// shared map: ⌘ moves by lines on a Mac, and Option types.
#[cfg(target_os = "macos")]
pub const DEFAULT_MOUSEMAP_OS: &str = include_str!("../../assets/shortcuts/mousemap-macos.json");
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_MOUSEMAP_OS: &str = crate::keymap::NO_OVERLAY;
pub const DEFAULT_KEYMAP_OS: &str = include_str!(concat!("../../assets/shortcuts/keymap-", os!(), ".json"));
/// And in the file tree, where only a Mac's differ.
#[cfg(target_os = "macos")]
pub const DEFAULT_KEYMAP_TREE_OS: &str = include_str!("../../assets/shortcuts/keymap-tree-macos.json");
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_KEYMAP_TREE_OS: &str = crate::keymap::NO_OVERLAY;
/// And in the palette, the same.
#[cfg(target_os = "macos")]
pub const DEFAULT_KEYMAP_PALETTE_OS: &str = include_str!("../../assets/shortcuts/keymap-palette-macos.json");
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_KEYMAP_PALETTE_OS: &str = crate::keymap::NO_OVERLAY;

/// What the editor does, as opposed to what it looks like: `settings/` holds
/// the preferences and the prose checker's configuration, both of them answers
/// to "how should it behave".
///
/// Two files, because there are two questions: `settings.json` is the
/// *application* — the window, the sidebar, the pointer, what the desktop is
/// asked to do — and `editor.json` is the *code*: what the text view draws,
/// how it draws it, and what typing in it does. One struct behind both, so
/// nothing in the program has to know which file an answer came from.
pub const SETTINGS: &str = "settings/settings.json";
pub const EDITOR: &str = "settings/editor.json";
/// The same two for one system, read after them.
pub const SETTINGS_OS: &str = concat!("settings/settings-", os!(), ".json");
pub const EDITOR_OS: &str = concat!("settings/editor-", os!(), ".json");
/// What it looks like: the geometry in one file, the colours of the interface
/// in the other. One folder, because a look is the two of them together — you
/// tune the gaps and you pick the colours in the same sitting.
///
/// Neither of them is the colour of the *code* or of the page it is on: that
/// is a color scheme in `color-schemes/`, which is Sublime's division between
/// a color scheme and a theme.
pub const THEME: &str = "theme/theme.json";
pub const COLORS: &str = "theme/colors.json";
/// The same colours for the light mode.
pub const COLORS_LIGHT: &str = "theme/colors-light.json";
/// The two maps live together, because they are one question — what an input
/// means — asked of two devices.
pub const KEYMAP: &str = "shortcuts/keymap.json";
pub const MOUSEMAP: &str = "shortcuts/mousemap.json";
/// The sidebar's two, named for what they are the map *of*. A separate pair
/// rather than a section inside the others, because a chord in them is not a
/// chord anywhere else: Down is a row here and a line there, and a file you
/// can read end to end is the only way to see which is which.
pub const KEYMAP_TREE: &str = "shortcuts/keymap-tree.json";
pub const MOUSEMAP_TREE: &str = "shortcuts/mousemap-tree.json";
pub const KEYMAP_PALETTE: &str = "shortcuts/keymap-palette.json";
pub const KEYMAP_FIELD: &str = "shortcuts/keymap-field.json";
/// Each map's overlay for this platform, read after the shared one: what the
/// keys mean only here. Few have a built-in one.
pub const KEYMAP_OS: &str = concat!("shortcuts/keymap-", os!(), ".json");
pub const MOUSEMAP_OS: &str = concat!("shortcuts/mousemap-", os!(), ".json");
pub const KEYMAP_TREE_OS: &str = concat!("shortcuts/keymap-tree-", os!(), ".json");
pub const MOUSEMAP_TREE_OS: &str = concat!("shortcuts/mousemap-tree-", os!(), ".json");
pub const KEYMAP_PALETTE_OS: &str = concat!("shortcuts/keymap-palette-", os!(), ".json");
pub const KEYMAP_FIELD_OS: &str = concat!("shortcuts/keymap-field-", os!(), ".json");
/// What the platform is called in a caption.
pub const OS_NAME: &str = os!(name);
/// Where you were, rather than what you chose: `session/` holds what was open,
/// where you were in files that no longer are, and the folders you work in.
/// None of it is a default of ours — it is what the editor accumulated.
pub const SESSION: &str = "session/session.json";
/// Where the user drops `.sublime-syntax` files of their own. A folder rather
/// than a file, so adding a language is copying something in.
pub const SYNTAXES_README: &str = "syntaxes/README.md";
pub const SYNTAXES_DIR: &str = "syntaxes";
pub const SESSION_DIR: &str = "session";
const MENUS_DIR: &str = "menus";
/// Fonts the user drops in, the way they drop in schemes and syntaxes. Named
/// by `settings.json`; a name nothing answers to leaves the built-in font in
/// force rather than being an error, because the editor still has to be
/// readable enough to fix the typo.
pub const FONTS_DIR: &str = "fonts";
/// The note that makes the folder exist and says what to put in it.
pub const FONTS_README: &str = "fonts/README.md";

/// How a file of ours begins in the user folder, which is only ever when the
/// user asks to edit it: the defaults live in the binary, never copied out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Start {
    /// Read over the built-in answers, so it starts holding none of them: a
    /// default that changes in a later build then reaches everyone who did
    /// not change that answer. The text is the empty value, `{}` or `[]`.
    Over(&'static str),
    /// Replaces the built-in file when present (a menu), so editing has to
    /// start from a copy of it.
    Copy,
}

/// One file the editor answers for: where it goes in the user folder, the
/// built-in text it is read over, and what the palette calls it.
pub struct BuiltIn {
    pub name: &'static str,
    pub text: &'static str,
    pub caption: &'static str,
    pub start: Start,
}

impl BuiltIn {
    /// What the user's own copy holds when it is first made. An empty one
    /// says, in its one comment, where the built-in answers can be read.
    pub fn first_text(&self) -> String {
        match self.start {
            Start::Copy => self.text.to_string(),
            Start::Over(empty) => format!("{}{empty}\n", self.header()),
        }
    }

    /// The line atop a file read over the built-in answers, saying so.
    pub fn header(&self) -> String {
        // The lists are the maps, where taking a built-in chord away is a binding too.
        let unbind = match self.start == LIST {
            true => " A chord bound to \"none\" is unbound.",
            false => "",
        };
        format!(
            "// Only what differs from the built-in answers, which this is read over.{unbind} \
             Every answer and what it does: \"Default {}\" in the palette.\n",
            self.caption
        )
    }
}

/// A file that is only for what the user says in it.
const NO_ANSWERS: &str = "{\n}\n";
const OBJECT: Start = Start::Over("{\n}");
const LIST: Start = Start::Over("[\n]");

/// Every file of ours with a built-in answer. `assets/` is laid out as the user
/// folder is, so each sits at the path its user copy would have.
pub const BUILT_IN: &[BuiltIn] = &[
    BuiltIn { name: SETTINGS, text: settings::DEFAULT_SETTINGS, caption: "Settings", start: OBJECT },
    BuiltIn { name: EDITOR, text: settings::DEFAULT_EDITOR, caption: "Editor Settings", start: OBJECT },
    BuiltIn { name: SETTINGS_OS, text: NO_ANSWERS, caption: concat!("Settings (", os!(name), ")"), start: OBJECT },
    BuiltIn { name: EDITOR_OS, text: NO_ANSWERS, caption: concat!("Editor Settings (", os!(name), ")"), start: OBJECT },
    BuiltIn { name: THEME, text: theme::DEFAULT_THEME, caption: "Theme", start: OBJECT },
    BuiltIn { name: COLORS, text: colors::DEFAULT_COLORS, caption: "Window Colors", start: OBJECT },
    BuiltIn { name: COLORS_LIGHT, text: colors::DEFAULT_COLORS_LIGHT, caption: "Window Colors (Light)", start: OBJECT },
    BuiltIn { name: language_tool::LANGUAGE_TOOL, text: language_tool::DEFAULT_LANGUAGE_TOOL, caption: "Prose Checker Settings", start: OBJECT },
    BuiltIn { name: lsp::LSP, text: lsp::DEFAULT_LSP, caption: "Language Server Settings", start: OBJECT },
    BuiltIn { name: git::GIT, text: git::DEFAULT_GIT, caption: "Git Settings", start: OBJECT },
    BuiltIn { name: find::FIND, text: find::DEFAULT_FIND, caption: "Find Settings", start: OBJECT },
    BuiltIn { name: format::FORMAT, text: format::DEFAULT_FORMAT, caption: "Format Settings", start: OBJECT },
    BuiltIn { name: external::EXTERNAL, text: external::DEFAULT_EXTERNAL, caption: "External Downloads", start: OBJECT },
    BuiltIn { name: KEYMAP, text: DEFAULT_KEYMAP, caption: "Keymap", start: LIST },
    BuiltIn { name: MOUSEMAP, text: DEFAULT_MOUSEMAP, caption: "Mousemap", start: LIST },
    BuiltIn { name: KEYMAP_TREE, text: DEFAULT_KEYMAP_TREE, caption: "File Tree Keymap", start: LIST },
    BuiltIn { name: MOUSEMAP_TREE, text: DEFAULT_MOUSEMAP_TREE, caption: "File Tree Mousemap", start: LIST },
    BuiltIn { name: KEYMAP_PALETTE, text: DEFAULT_KEYMAP_PALETTE, caption: "Palette Keymap", start: LIST },
    BuiltIn { name: KEYMAP_FIELD, text: DEFAULT_KEYMAP_FIELD, caption: "Find Field Keymap", start: LIST },
    BuiltIn { name: KEYMAP_OS, text: DEFAULT_KEYMAP_OS, caption: concat!("Keymap (", os!(name), ")"), start: LIST },
    #[cfg(target_os = "macos")]
    BuiltIn { name: MOUSEMAP_OS, text: DEFAULT_MOUSEMAP_OS, caption: concat!("Mousemap (", os!(name), ")"), start: LIST },
    #[cfg(target_os = "macos")]
    BuiltIn { name: KEYMAP_TREE_OS, text: DEFAULT_KEYMAP_TREE_OS, caption: concat!("File Tree Keymap (", os!(name), ")"), start: LIST },
    #[cfg(target_os = "macos")]
    BuiltIn { name: KEYMAP_PALETTE_OS, text: DEFAULT_KEYMAP_PALETTE_OS, caption: concat!("Palette Keymap (", os!(name), ")"), start: LIST },
    BuiltIn { name: menus::MenuId::Tab.file_name(), text: menus::MenuId::Tab.default_json(), caption: "Tab Menu", start: Start::Copy },
    BuiltIn { name: menus::MenuId::Editor.file_name(), text: menus::MenuId::Editor.default_json(), caption: "Editor Menu", start: Start::Copy },
    BuiltIn { name: menus::MenuId::Tree.file_name(), text: menus::MenuId::Tree.default_json(), caption: "File Tree Menu", start: Start::Copy },
    BuiltIn { name: menus::MenuId::Widget.file_name(), text: menus::MenuId::Widget.default_json(), caption: "Widget Menu", start: Start::Copy },
    BuiltIn { name: menus::MenuId::Status.file_name(), text: menus::MenuId::Status.default_json(), caption: "Status Line Menu", start: Start::Copy },
    BuiltIn { name: menus::MenuId::Order.file_name(), text: menus::MenuId::Order.default_json(), caption: "File Tree Order Menu", start: Start::Copy },
    BuiltIn { name: menus::MenuId::Field.file_name(), text: menus::MenuId::Field.default_json(), caption: "Input Menu", start: Start::Copy },
    BuiltIn { name: menus::GIT, text: menus::DEFAULT_GIT, caption: "Git Menu", start: Start::Copy },
    BuiltIn { name: menus::LSP, text: menus::DEFAULT_LSP, caption: "Language Server Menu", start: Start::Copy },
];

/// The built-in answer for one of our files, by its name in the user folder.
pub fn built_in(name: &str) -> Option<&'static BuiltIn> {
    BUILT_IN.iter().find(|file| file.name == name)
}

/// The folders made when the user folder is, each with the note that says
/// what to put in it. Written only into a folder made just now, so a note the
/// user deleted stays deleted.
const DROP_INS: &[(&str, &str)] = &[
    (SYNTAXES_README, include_str!("../../assets/syntaxes/README.md")),
    (color_scheme::README, include_str!("../../assets/color-schemes/README.md")),
    (FONTS_README, include_str!("../../assets/fonts/README.md")),
];

/// Files the editor writes what the user accumulated into, and the empty
/// file each begins as: `restore_default_config` leaves these alone, since a
/// restore that emptied the list of projects would be a loss, not a default.
const DATA_FILES: &[(&str, &str)] = &[
    (folders::FOLDERS, include_str!("../../assets/session/folders.json")),
    (language_tool::IGNORED_WORDS, language_tool::DEFAULT_IGNORED_WORDS),
    (language_tool::SKIPPED_FILES, language_tool::DEFAULT_SKIPPED_FILES),
];

/// Write a settings-shaped struct as the user reads it: every entry under the
/// one line that says what it does. What the built-in file is (the tests write
/// it to `assets/`), and so what the palette's "Default …" shows.
///
/// By hand rather than through `to_string_pretty`, so the documentation is in
/// the file; the same writer makes the shipped file and the user's, so the two
/// cannot drift.
#[cfg(test)]
pub fn documented<T: serde::Serialize>(
    value: &T,
    docs: &[(&str, &str)],
) -> Result<String, String> {
    entries(value, None, docs)
}

/// The same, holding only the entries that differ from `defaults`: what the
/// editor writes into the user's file. An answer left at the default is left
/// to the binary, so a later build that changes it reaches this user too.
pub fn overrides<T: serde::Serialize>(
    name: &str,
    value: &T,
    defaults: &T,
    docs: &[(&str, &str)],
) -> Result<String, String> {
    let header = built_in(name).map(BuiltIn::header).unwrap_or_default();
    Ok(header + &entries(value, Some(defaults), docs)?)
}

fn entries<T: serde::Serialize>(
    value: &T,
    defaults: Option<&T>,
    docs: &[(&str, &str)],
) -> Result<String, String> {
    let map = object(value)?;
    let defaults = defaults.map(object).transpose()?;
    let mut written = Vec::new();
    for (field, doc) in docs {
        let value = map.get(*field).ok_or_else(|| format!("no entry `{field}`"))?;
        if defaults.as_ref().is_some_and(|d| d.get(*field) == Some(value)) {
            continue;
        }
        let value = rendered(value)?;
        written.push(format!("  // {doc}\n  {field:?}: {value}"));
    }
    Ok(match written.is_empty() {
        true => "{\n}\n".to_string(),
        false => format!("{{\n{}\n}}\n", written.join(",\n\n")),
    })
}

fn object<T: serde::Serialize>(value: &T) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    match serde_json::to_value(value).map_err(|e| e.to_string())? {
        serde_json::Value::Object(map) => Ok(map),
        _ => Err("not an object".to_string()),
    }
}

/// On the line with its name, unless it holds a shape of its own: then it is
/// laid out over several lines, indented under the name.
fn rendered(value: &serde_json::Value) -> Result<String, String> {
    Ok(match nested(value) {
        true => indented(&serde_json::to_string_pretty(value).map_err(|e| e.to_string())?),
        false => serde_json::to_string(value).map_err(|e| e.to_string())?,
    })
}

/// Whether a value has anything with a shape of its own inside it, which is
/// what decides whether it is written flat or laid out.
fn nested(value: &serde_json::Value) -> bool {
    let inside: Box<dyn Iterator<Item = &serde_json::Value>> = match value {
        serde_json::Value::Array(items) => Box::new(items.iter()),
        serde_json::Value::Object(map) => Box::new(map.values()),
        _ => return false,
    };
    inside.into_iter().any(|item| item.is_array() || item.is_object())
}

/// Every line but the first moved in two spaces, so a value written over
/// several lines sits under the name it belongs to rather than back at the
/// margin.
fn indented(text: &str) -> String {
    text.replace('\n', "\n  ")
}

/// A file of answers over its defaults, and what is wrong with it. A value the
/// struct will not take costs that value; a file that cannot be read at all
/// says nothing new, so `last` stands, and `save_answers` leaves it alone.
pub fn read_answers<T>(name: &str, path: Option<PathBuf>, last: &T) -> (T, Vec<String>)
where
    T: Clone + Default + serde::Serialize + serde::de::DeserializeOwned,
{
    match path.map(std::fs::read_to_string) {
        Some(Ok(text)) => answers_in(name, &text, last),
        Some(Err(err)) if err.kind() != std::io::ErrorKind::NotFound => {
            (last.clone(), vec![format!("{}: {err}", file_name(name))])
        }
        _ => (T::default(), Vec::new()),
    }
}

fn answers_in<T>(name: &str, text: &str, last: &T) -> (T, Vec<String>)
where
    T: Clone + Default + serde::Serialize + serde::de::DeserializeOwned,
{
    use serde_json::Value;
    let name = file_name(name);
    let user = match jsonc::from_str::<Value>(text) {
        Ok(Value::Object(user)) => user,
        Ok(_) => return (last.clone(), vec![format!("{name}: not a set of settings")]),
        Err(_) if jsonc::strip(text).trim().is_empty() => return Default::default(),
        Err(err) => return (last.clone(), vec![format!("{name}: {err}")]),
    };
    match serde_json::from_value(Value::Object(user.clone())) {
        Ok(answers) => (answers, Vec::new()),
        Err(err) => (salvage(user), vec![format!("{name}: {err}")]),
    }
}

/// The entries of `user` the struct will take, each tried on top of the ones
/// before it: serde answers about a whole object at once. Bounded by the
/// entries of one hand-written file, and only on the way out of an error.
pub fn salvage<T>(user: serde_json::Map<String, serde_json::Value>) -> T
where
    T: Default + serde::de::DeserializeOwned,
{
    let mut good = serde_json::Map::new();
    for (key, value) in user {
        good.insert(key.clone(), value);
        if serde_json::from_value::<T>(serde_json::Value::Object(good.clone())).is_err() {
            good.remove(&key);
        }
    }
    serde_json::from_value(serde_json::Value::Object(good)).unwrap_or_default()
}

/// The user's own name for one of the files: its last part.
fn file_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// Bring a file of answers up to `value`, and hand back what it now holds.
///
/// Only the entries that differ from what the file already means are touched,
/// so comments, order and names we do not know stay as the user typed them.
/// `read` is what the file's text means to this program. A file that does not
/// parse is an error and is not written: nothing in `value` came from it.
pub fn save_answers<T: serde::Serialize>(
    name: &str,
    path: Option<PathBuf>,
    value: &T,
    defaults: &T,
    docs: &[(&str, &str)],
    read: impl Fn(&str) -> T,
) -> Result<String, String> {
    let path = path.ok_or("no config directory")?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) if !jsonc::strip(&text).trim().is_empty() => {
            let changed = changed_answers(&text, value, &read(&text), Some(defaults), docs)
                .map_err(|err| format!("{}: not written: {err}", file_name(name)))?;
            // What it holds already is not written over it.
            if changed == text {
                return Ok(text);
            }
            changed
        }
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("{}: {err}", path.display()));
        }
        _ => overrides(name, value, defaults, docs)?,
    };
    write_user(Some(path), &text)
}

/// `text` with the entries in which `value` differs from `held` changed. One
/// back at its default is taken out, where there are `defaults`.
fn changed_answers<T: serde::Serialize>(
    text: &str,
    value: &T,
    held: &T,
    defaults: Option<&T>,
    docs: &[(&str, &str)],
) -> Result<String, String> {
    jsonc::from_str::<serde_json::Map<String, serde_json::Value>>(text).map_err(|e| e.to_string())?;
    let (value, held, defaults) = (object(value)?, object(held)?, defaults.map(object).transpose()?.unwrap_or_default());
    let mut out = text.to_string();
    for (field, doc) in docs {
        let answer = value.get(*field).ok_or_else(|| format!("no entry `{field}`"))?;
        if held.get(*field) == Some(answer) {
            continue;
        }
        let said = match defaults.get(*field) == Some(answer) {
            true => None,
            false => Some(rendered(answer)?),
        };
        out = jsonc::put(&out, field, said.as_deref(), doc).ok_or("its entries could not be found")?;
    }
    // What is written has to read back as what was meant, or the file stays.
    let back: serde_json::Map<String, serde_json::Value> = jsonc::from_str(&out).map_err(|e| e.to_string())?;
    if let Some((field, _)) = docs.iter().find(|(field, _)| {
        held.get(*field) != value.get(*field) && back.get(*field).or(defaults.get(*field)) != value.get(*field)
    }) {
        return Err(format!("`{field}` could not be changed"));
    }
    Ok(out)
}

/// Write one of the lists that are files of their own, unless what is there
/// is something else or does not parse: then it is the user's to mend. What is
/// said about the entries that stay is kept; `fresh` is the file made new.
pub fn save_list(path: Option<PathBuf>, list: &[String], fresh: &str) -> Result<String, String> {
    if let Some(Ok(held)) = path.as_ref().map(std::fs::read_to_string)
        && !jsonc::strip(&held).trim().is_empty()
    {
        jsonc::from_str::<Vec<String>>(&held).map_err(|err| format!("not written: {err}"))?;
        let text = jsonc::put_list(&held, list).ok_or("not written: its entries could not be found")?;
        return write_user(path, &text);
    }
    write_user(path, fresh)
}

/// Write one of our files, making the folder it lives in if it is not there
/// yet, and hand back what was written.
///
/// The text is returned rather than dropped because every write of ours is
/// marked in `user_marks` by what it holds: the watcher's report of it is
/// then recognised as ours and dropped, instead of being read back over the
/// answer that caused it (the sixth rule).
pub fn write_user(path: Option<PathBuf>, text: &str) -> Result<String, String> {
    let path = path.ok_or("no config directory")?;
    crate::disk::write(&path, text.as_bytes())?;
    Ok(text.to_string())
}

/// A built-in file in `assets/` has to *be* what the code would write, or
/// "Default …" documents a version of the editor that no longer exists.
/// The test asserts it; `MURCI_REGEN=1 cargo test` writes it instead, so
/// adding a setting is adding a line to `DOCS` and rerunning the tests.
#[cfg(test)]
pub fn expect_asset(relative: &str, shipped: &str, produced: &str) {
    if std::env::var_os("MURCI_REGEN").is_some() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, produced).unwrap();
        return;
    }
    assert_eq!(
        shipped, produced,
        "{relative} is stale — regenerate it with MURCI_REGEN=1 cargo test"
    );
}

/// Every field described, nothing described twice, nothing described that is
/// not there. Used by the tests of each file that ships documented.
#[cfg(test)]
pub fn assert_documented<T: serde::Serialize>(value: &T, docs: &[(&str, &str)]) {
    let value = serde_json::to_value(value).unwrap();
    let fields: Vec<&str> = value.as_object().unwrap().keys().map(|k| k.as_str()).collect();
    for field in &fields {
        assert!(
            docs.iter().any(|(name, _)| name == field),
            "`{field}` has no line saying what it does"
        );
    }
    for (name, _) in docs {
        assert!(fields.contains(name), "`{name}` is described but does not exist");
    }
    assert_eq!(docs.len(), fields.len(), "something is described twice");
}

/// Every section marker names a field that exists, in the order the fields
/// are in, and the first field starts one. The settings window lays the file
/// out under these headings, so a marker naming a field that has been renamed
/// is a heading that silently stops appearing — and a file whose first field
/// is under no heading is a row the list down the left cannot reach.
#[cfg(test)]
pub fn assert_sections(docs: &[(&str, &str)], sections: &[(&str, &str)]) {
    assert_eq!(
        sections.first().map(|(field, _)| *field),
        docs.first().map(|(field, _)| *field),
        "the first field is under no heading"
    );
    let mut at = 0;
    for (field, heading) in sections {
        let found = docs
            .iter()
            .position(|(name, _)| name == field)
            .unwrap_or_else(|| panic!("`{heading}` starts at `{field}`, which does not exist"));
        assert!(
            found >= at,
            "`{heading}` starts at `{field}`, which is above the section before it"
        );
        at = found;
    }
}

/// The folder the running binary is in, when the editor may write into it.
///
/// This is what makes the editor portable: the install *is* the folder the
/// executable sits in, and everything the editor keeps is a subfolder of it.
/// A binary somewhere the user cannot write — `/usr/bin`, a read-only image —
/// answers `None`, and each caller falls back to the platform's own directory
/// rather than failing to save anything.
///
/// Answered once. It probes the filesystem, and the answer cannot change
/// while the process runs: the executable does not move, and a folder that
/// turned unwritable mid-session would fail at the write anyway, where there
/// is something to report.
pub fn portable_root() -> Option<&'static Path> {
    // What the tests keep is theirs, whatever this machine has installed.
    #[cfg(test)]
    return Some(crate::testing::install());
    #[cfg(not(test))]
    installed_in()
}

#[cfg(not(test))]
fn installed_in() -> Option<&'static Path> {
    static ROOT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        // Canonicalised, so a symlink on `PATH` pointing into the install
        // folder finds the install folder rather than `~/.local/bin`.
        let exe = crate::disk::real(&std::env::current_exe().ok()?).ok()?;
        let dir = install_folder(&exe)?;
        // Writable is asked by writing: permission bits lie about read-only
        // mounts, about ACLs, and about being root.
        let probe = dir.join(format!(".murci-write-test-{}", std::process::id()));
        match std::fs::write(&probe, b"") {
            Ok(()) => {
                let _ = crate::workers::delete::file(&probe);
                Some(dir)
            }
            Err(_) => None,
        }
    })
    .as_deref()
}

/// The folders Homebrew, winget and Chocolatey keep programs in.
const MANAGED: [&str; 4] = ["Cellar", "Caskroom", "WinGet", "chocolatey"];

/// The folder a program was installed in. Of a Mac's application, the one it is
/// in, since inside of it nothing may change; unless that one is for the
/// applications of everybody.
fn install_folder(exe: &Path) -> Option<PathBuf> {
    let app = exe.ancestors().find(|folder| folder.extension().is_some_and(|kind| kind == "app") && exe.starts_with(folder.join("Contents")));
    let folder = app.unwrap_or(exe).parent()?;
    // The system's own, or one a package manager deletes to put the next
    // version there: nothing of the user's may be in it.
    let is_managed = |part: std::path::Component<'_>| part.as_os_str().to_str().is_some_and(|name| MANAGED.iter().any(|kept| name.eq_ignore_ascii_case(kept)));
    if folder == Path::new("/usr/bin") || folder.components().any(is_managed) {
        return None;
    }
    (app.is_none() || folder.file_name().is_none_or(|name| name != "Applications")).then(|| folder.to_path_buf())
}

/// Put the application's icon, on a plate of this colour, over the one the
/// desktop entry names. Only where an install put one: a build run from
/// `target/` has none, and a folder that cannot be written keeps its own.
pub fn save_icon(plate: egui::Color32) -> Result<(), String> {
    match portable_root() {
        Some(root) => replace_icon(&root.join("murci.svg"), plate),
        None => Ok(()),
    }
}

fn replace_icon(path: &Path, plate: egui::Color32) -> Result<(), String> {
    let svg = crate::ui::icon::app_svg(plate);
    match std::fs::read(path) {
        Ok(held) if held == svg.as_bytes() => Ok(()),
        Ok(_) => crate::disk::write(path, svg.as_bytes()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}

/// The platform's own folder for a kind of thing, for when the install folder
/// cannot be written to. `config` picks between the config and the data
/// directory, which on Windows are the same two variables read in the other
/// order.
fn platform_dir(config: bool) -> Option<PathBuf> {
    let base = match (cfg!(windows), config) {
        (true, true) => std::env::var_os("APPDATA").map(PathBuf::from),
        (true, false) => std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(PathBuf::from),
        (false, true) => std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))),
        (false, false) => std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
        }),
    }?;
    Some(base.join("murci"))
}

/// Where the user's files live: `user/` inside the install, or the platform's
/// config directory when there is no writable install folder.
pub fn dir() -> Option<PathBuf> {
    if let Some(path) = crate::launch::path_of_variable("MURCI_USER_DIR").filter(|_| !cfg!(test)) {
        return Some(path);
    }
    match portable_root() {
        Some(root) => Some(root.join("user")),
        None => platform_dir(true),
    }
}

/// Where a file with nowhere else to go is saved: `scratch/` in the user
/// folder, made when something first needs it and never at startup.
///
/// Not `/tmp`, which is swept: a buffer the user just saved must still be
/// there next week, and the whole point of a portable install is that what it
/// keeps travels with it. Not the user folder itself either — that is
/// settings, keymaps and menus, which the user resets as a unit, and their
/// documents have no business sitting among the files that get replaced.
///
/// It is the last resort and almost nothing reaches it: a launch puts a folder
/// on the sidebar and a restored session brings its own back, so getting here
/// means a first launch from `$HOME` or a user who closed every folder.
pub fn scratch_dir() -> Option<PathBuf> {
    dir().map(|d| d.join("scratch"))
}

/// The same folder, made. Off the UI thread only: it is a filesystem call, and
/// every caller is already on a worker or in a dialog's own thread.
pub fn scratch_dir_made() -> Option<PathBuf> {
    let path = scratch_dir()?;
    std::fs::create_dir_all(&path).ok()?;
    Some(path)
}

/// Where a subprocess of ours runs when it has no project to run in: a folder
/// of ours under the system's temp directory, made on demand.
///
/// Temp precisely *because* it holds nothing. A language server's working
/// directory is where everything it shells out to runs, so it must never be
/// the directory the editor happened to be launched from, and never a folder
/// of the user's — not their home, not their project, and not the scratch
/// folder above, which holds their files and sits beside their settings.
///
/// And one nobody else can put anything in: `/tmp` is everybody's, so a folder
/// of ours by name that belongs to another account is not used.
pub fn subprocess_dir() -> Option<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "murci-{}",
        std::env::var("USER").unwrap_or_else(|_| "anon".into())
    ));
    let make = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let make = {
        let mut private = make;
        std::os::unix::fs::DirBuilderExt::mode(&mut private, 0o700);
        private
    };
    match make.create(&path) {
        Err(err) if err.kind() != std::io::ErrorKind::AlreadyExists => return None,
        _ => {}
    }
    let held = std::fs::symlink_metadata(&path).ok().filter(|held| held.is_dir())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if held.uid() != rustix::process::getuid().as_raw() {
            return None;
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).ok()?;
    }
    #[cfg(not(unix))]
    let _ = held;
    Some(path)
}

/// Where language servers the editor installed for itself live.
///
/// Its own prefix, never the system's: installing a server must not need root,
/// must not fight with what a project or a distribution already put on `PATH`,
/// and must be undoable by deleting one directory. Data, not configuration, so
/// it is `servers/` beside the binary rather than inside the user folder —
/// `$MURCI_SERVERS_DIR` overrides it.
pub fn servers_dir() -> Option<PathBuf> {
    if let Some(path) = crate::launch::path_of_variable("MURCI_SERVERS_DIR") {
        return Some(path);
    }
    match portable_root() {
        Some(root) => Some(root.join("servers")),
        None => platform_dir(false).map(|d| d.join("servers")),
    }
}

/// Where the servers written in Python are, under the folder of servers: each in
/// an environment of its own.
pub const ENVIRONMENTS: &str = "venvs";

/// Where an installed server's executable can end up: one directory per
/// ecosystem's idea of where binaries go. Looked at in order when resolving a
/// server's command, before the folder it was downloaded to and then `PATH`.
pub fn server_bin_dirs() -> Vec<PathBuf> {
    let Some(root) = servers_dir() else {
        return Vec::new();
    };
    let mut dirs = vec![
        root.join("bin"),
        // Where npm puts them on Windows: the prefix itself.
        root.clone(),
        root.join("gems").join("bin"),
    ];
    let environments = std::fs::read_dir(root.join(ENVIRONMENTS)).into_iter().flatten().flatten().map(|entry| entry.path());
    dirs.extend(environments.map(|dir| dir.join(if cfg!(windows) { "Scripts" } else { "bin" })));
    dirs
}

/// `$MURCI_KEYMAP` still wins, so an existing override keeps working.
pub fn keymap_path() -> Option<PathBuf> {
    if let Some(path) = crate::launch::path_of_variable("MURCI_KEYMAP") {
        return Some(path);
    }
    dir().map(|dir| found_in(&dir, KEYMAP))
}

/// Where a file of ours is: its usual place, or the least deep file of its name
/// in the folders people make beside it. It is read and written there, and the
/// usual place wins, so a copy kept in a folder changes nothing. Reads the disk.
fn found_in(dir: &Path, name: &str) -> PathBuf {
    let usual = dir.join(name);
    let Some((folder, file)) = name.split_once('/').filter(|(folder, file)| *folder != SESSION_DIR && !file.contains('/')) else { return usual };
    if usual.symlink_metadata().is_ok() {
        return usual;
    }
    let is_it = |path: &PathBuf| path.file_name().is_some_and(|name| name == file) && path.is_file();
    everything_in(&dir.join(folder)).into_iter().find(is_it).unwrap_or(usual)
}

pub fn theme_path() -> Option<PathBuf> {
    path_for(THEME)
}

/// What the prose checker asks and where. Watched like the rest, because the
/// editor writes it too: "ignore this word" is a line appended to it.
pub fn language_tool_path() -> Option<PathBuf> {
    path_for(language_tool::LANGUAGE_TOOL)
}

/// The words it accepts and the files it leaves alone: two lists the editor
/// appends to, each in a file of its own so that adding one word does not
/// rewrite the settings beside it. Watched like the rest — a word deleted by
/// hand has to take the squiggle back.
pub fn ignored_words_path() -> Option<PathBuf> {
    path_for(language_tool::IGNORED_WORDS)
}

pub fn skipped_files_path() -> Option<PathBuf> {
    dir().map(|d| d.join(language_tool::SKIPPED_FILES))
}

/// What the language server is asked and how its answers are shown. Watched
/// like the rest, and written back as the settings window moves an answer.
pub fn lsp_path() -> Option<PathBuf> {
    path_for(lsp::LSP)
}

/// The argv the Git menu runs.
pub fn git_settings_path() -> Option<PathBuf> {
    path_for(git::GIT)
}

/// What a find-files walk leaves out.
pub fn find_settings_path() -> Option<PathBuf> {
    path_for(find::FIND)
}

/// How a file is laid out, and by what.
pub fn format_settings_path() -> Option<PathBuf> {
    path_for(format::FORMAT)
}

/// Where what is not ours to ship is downloaded from. Watched and written like
/// `format.json`.
pub fn external_path() -> Option<PathBuf> {
    path_for(external::EXTERNAL)
}

/// The folder of fonts. Read once, at start and on a settings reload: adding a
/// font to the atlas rebuilds it, so it is not something to redo per frame.
pub fn fonts_dir() -> Option<PathBuf> {
    dir().map(|d| d.join(FONTS_DIR))
}

pub fn session_path() -> Option<PathBuf> {
    dir().map(|d| d.join(SESSION))
}

/// A path as the files of ours that are not JSON keep it. None where it cannot
/// be kept whole: a mangled one could be another file's.
fn name_bytes(path: &Path) -> Option<&[u8]> {
    #[cfg(unix)]
    return Some(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()));
    #[cfg(not(unix))]
    path.to_str().map(str::as_bytes)
}

/// And back.
fn named(bytes: &[u8]) -> Option<PathBuf> {
    #[cfg(unix)]
    return Some(PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes)));
    #[cfg(not(unix))]
    std::str::from_utf8(bytes).ok().map(PathBuf::from)
}

/// Where the editor keeps its memory of files that are *not* open — a cache,
/// not a template: it is created by the editor and never by `ensure`, because
/// an empty one and a missing one mean the same thing.
pub fn places_path() -> Option<PathBuf> {
    dir().map(|d| d.join(places::PLACES))
}

/// And its memory of how the files that *are* open got that way. A cache like
/// the places, created by the editor and never by `ensure`, and read only when
/// somebody presses undo.
pub fn undo_path() -> Option<PathBuf> {
    dir().map(|d| d.join(undo::UNDO))
}

/// And the colours those files were last drawn in, so a restored tab is not
/// plain text for its first frames. A cache like the other two.
pub fn highlights_path() -> Option<PathBuf> {
    dir().map(|d| d.join(highlights::HIGHLIGHTS))
}

/// Which of the editor's own files a path is, when it is one of them.
///
/// The point of naming them one by one is that a change to one of these is a
/// reason to re-read *that* file and nothing else. Re-reading the lot means
/// `settings.json` — the file the editor only writes on the way out — coming
/// back over preferences the user changed with a chord this session, so
/// ignoring a word would quietly undo their zoom.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum UserFile {
    /// `settings.json` or `editor.json`: how the editor behaves. One kind for
    /// the two of them, because they are one struct: re-reading either means
    /// reading both, which is `Settings::load`.
    Settings,
    /// `theme.json`: every gap, margin and size the interface is laid out
    /// with.
    Theme,
    /// `colors.json` or `colors-light.json`: every colour the interface is drawn in. Its own kind,
    /// not the geometry's — they are two files, they change for different
    /// reasons, and reading one of them is not a reason to read the other.
    Colors(colors::Shade),
    /// A scheme under `color-schemes/`: how the code and its page look.
    ColorScheme,
    /// A definition under `syntaxes/`, at any depth: one set, read whole by the
    /// colourer.
    Syntaxes,
    /// `keymap.json` or `mousemap.json`: what an input means.
    Keymap,
    /// One of `menus/`.
    Menus,
    /// `language-tool.json`, which the editor writes too — "ignore this word"
    /// is a line in it.
    LanguageTool,
    /// `lsp.json`: what the language server is asked.
    Lsp,
    /// `git.json`: the argv the Git menu runs.
    Git,
    /// `find.json`: what a search walks past.
    Find,
    /// `format.json`: how a file is laid out on the way to disk, and by what.
    Format,
    /// `external.json`: where servers and tools are downloaded from.
    External,
    /// `folders.json`: the folders on offer.
    Folders,
}

impl UserFile {
    /// Every one of them, in the order a whole reload puts them in force.
    pub const ALL: [UserFile; 15] = [
        UserFile::Keymap,
        UserFile::Menus,
        UserFile::LanguageTool,
        UserFile::Lsp,
        UserFile::Git,
        UserFile::Find,
        UserFile::Format,
        UserFile::External,
        UserFile::Folders,
        UserFile::Theme,
        UserFile::Colors(colors::Shade::Dark),
        UserFile::Colors(colors::Shade::Light),
        UserFile::Settings,
        UserFile::ColorScheme,
        UserFile::Syntaxes,
    ];

}

/// One of the user's files as read, ready to be put in force.
#[derive(Clone)]
pub enum Read {
    Settings(settings::Read),
    Theme(theme::Metrics, Vec<String>),
    Colors(colors::Shade, colors::Colors, Vec<String>),
    Keymap(crate::keymap::Keymaps),
    Menus(menus::Menus),
    LanguageTool(language_tool::LanguageTool, Vec<String>),
    Lsp(lsp::Lsp, Vec<String>),
    Git(git::Git, Vec<String>),
    Find(find::Find, Vec<String>),
    Format(format::Format, Vec<String>),
    External(std::sync::Arc<external::External>, Vec<String>),
    Folders(Vec<PathBuf>, Vec<String>),
}

impl Read {
    /// Read and parse the same file again: the IO half of a reload, for a
    /// worker. What cannot be read, halfway through being typed most often,
    /// is what it was.
    pub fn again(self) -> Read {
        fn with<T>((read, errors): (T, Vec<String>), of: fn(T, Vec<String>) -> Read) -> Read {
            of(read, errors)
        }
        match self {
            Read::Settings(last) => Read::Settings(settings::Settings::load(&last.settings)),
            Read::Theme(last, _) => with(theme::Metrics::load(&last), Read::Theme),
            Read::Colors(shade, last, _) => {
                let (read, errors) = colors::Colors::load(shade, &last);
                Read::Colors(shade, read, errors)
            }
            Read::Keymap(last) => Read::Keymap(crate::keymap::Keymaps::load(&last)),
            Read::Menus(last) => Read::Menus(menus::Menus::load(&last)),
            Read::LanguageTool(last, _) => with(language_tool::LanguageTool::load(&last), Read::LanguageTool),
            Read::Lsp(last, _) => with(lsp::Lsp::load(&last), Read::Lsp),
            Read::Git(last, _) => with(git::Git::load(&last), Read::Git),
            Read::Find(last, _) => with(find::Find::load(&last), Read::Find),
            Read::Format(last, _) => with(format::Format::load(&last), Read::Format),
            Read::External(last, _) => with(external::External::load(&last), |read, errors| Read::External(read.into(), errors)),
            Read::Folders(last, _) => with(folders::load(&last), Read::Folders),
        }
    }
}

/// The file this path is, if the editor holds its contents in memory and would
/// have to re-read it to stay in step.
///
/// By its name alone, wherever in its folder it is: the disk is not asked, and
/// one that is not the one in force is read again to the same answers.
pub fn user_file(path: &Path) -> Option<UserFile> {
    if crate::launch::path_of_variable("MURCI_KEYMAP").is_some_and(|keymap| keymap == path) {
        return Some(UserFile::Keymap);
    }
    user_file_in(&dir()?, path)
}

fn user_file_in(dir: &Path, path: &Path) -> Option<UserFile> {
    let within = path.strip_prefix(dir).ok()?;
    let is = |name: &str| {
        let (folder, file) = name.split_once('/').unwrap_or(("", name));
        within == Path::new(name) || folder != SESSION_DIR && within.starts_with(folder) && within.file_name().is_some_and(|name| name == file)
    };
    if [SETTINGS, EDITOR, SETTINGS_OS, EDITOR_OS].into_iter().any(is) {
        return Some(UserFile::Settings);
    }
    if is(THEME) {
        return Some(UserFile::Theme);
    }
    if let Some(shade) = colors::Shade::ALL.into_iter().find(|shade| is(shade.file())) {
        return Some(UserFile::Colors(shade));
    }
    // A scheme is only reread when it is picked, but the one in force is what
    // the editor is colouring with right now, so saving it has to reach the
    // screen the way editing `theme.json` does. Only a scheme: the folder also
    // holds the note saying what to put in it, and editing that is not a
    // reason to re-colour every document on screen. Its overrides are the scheme.
    if path.extension().is_some_and(|e| {
        e.eq_ignore_ascii_case("tmTheme") || e.eq_ignore_ascii_case(color_scheme::EXTENSION)
    }) && within.starts_with(color_scheme::DIR)
    {
        return Some(UserFile::ColorScheme);
    }
    if crate::syntax::sublime::is_definition(path) && within.starts_with(SYNTAXES_DIR) {
        return Some(UserFile::Syntaxes);
    }
    // Every layer's files are one reload (`Keymaps::load`): which of them
    // moved is not worth telling apart, because re-reading a map costs a few
    // small files and throws nothing derived away.
    if crate::keymap::Layer::ALL
        .iter()
        .flat_map(|layer| layer.files())
        .any(|(name, _)| is(name))
    {
        return Some(UserFile::Keymap);
    }
    // The checker's three files answer to one reload: the two lists are held
    // in the same struct as the settings, so re-reading is `LanguageTool::load`
    // whichever of them moved. That is still "exactly the file that changed" —
    // the state and all three files agree at every moment, because every one of
    // them is written back the instant the editor changes it.
    if is(language_tool::LANGUAGE_TOOL) || is(language_tool::IGNORED_WORDS) || is(language_tool::SKIPPED_FILES) {
        return Some(UserFile::LanguageTool);
    }
    if is(lsp::LSP) {
        return Some(UserFile::Lsp);
    }
    if is(git::GIT) {
        return Some(UserFile::Git);
    }
    if is(find::FIND) {
        return Some(UserFile::Find);
    }
    if is(format::FORMAT) {
        return Some(UserFile::Format);
    }
    if is(external::EXTERNAL) {
        return Some(UserFile::External);
    }
    if is(folders::FOLDERS) {
        return Some(UserFile::Folders);
    }
    // Any file in `menus/`, not the three by name: a menu may keep a submenu
    // in a file of its own (`"file": "menus/git.json"`), and the editor holds
    // that file's contents in memory exactly as it holds the menu that
    // included it — so saving it has to reach the screen the same way.
    // What has no extension is a folder.
    if within.starts_with(MENUS_DIR) && path.extension().is_some() {
        return Some(UserFile::Menus);
    }
    None
}

fn walk_of(root: &Path) -> impl Iterator<Item = ignore::DirEntry> {
    ignore::WalkBuilder::new(root).standard_filters(false).hidden(true).follow_links(true).build().flatten()
}

/// Whether anything in `root`, at any depth, is what is looked for. It reads no
/// further than the first that is.
pub fn holds(root: &Path, is_it: impl Fn(&Path) -> bool) -> bool {
    walk_of(root).any(|entry| is_it(entry.path()))
}

/// Everything in `root` at any depth, itself included, by depth and then by
/// name: of two files that go by one name, the first is the one meant. Links are
/// followed; hidden folders, a `.git` or an unfinished download, are not gone
/// into. One that cannot be read, or that a link leads round to, is passed over.
pub fn everything_in(root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(usize, PathBuf)> = walk_of(root).map(|entry| (entry.depth(), entry.into_path())).collect();
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}

/// A file sorted into a folder inside `root`, and its path from there, `/` between.
pub struct Sorted {
    pub within: String,
    pub path: PathBuf,
}

/// The files in `root` with one of these extensions, in any case and at any
/// depth, in the order of [`everything_in`].
pub fn sorted_in(root: &Path, extensions: &[&str]) -> Vec<Sorted> {
    let is_one = |path: &PathBuf| path.extension().is_some_and(|held| extensions.iter().any(|e| held.eq_ignore_ascii_case(e))) && path.is_file();
    let sorted = |path: PathBuf| {
        let parts: Vec<_> = path.strip_prefix(root).ok()?.components().map(|part| part.as_os_str().to_string_lossy()).collect();
        Some(Sorted { within: parts.join("/"), path })
    };
    everything_in(root).into_iter().filter(is_one).filter_map(sorted).collect()
}

/// The folders of the user folder that hold files of ours, each made at the
/// start and watched while the editor runs, with whatever folders are in them.
pub const WATCHED: &[&str] = &["settings", "theme", SESSION_DIR, "shortcuts", MENUS_DIR, color_scheme::DIR, SYNTAXES_DIR];

/// Make the folder and the folders inside it, and hand back the folder. No
/// file of answers is written: those exist only once the user has one.
pub fn ensure() -> Result<PathBuf, String> {
    let dir = dir().ok_or("no config directory")?;
    make_folders(&dir)?;
    Ok(dir)
}

/// The same, answering whether anything had to be made: a watch declared on a
/// folder that was not there has to be armed again.
pub fn create_missing() -> Result<bool, String> {
    make_folders(&dir().ok_or("no config directory")?)
}

/// One `create_dir_all` per folder, and a drop-in folder's note only when the
/// folder was made just now.
fn make_folders(dir: &Path) -> Result<bool, String> {
    let make = |path: &Path| -> Result<bool, String> {
        if path.is_dir() {
            return Ok(false);
        }
        std::fs::create_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(true)
    };
    let mut made = make(dir)?;
    // First: a folder made without its note would never get it.
    for (note, text) in DROP_INS {
        let path = dir.join(note);
        let Some(folder) = path.parent() else { continue };
        if make(folder)? {
            made = true;
            crate::disk::write(&path, text.as_bytes())?;
        }
    }
    for folder in WATCHED {
        made |= make(&dir.join(folder))?;
    }
    Ok(made)
}

/// Every file read over built-in answers: [`BUILT_IN`], and the maps' platform
/// overlays that have no built-in text of their own and so are not listed there.
fn answer_files() -> impl Iterator<Item = &'static str> {
    let overlays = crate::keymap::Layer::ALL
        .iter()
        .flat_map(|layer| layer.files())
        .map(|(name, _)| *name)
        .filter(|name| built_in(name).is_none());
    BUILT_IN.iter().map(|file| file.name).chain(overlays)
}

/// Take the user's copies of our files away, so the built-in answers stand.
///
/// The one function in this file that destroys the user's work, which is the
/// point of it: it is for a folder edited into a corner, a keymap that will
/// not parse or a menu with nothing in it. It touches only files with a
/// built-in answer: the session, the lists that grew ([`DATA_FILES`]), the
/// schemes and syntaxes dropped in are not defaults of ours.
pub fn restore_defaults() -> Result<PathBuf, String> {
    let dir = dir().ok_or("no config directory")?;
    let files: Option<Vec<PathBuf>> = answer_files().map(path_for).collect();
    remove_files(&files.ok_or("no config directory")?)?;
    cover_copies(&dir)?;
    Ok(dir)
}

/// With the user's file gone, a copy of it they keep in a folder would answer in
/// its place: an empty one goes there, and the copy stays as it was.
fn cover_copies(dir: &Path) -> Result<(), String> {
    for name in answer_files() {
        let usual = dir.join(name);
        if found_in(dir, name) != usual {
            let text = built_in(name).map_or("[]\n".to_string(), BuiltIn::first_text);
            crate::disk::write(&usual, text.as_bytes())?;
        }
    }
    Ok(())
}

/// Split out so the test can hand it a folder of its own. A file already gone
/// is what was asked for.
fn remove_files(files: &[PathBuf]) -> Result<(), String> {
    for path in files {
        match crate::workers::delete::file(path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("{}: {err}", path.display())),
        }
    }
    Ok(())
}

/// One of our files, made if the user has none yet, for a command that opens
/// it. Honours the per-file overrides, so `$MURCI_KEYMAP` opens the file the
/// editor actually reads.
pub fn ensure_file(name: &str) -> Result<PathBuf, String> {
    ensure()?;
    let path = path_for(name).ok_or("no config directory")?;
    if !path.exists() {
        let text = match built_in(name) {
            Some(file) => file.first_text(),
            None => DATA_FILES
                .iter()
                .find(|(n, _)| *n == name)
                .map_or("[]\n", |(_, text)| *text)
                .to_string(),
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        crate::disk::write(&path, text.as_bytes())?;
    }
    Ok(path)
}

pub fn path_for(name: &str) -> Option<PathBuf> {
    match name {
        folders::FOLDERS => folders::path(),
        KEYMAP => keymap_path(),
        SESSION => session_path(),
        other => dir().map(|dir| found_in(&dir, other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A number reads back from a file as what was written, to its last bit.
    #[test]
    fn a_number_with_many_digits_is_written() {
        #[derive(serde::Serialize)]
        struct Answers {
            zoom: f32,
            long: f64,
        }
        let docs = [("zoom", "Scale."), ("long", "Any other.")];
        let held = Answers { zoom: 1.5, long: 0.5 };
        let refused: Vec<f32> = (0..20_000u32)
            .map(|n| f32::from_bits(1.7f32.to_bits() - 10_000 + n))
            // The other is of any size, with all the digits there are.
            .filter(|&zoom| {
                let long = f64::from_bits(u64::from(zoom.to_bits()).wrapping_mul(0x9e37_79b9_7f4a_7c15));
                let long = if long.is_finite() { long } else { 0.25 };
                changed_answers("{\n  \"zoom\": 1.5,\n  \"long\": 0.5\n}\n", &Answers { zoom, long }, &held, None, &docs).is_err()
            })
            .collect();
        assert!(refused.is_empty(), "{} are refused, {:?} the first", refused.len(), refused.first());
    }

    /// What a file says already is not written over it, whatever way it says it.
    #[test]
    fn answers_a_file_holds_already_are_not_written() {
        #[derive(Default, serde::Serialize, serde::Deserialize)]
        #[serde(default)]
        struct Answers {
            zoom: f32,
            name: String,
        }
        let docs = [("zoom", "Scale."), ("name", "Any.")];
        let path = crate::testing::temp_path("answers.json");
        let text = "{\n  // mine\n  \"zoom\": 1.50, \"other\": [1],\n}\n";
        let save = |zoom: f32| {
            let value = Answers { zoom, name: String::new() };
            save_answers("answers.json", Some(path.clone()), &value, &Answers::default(), &docs, |text| jsonc::from_str(text).unwrap()).unwrap()
        };
        std::fs::write(&path, text).unwrap();
        let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(long_ago).unwrap();
        let written = || std::fs::metadata(&path).unwrap().modified().unwrap() != long_ago;
        assert_eq!(save(1.5), text);
        assert!(!written());
        assert_eq!(save(2.0), std::fs::read_to_string(&path).unwrap());
        assert!(written());
    }

    #[test]
    fn an_application_of_a_mac_is_installed_where_it_is_dropped() {
        let installed = |exe: &str| install_folder(Path::new(exe));
        assert_eq!(installed("/opt/murci/murci"), Some("/opt/murci".into()));
        assert_eq!(installed("/Users/ann/tools/Murci.app/Contents/MacOS/murci"), Some("/Users/ann/tools".into()));
        assert_eq!(installed("/Applications/Murci.app/Contents/MacOS/murci"), None);
        assert_eq!(installed("/Users/ann/Applications/Murci.app/Contents/MacOS/murci"), None);
        assert_eq!(installed("/usr/bin/murci"), None);
        for managed in ["/opt/homebrew/Cellar/murci/1.0.0/bin/murci", "/opt/homebrew/Caskroom/murci/1.0.0/Murci.app/Contents/MacOS/murci", "/data/Microsoft/WinGet/Packages/Murci/murci/murci.exe", "/ProgramData/chocolatey/lib/murci/tools/murci/murci.exe"] {
            assert_eq!(installed(managed), None, "{managed}");
        }
        assert_eq!(installed("/usr/local/murci/murci"), Some("/usr/local/murci".into()));
        assert_eq!(installed("/srv/web.app/murci"), Some("/srv/web.app".into()), "only its name");
    }

    /// The launcher's icon is repainted where an install put one, and never
    /// made where there is none.
    #[test]
    fn the_installed_icon_takes_the_plate_and_is_never_made() {
        let path = crate::testing::temp_path("murci.svg");
        let plate = egui::Color32::from_rgb(0x10, 0x80, 0x40);
        replace_icon(&path, plate).unwrap();
        assert!(!path.exists());
        std::fs::write(&path, "an older icon").unwrap();
        replace_icon(&path, plate).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), crate::ui::icon::app_svg(plate));
    }

    /// A file half typed says nothing new: what was in force stays, where the
    /// defaults used to come back until the comma did.
    #[test]
    fn a_file_that_will_not_parse_leaves_its_answers_standing() {
        let last = find::Find { ignore: vec!["mine".into()], ..find::Find::default() };
        for text in ["{ \"exclude\": [", "[]"] {
            let (read, errors) = answers_in::<find::Find>(find::FIND, text, &last);
            assert_eq!(read.ignore, last.ignore, "{text}");
            assert_eq!(errors.len(), 1, "{text}");
        }
        let (read, errors) = answers_in::<find::Find>(find::FIND, "{}", &last);
        assert_eq!(read.ignore, find::Find::default().ignore, "a file that says nothing is the defaults");
        assert!(errors.is_empty());
    }

    /// The usual place wins; without it, the least deep file of that name in its
    /// own folder. A menu's `git.json` is not the settings'.
    #[test]
    fn our_files_are_found_in_folders_of_the_users() {
        let root = crate::testing::temp_path("sorted-answers");
        let put = |name: &str, text: &str| {
            std::fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            std::fs::write(root.join(name), text).unwrap();
        };
        for name in ["settings/a/b/editor.json", "settings/mine/editor.json", "menus/mine/git.json", "shortcuts/.old/keymap.json", "session/a/session.json"] {
            put(name, "{ \"tab_size\": 3 }");
        }
        let found = |name| found_in(&root, name);
        assert_eq!(found(EDITOR), root.join("settings/mine/editor.json"));
        assert_eq!(found(menus::GIT), root.join("menus/mine/git.json"));
        for name in [git::GIT, KEYMAP, SESSION, THEME] {
            assert_eq!(found(name), root.join(name), "{name}");
        }
        for (path, kind) in [
            ("settings/mine/editor.json", Some(UserFile::Settings)),
            ("settings/mine/git.json", Some(UserFile::Git)),
            ("menus/mine/git.json", Some(UserFile::Menus)),
            ("menus/mine", None),
            ("shortcuts/laptop/keymap.json", Some(UserFile::Keymap)),
            ("theme/light/colors-light.json", Some(UserFile::Colors(colors::Shade::Light))),
            ("mine/editor.json", None),
            (folders::FOLDERS, Some(UserFile::Folders)),
            ("session/a/folders.json", None),
        ] {
            assert_eq!(user_file_in(&root, &root.join(path)), kind, "{path}");
        }

        // A restore leaves the copies, and none of them answers.
        cover_copies(&root).unwrap();
        assert_eq!((found(EDITOR), found(menus::GIT)), (root.join(EDITOR), root.join(menus::GIT)));
        assert_eq!(jsonc::from_str::<serde_json::Value>(&std::fs::read_to_string(root.join(EDITOR)).unwrap()).unwrap(), serde_json::json!({}));
        assert_eq!(std::fs::read_to_string(root.join(menus::GIT)).unwrap(), menus::DEFAULT_GIT);
        assert!(root.join("settings/mine/editor.json").exists() && !root.join(git::GIT).exists());
    }

    /// Which file a path *is* decides what gets re-read when it is saved, and
    /// re-reading the wrong one is the sixth rule broken: the settings coming
    /// back over a preference changed with a chord, or every document on
    /// screen re-coloured because a README moved.
    #[test]
    fn each_of_our_files_is_recognised_as_itself() {
        let Some(dir) = dir() else {
            return;
        };
        for (name, kind) in [
            (SETTINGS, Some(UserFile::Settings)),
            (EDITOR, Some(UserFile::Settings)),
            (THEME, Some(UserFile::Theme)),
            (COLORS, Some(UserFile::Colors(colors::Shade::Dark))),
            (COLORS_LIGHT, Some(UserFile::Colors(colors::Shade::Light))),
            (KEYMAP, Some(UserFile::Keymap)),
            (MOUSEMAP, Some(UserFile::Keymap)),
            (KEYMAP_TREE, Some(UserFile::Keymap)),
            (MOUSEMAP_TREE, Some(UserFile::Keymap)),
            (KEYMAP_PALETTE, Some(UserFile::Keymap)),
            (KEYMAP_FIELD, Some(UserFile::Keymap)),
            (KEYMAP_OS, Some(UserFile::Keymap)),
            (MOUSEMAP_TREE_OS, Some(UserFile::Keymap)),
            (lsp::LSP, Some(UserFile::Lsp)),
            (git::GIT, Some(UserFile::Git)),
            (find::FIND, Some(UserFile::Find)),
            (format::FORMAT, Some(UserFile::Format)),
            (external::EXTERNAL, Some(UserFile::External)),
            (language_tool::LANGUAGE_TOOL, Some(UserFile::LanguageTool)),
            (language_tool::IGNORED_WORDS, Some(UserFile::LanguageTool)),
            ("menus/tab.json", Some(UserFile::Menus)),
            ("menus/anything-a-menu-included.json", Some(UserFile::Menus)),
            ("menus/mine/included.json", Some(UserFile::Menus)),
            ("color-schemes/Dracula.tmTheme", Some(UserFile::ColorScheme)),
            ("color-schemes/dark/mine.sublime-color-scheme", Some(UserFile::ColorScheme)),
            ("syntaxes/mine.sublime-syntax", Some(UserFile::Syntaxes)),
            ("syntaxes/Packages/Mine/Comments.tmPreferences", Some(UserFile::Syntaxes)),
            // Not ours to reload: the notes in those folders, and a file of
            // the user's that merely lives nearby.
            (color_scheme::README, None),
            (SYNTAXES_README, None),
            ("theme/notes.txt", None),
        ] {
            assert_eq!(user_file(&dir.join(name)), kind, "{name}");
        }
        // And the session, which nothing derives from: it is read once at
        // start and written once on the way out.
        assert_eq!(user_file(&dir.join(SESSION)), None);
    }

    /// A fresh folder is folders and notes, never a copy of an answer: the
    /// built-in ones are read from the binary, so a later build's reach the
    /// user. A note the user deleted is not put back.
    #[test]
    fn a_fresh_folder_holds_no_answers() {
        let dir = crate::testing::temp_root().join(format!("murci-test-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);

        assert!(make_folders(&dir).unwrap());
        for file in BUILT_IN {
            assert!(!dir.join(file.name).exists(), "{} was copied out", file.name);
        }
        for folder in WATCHED {
            assert!(dir.join(folder).is_dir(), "{folder} was not made");
        }
        for (note, _) in DROP_INS {
            assert!(dir.join(note).exists(), "{note} was not written");
        }

        crate::workers::delete::file(&dir.join(SYNTAXES_README)).unwrap();
        assert!(!make_folders(&dir).unwrap());
        assert!(!dir.join(SYNTAXES_README).exists());

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A file read over the built-ins starts empty and still parses; one that
    /// replaces them starts as a copy.
    #[test]
    fn a_first_copy_is_empty_unless_it_replaces() {
        for file in BUILT_IN {
            let text = file.first_text();
            match file.start {
                Start::Copy => assert_eq!(text, file.text),
                Start::Over(_) => {
                    let value: serde_json::Value = jsonc::from_str(&text).unwrap();
                    let empty = value.as_object().map(|o| o.is_empty()).or(value.as_array().map(|a| a.is_empty()));
                    assert_eq!(empty, Some(true), "{} does not start empty", file.name);
                }
            }
        }
    }

    /// A restore takes our files away however they had been edited, and leaves
    /// everything else in the folder exactly where it was: the schemes and
    /// syntaxes dropped in, the session, and the lists that grew.
    #[test]
    fn a_restore_removes_ours_and_only_ours() {
        let dir = crate::testing::temp_root().join(format!("murci-restore-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        make_folders(&dir).unwrap();

        // Ours, edited into a corner — the reason a restore exists.
        std::fs::write(dir.join(KEYMAP), "not json at all").unwrap();
        std::fs::write(dir.join(MOUSEMAP_TREE_OS), "not json either").unwrap();
        std::fs::write(dir.join(SETTINGS), "{ \"font_size\": 30 }").unwrap();
        // Theirs: a scheme, a syntax, the session, and two lists that grew.
        let theirs = [
            (SESSION, "{ \"tabs\": [] }"),
            (folders::FOLDERS, "[\"/tmp\"]"),
            (language_tool::IGNORED_WORDS, "[\"rustacean\"]"),
            ("color-schemes/mine.tmTheme", "<plist/>"),
            ("syntaxes/mine.sublime-syntax", "name: mine"),
        ];
        for (name, text) in theirs {
            std::fs::write(dir.join(name), text).unwrap();
        }

        let files: Vec<PathBuf> = answer_files().map(|name| dir.join(name)).collect();
        remove_files(&files).unwrap();

        assert!(!dir.join(KEYMAP).exists());
        assert!(!dir.join(MOUSEMAP_TREE_OS).exists());
        assert!(!dir.join(SETTINGS).exists());
        for (name, text) in theirs {
            assert_eq!(
                std::fs::read_to_string(dir.join(name)).unwrap(),
                text,
                "{name} is the user's and was touched"
            );
        }

        let _ = crate::workers::delete::dir_all(&dir);
    }
}
