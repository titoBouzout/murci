//! Context menus as data.
//!
//! The tab bar's, the editor's, the file tree's, the status line's, and the one
//! for everything else that can be selected but is not a document: each a JSON
//! list of entries in the user folder. An entry is a caption plus either a
//! command (with optional args, exactly as in the keymap) or `children`, which
//! makes it a submenu; `"-"` is a separator. Nesting is arbitrary.
//!
//! Unlike the keymap, a user file **replaces** the default list rather than
//! layering onto it: merging two menus entry by entry has no meaning a user
//! could predict, and a menu you can empty is a menu you control.
//!
//! A caption of exactly `{action}` is the file asking the *command* for the
//! words: a row that reads "Uncomment Lines" on lines that are commented and
//! "Comment Lines" on lines that are not. It is opt-in, and it is in the file,
//! because a menu is what the file says — rename the row and the name you gave
//! it is what shows, for good. A command with nothing to say there falls back
//! to the caption the palette lists it under, so the token is safe on any row.
//!
//! An entry may also be `file`, which is `children` kept somewhere else: the
//! named file, relative to the user folder, is a list of entries exactly like
//! this one and becomes the submenu under that caption. The Git menu is the
//! reason — it is thirty entries that mean the same thing whether you got to
//! them from a row of the file tree or from the text of the file itself, and a
//! menu written twice is a menu that is edited once. A file that is not there
//! is not an error and not an empty submenu: the caption simply does not
//! appear, so a menu that names something optional degrades to a menu without
//! it.

use serde::Deserialize;
use serde_json::Value;

use crate::keymap::Command;

/// The included menus that ship with the editor, named here because they are
/// in [`super::BUILT_IN`] and in the menus below.
pub const GIT: &str = "menus/git.json";
pub const DEFAULT_GIT: &str = include_str!("../../assets/menus/git.json");
pub const LSP: &str = "menus/lsp.json";
pub const DEFAULT_LSP: &str = include_str!("../../assets/menus/lsp.json");

/// Which menu a right-click opens.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum MenuId {
    Tab,
    Editor,
    Tree,
    /// Everything else you can select words in: a hover, a list of places, the
    /// prose checker's report — text the editor is *showing* rather than a file
    /// it is editing. Cut, Paste and Toggle Comment mean nothing there, and a
    /// menu of twenty entries that all mean nothing is worse than no menu, so
    /// what is left is what a piece of text can answer: take a copy of it, or
    /// go and look it up.
    Widget,
    /// The status line's: what it shows.
    Status,
    /// The one of anything typed into that is not a document.
    Field,
    /// The one behind the button over the file tree: what its rows are in order of.
    Order,
}

impl MenuId {
    pub const ALL: &'static [MenuId] =
        &[MenuId::Tab, MenuId::Editor, MenuId::Tree, MenuId::Widget, MenuId::Status, MenuId::Order, MenuId::Field];

    pub const fn file_name(self) -> &'static str {
        match self {
            MenuId::Tab => "menus/tab.json",
            MenuId::Editor => "menus/editor.json",
            MenuId::Tree => "menus/tree.json",
            MenuId::Widget => "menus/widget.json",
            MenuId::Status => "menus/status.json",
            MenuId::Order => "menus/order.json",
            MenuId::Field => "menus/field.json",
        }
    }

    pub const fn default_json(self) -> &'static str {
        match self {
            MenuId::Tab => include_str!("../../assets/menus/tab.json"),
            MenuId::Editor => include_str!("../../assets/menus/editor.json"),
            MenuId::Tree => include_str!("../../assets/menus/tree.json"),
            MenuId::Widget => include_str!("../../assets/menus/widget.json"),
            MenuId::Status => include_str!("../../assets/menus/status.json"),
            MenuId::Order => include_str!("../../assets/menus/order.json"),
            MenuId::Field => include_str!("../../assets/menus/field.json"),
        }
    }
}

/// The caption that means "ask the command what it is about to do here".
pub const ACTION: &str = "{action}";

#[derive(Clone)]
pub enum Entry {
    Separator,
    Item {
        caption: String,
        command: Command,
    },
    Submenu {
        caption: String,
        children: Vec<Entry>,
    },
}

#[derive(Clone, Default)]
pub struct Menus {
    pub tab: Vec<Entry>,
    pub editor: Vec<Entry>,
    pub tree: Vec<Entry>,
    pub widget: Vec<Entry>,
    pub status: Vec<Entry>,
    pub order: Vec<Entry>,
    pub field: Vec<Entry>,
    /// Reported rather than silently dropped, like keymap errors.
    pub errors: Vec<String>,
}

#[derive(Deserialize)]
struct RawEntry {
    #[serde(default)]
    caption: String,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    children: Vec<RawEntry>,
    /// A submenu kept in a file of its own, named relative to the user folder.
    #[serde(default)]
    file: Option<String>,
}

