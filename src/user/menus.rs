//! Context menus as data.
//!
//! Three menus — the tab bar's, the editor's, and the file tree's — each a JSON
//! list of entries in the user folder. An entry is a caption plus either a
//! command (with optional args, exactly as in the keymap) or `children`, which
//! makes it a submenu; `"-"` is a separator. Nesting is arbitrary.
//!
//! Unlike the keymap, a user file **replaces** the default list rather than
//! layering onto it: merging two menus entry by entry has no meaning a user
//! could predict, and a menu you can empty is a menu you control.

use serde::Deserialize;
use serde_json::Value;

use crate::keymap::Command;

/// Which menu a right-click opens.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum MenuId {
    Tab,
    Editor,
    Tree,
}

impl MenuId {
    pub const ALL: &'static [MenuId] = &[MenuId::Tab, MenuId::Editor, MenuId::Tree];

    pub const fn file_name(self) -> &'static str {
        match self {
            MenuId::Tab => "menus/tab.json",
            MenuId::Editor => "menus/editor.json",
            MenuId::Tree => "menus/tree.json",
        }
    }

    pub const fn default_json(self) -> &'static str {
        match self {
            MenuId::Tab => include_str!("../../assets/menus/tab.json"),
            MenuId::Editor => include_str!("../../assets/menus/editor.json"),
            MenuId::Tree => include_str!("../../assets/menus/tree.json"),
        }
    }
}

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

#[derive(Default)]
pub struct Menus {
    pub tab: Vec<Entry>,
    pub editor: Vec<Entry>,
    pub tree: Vec<Entry>,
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
}

impl Menus {
    /// Built-in menus, each replaced by the user's file when there is one.
    pub fn load() -> Menus {
        let mut menus = Menus::default();
        for id in MenuId::ALL {
            let user = super::dir()
                .map(|d| d.join(id.file_name()))
                .and_then(|path| match std::fs::read_to_string(&path) {
                    Ok(text) => Some((text, path.display().to_string())),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                    Err(err) => {
                        menus.errors.push(format!("{}: {err}", path.display()));
                        None
                    }
                });
            let (text, origin) = match user {
                Some(user) => user,
                None => (id.default_json().to_string(), format!("built-in {}", id.file_name())),
            };
            let entries = parse(&text, &origin, &mut menus.errors);
            *menus.get_mut(*id) = entries;
        }
        menus
    }

    pub fn get(&self, id: MenuId) -> &[Entry] {
        match id {
            MenuId::Tab => &self.tab,
            MenuId::Editor => &self.editor,
            MenuId::Tree => &self.tree,
        }
    }

    fn get_mut(&mut self, id: MenuId) -> &mut Vec<Entry> {
        match id {
            MenuId::Tab => &mut self.tab,
            MenuId::Editor => &mut self.editor,
            MenuId::Tree => &mut self.tree,
        }
    }
}

pub(crate) fn parse(text: &str, origin: &str, errors: &mut Vec<String>) -> Vec<Entry> {
    let raw: Vec<RawEntry> = match super::jsonc::from_str(text) {
        Ok(raw) => raw,
        Err(err) => {
            errors.push(format!("{origin}: {err}"));
            return Vec::new();
        }
    };
    convert(raw, origin, errors)
}

/// One bad entry costs you that entry, never the rest of the menu.
fn convert(raw: Vec<RawEntry>, origin: &str, errors: &mut Vec<String>) -> Vec<Entry> {
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw {
        if entry.caption.trim() == "-" && entry.command.is_none() {
            out.push(Entry::Separator);
            continue;
        }
        if !entry.children.is_empty() {
            out.push(Entry::Submenu {
                caption: entry.caption,
                children: convert(entry.children, origin, errors),
            });
            continue;
        }
        let Some(name) = entry.command else {
            errors.push(format!(
                "{origin}: `{}` has neither a command nor children",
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
            let entries = parse(id.default_json(), "test", &mut errors);
            assert!(errors.is_empty(), "{:?}: {:?}", id, errors);
            assert!(!entries.is_empty(), "{id:?} is empty");
        }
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
        );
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
        );
        assert_eq!(entries.len(), 2);
        assert_eq!(errors.len(), 1);
    }
}