impl Menus {
    /// Built-in menus, each replaced by the user's file when there is one. One
    /// that cannot be read is what it was in `last`, or the built-in.
    pub fn load(last: &Menus) -> Menus {
        let mut menus = Menus::default();
        for id in MenuId::ALL {
            let built_in = |errors: &mut Vec<String>| parse(id.default_json(), &format!("built-in {}", id.file_name()), errors).unwrap_or_default();
            let path = super::path_for(id.file_name());
            let entries = match path.as_ref().map(|path| (path, std::fs::read_to_string(path))) {
                Some((path, Ok(text))) => parse(&text, &path.display().to_string(), &mut menus.errors),
                Some((path, Err(err))) if err.kind() != std::io::ErrorKind::NotFound => {
                    menus.errors.push(format!("{}: {err}", path.display()));
                    None
                }
                _ => Some(built_in(&mut menus.errors)),
            };
            let entries = entries.unwrap_or_else(|| match last.get(*id) {
                [] => built_in(&mut menus.errors),
                held => held.to_vec(),
            });
            *menus.get_mut(*id) = entries;
        }
        menus
    }

    pub fn get(&self, id: MenuId) -> &[Entry] {
        match id {
            MenuId::Tab => &self.tab,
            MenuId::Editor => &self.editor,
            MenuId::Tree => &self.tree,
            MenuId::Widget => &self.widget,
            MenuId::Status => &self.status,
            MenuId::Order => &self.order,
            MenuId::Field => &self.field,
        }
    }

    fn get_mut(&mut self, id: MenuId) -> &mut Vec<Entry> {
        match id {
            MenuId::Tab => &mut self.tab,
            MenuId::Editor => &mut self.editor,
            MenuId::Tree => &mut self.tree,
            MenuId::Widget => &mut self.widget,
            MenuId::Status => &mut self.status,
            MenuId::Order => &mut self.order,
            MenuId::Field => &mut self.field,
        }
    }
}

/// `None` for a text that cannot be read as a whole.
pub(crate) fn parse(text: &str, origin: &str, errors: &mut Vec<String>) -> Option<Vec<Entry>> {
    parse_within(text, origin, errors, &mut Vec::new())
}

fn parse_within(
    text: &str,
    origin: &str,
    errors: &mut Vec<String>,
    open: &mut Vec<String>,
) -> Option<Vec<Entry>> {
    let raw: Vec<RawEntry> = match super::jsonc::from_str(text) {
        Ok(raw) => raw,
        Err(err) => {
            errors.push(format!("{origin}: {err}"));
            return None;
        }
    };
    Some(convert(raw, origin, errors, open))
}

/// What a menu says and where that is: the user's own, or the built-in one where
/// they have none, or have one that cannot be read, which is said.
fn text_of(name: &str, path: Option<std::path::PathBuf>, errors: &mut Vec<String>) -> Option<(String, String)> {
    if let Some(path) = path {
        match std::fs::read_to_string(&path) {
            Ok(text) => return Some((text, path.display().to_string())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => errors.push(format!("{}: {err}", path.display())),
        }
    }
    // Neither is not an error: the entry that named it goes, and the menu
    // around it is unchanged.
    let file = super::built_in(name)?;
    Some((file.text.to_string(), format!("built-in {name}")))
}

/// The entries of an included file, or nothing at all.
///
/// Nothing at all covers three things that are all "there is no such submenu
/// here": no user folder to look in, no such file, and a file that has been
/// emptied. Only a file that *is* there and cannot be read or parsed is worth
/// a complaint — those are reported like every other menu error rather than
/// leaving the user with a caption that quietly does nothing.
///
/// `open` is the chain of files being included right now, so a file that
/// includes itself — directly or round a longer loop — costs one error rather
/// than the stack.
fn include(name: &str, errors: &mut Vec<String>, open: &mut Vec<String>) -> Vec<Entry> {
    if open.iter().any(|seen| seen == name) {
        errors.push(format!("{name}: included from itself"));
        return Vec::new();
    }
    let Some((text, origin)) = text_of(name, super::path_for(name), errors) else {
        return Vec::new();
    };
    open.push(name.to_string());
    // The built-in one while the user's cannot be read: the menu that includes
    // it is not to lose it over a comma.
    let entries = parse_within(&text, &origin, errors, open)
        .or_else(|| parse_within(super::built_in(name)?.text, name, errors, open))
        .unwrap_or_default();
    open.pop();
    entries
}

/// One bad entry costs you that entry, never the rest of the menu.
fn convert(
    raw: Vec<RawEntry>,
    origin: &str,
    errors: &mut Vec<String>,
    open: &mut Vec<String>,
) -> Vec<Entry> {
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw {
        if entry.caption.trim() == "-" && entry.command.is_none() {
            out.push(Entry::Separator);
            continue;
        }
        if !entry.children.is_empty() {
            out.push(Entry::Submenu {
                caption: entry.caption,
                children: convert(entry.children, origin, errors, open),
            });
            continue;
        }
        if let Some(file) = entry.file {
            let children = include(&file, errors, open);
            // A file that is not there, or has nothing in it, is not a
            // submenu that opens onto nothing — it is not a row at all.
            if !children.is_empty() {
                out.push(Entry::Submenu {
                    caption: entry.caption,
                    children,
                });
            }
            continue;
        }
        let Some(name) = entry.command else {
            errors.push(format!(
                "{origin}: `{}` has no command, children or file",
                entry.caption
            ));
            continue;
        };
        match Command::parse(&name.to_lowercase(), &entry.args) {
            Ok(command) => out.push(Entry::Item {
                caption: entry.caption,
                command,
            }),
            Err(err) => errors.push(format!("{origin}: `{}`: {err}", entry.caption)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_parse_cleanly() {
        for id in MenuId::ALL {
            let mut errors = Vec::new();
            let entries = parse(id.default_json(), "test", &mut errors).expect("a whole menu");
            assert!(errors.is_empty(), "{:?}: {:?}", id, errors);
            assert!(!entries.is_empty(), "{id:?} is empty");
        }
        for included in [DEFAULT_GIT, DEFAULT_LSP] {
            let mut errors = Vec::new();
            let entries = parse(included, "test", &mut errors).expect("a whole menu");
            assert!(errors.is_empty(), "{errors:?}");
            assert!(!entries.is_empty(), "an included menu is empty");
        }
    }

    /// One of the user's that cannot be read is said, and the built-in one is there.
    #[test]
    fn a_menu_that_cannot_be_read_is_the_built_in_one() {
        let folder = crate::testing::temp_path("menu.json");
        std::fs::create_dir_all(&folder).unwrap();
        let name = "menus/git.json";
        for (path, said) in [(Some(folder), 1), (Some(crate::testing::temp_path("none.json")), 0), (None, 0)] {
            let mut errors = Vec::new();
            let (text, _) = text_of(name, path, &mut errors).unwrap();
            assert_eq!(text, crate::user::built_in(name).unwrap().text);
            assert_eq!(errors.len(), said, "{errors:?}");
        }
    }

    /// A `file` that names nothing takes its own caption with it: no submenu,
    /// and no error either — the menu around it is exactly what it was.
    #[test]
    fn an_include_of_nothing_is_not_a_row() {
        let mut errors = Vec::new();
        let entries = parse(
            r#"[
                { "caption": "Save", "command": "save" },
                { "caption": "Nope", "file": "menus/no-such-menu.json" }
            ]"#,
            "test",
            &mut errors,
        ).expect("a whole menu");
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(entries.len(), 1);
        assert!(matches!(entries[0], Entry::Item { .. }));
    }

    /// The one the editor ships is found whether or not the user folder has a
    /// copy of it yet, and it is a submenu like any other.
    #[test]
    fn the_git_menu_is_included_by_name() {
        let mut errors = Vec::new();
        let entries = parse(
            r#"[{ "caption": "Git", "file": "menus/git.json" }]"#,
            "test",
            &mut errors,
        ).expect("a whole menu");
        assert!(errors.is_empty(), "{errors:?}");
        let [Entry::Submenu { caption, children }] = &entries[..] else {
            panic!("expected one submenu, got {} entries", entries.len());
        };
        assert_eq!(caption, "Git");
        assert!(children.len() > 1);
    }

    /// A file that includes itself is one error, not a stack overflow.
    #[test]
    fn a_cycle_costs_one_error() {
        let mut errors = Vec::new();
        let mut open = vec![GIT.to_string()];
        let entries = include(GIT, &mut errors, &mut open);
        assert!(entries.is_empty());
        assert_eq!(errors.len(), 1);
    }

    #[test]
    fn nesting_and_separators() {
        let mut errors = Vec::new();
        let entries = parse(
            r#"[
                { "caption": "Save", "command": "save" },
                { "caption": "-" },
                { "caption": "More", "children": [
                    { "caption": "Deeper", "children": [
                        { "caption": "Quit", "command": "quit" }
                    ]}
                ]}
            ]"#,
            "test",
            &mut errors,
        ).expect("a whole menu");
        assert!(errors.is_empty(), "{errors:?}");
        assert!(matches!(entries[0], Entry::Item { .. }));
        assert!(matches!(entries[1], Entry::Separator));
        let Entry::Submenu { children, .. } = &entries[2] else {
            panic!("expected a submenu");
        };
        let Entry::Submenu { children, .. } = &children[0] else {
            panic!("expected a nested submenu");
        };
        assert!(matches!(children[0], Entry::Item { .. }));
    }

    #[test]
    fn a_bad_entry_costs_only_itself() {
        let mut errors = Vec::new();
        let entries = parse(
            r#"[
                { "caption": "Good", "command": "save" },
                { "caption": "Bad", "command": "no_such_command" },
                { "caption": "Also good", "command": "quit" }
            ]"#,
            "test",
            &mut errors,
        ).expect("a whole menu");
        assert_eq!(entries.len(), 2);
        assert_eq!(errors.len(), 1);
    }
}
