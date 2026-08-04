//! The user folder: one directory holding everything the editor reads that the
//! user owns — `settings.json`, `keymap.json`, `mousemap.json`, the context
//! menus, `folders.json` and `session.json`.
//!
//! It is created on demand, and created *from the built-in templates*, so the
//! defaults are the documentation: the first time you open it you are looking
//! at a working copy of what the editor already does, not an empty folder.
//!
//! Location, in order: `$TEXTEDITOR_USER_DIR`, else `%APPDATA%\text-editor` on
//! Windows, else `$XDG_CONFIG_HOME/text-editor`, else `~/.config/text-editor`.
//! Every function here touches the filesystem, so none of them may be called
//! from the UI thread — dispatch through the fs worker or a one-shot thread.

pub mod folders;
pub mod jsonc;
pub mod menus;
pub mod schemes;
pub mod session;
pub mod settings;
pub mod theme;

use std::path::{Path, PathBuf};

/// The built-in maps. Also what gets written into a fresh user folder.
pub const DEFAULT_KEYMAP: &str = include_str!("../../assets/shortcuts/keymap.json");
pub const DEFAULT_MOUSEMAP: &str = include_str!("../../assets/shortcuts/mousemap.json");

pub const SETTINGS: &str = "settings.json";
pub const THEME: &str = "theme.json";
/// The two maps live together, because they are one question — what an input
/// means — asked of two devices.
pub const KEYMAP: &str = "shortcuts/keymap.json";
pub const MOUSEMAP: &str = "shortcuts/mousemap.json";
pub const SESSION: &str = "session.json";
/// Where the user drops `.sublime-syntax` files of their own. A folder rather
/// than a file, so adding a language is copying something in.
pub const SYNTAXES_README: &str = "syntaxes/README.md";
/// Same idea for colours: a folder of `.json` files, one scheme each, and
/// adding one is copying it in.
pub const SCHEMES_DIR: &str = "color-schemes";

/// The files laid down when the folder is created, and their contents. The
/// context menus are here too, so every one of them is visible and editable
/// from the moment the folder exists.
const TEMPLATES: &[(&str, &str)] = &[
    (SETTINGS, settings::DEFAULT_SETTINGS),
    (THEME, theme::DEFAULT_THEME),
    (KEYMAP, DEFAULT_KEYMAP),
    (MOUSEMAP, DEFAULT_MOUSEMAP),
    (
        menus::MenuId::Tab.file_name(),
        menus::MenuId::Tab.default_json(),
    ),
    (
        menus::MenuId::Editor.file_name(),
        menus::MenuId::Editor.default_json(),
    ),
    (
        menus::MenuId::Tree.file_name(),
        menus::MenuId::Tree.default_json(),
    ),
    (
        SYNTAXES_README,
        include_str!("../../assets/syntaxes/README.md"),
    ),
    (
        schemes::README,
        include_str!("../../assets/color-schemes/README.md"),
    ),
];

/// Where a file used to live, and where it lives now.
///
/// The user folder grew flat — `keymap.json`, `menu-tab.json` — and is now
/// sorted into `shortcuts/` and `menus/`. A folder that predates that is
/// carried across rather than left behind: `ensure` only ever *adds* missing
/// templates, so without this a user who had customised their keymap would
/// quietly be handed a fresh default one and never be told where theirs went.
/// The move happens once; after it the old names are simply absent.
const MOVED: &[(&str, &str)] = &[
    ("keymap.json", KEYMAP),
    ("mousemap.json", MOUSEMAP),
    ("menu-tab.json", "menus/tab.json"),
    ("menu-editor.json", "menus/editor.json"),
    ("menu-tree.json", "menus/tree.json"),
];

/// Files the folder is created *with* but that are not defaults of ours to put
/// back: they hold what the user has accumulated, not what the editor does.
/// `restore_default_config` leaves these alone — an empty `folders.json` is a
/// correct default and a terrible thing to restore over a list of projects.
const DATA_FILES: &[(&str, &str)] = &[(
    folders::FOLDERS,
    include_str!("../../assets/folders.json"),
)];

/// Write a settings-shaped struct as the user reads it: every entry under the
/// one line that says what it does.
///
/// By hand rather than through `to_string_pretty` because these files are
/// rewritten by the editor — a preference changed with a chord goes back to
/// the file it came from — and a plain serialisation would delete the
/// documentation the template shipped with the first time that happened. The
/// same function writes the template and writes the user's copy, so the two
/// cannot drift.
pub fn documented<T: serde::Serialize>(
    value: &T,
    docs: &[(&str, &str)],
) -> Result<String, String> {
    let value = serde_json::to_value(value).map_err(|e| e.to_string())?;
    let map = value.as_object().ok_or("not an object")?;
    let mut out = String::from("{\n");
    for (index, (field, doc)) in docs.iter().enumerate() {
        let value = map.get(*field).ok_or_else(|| format!("no entry `{field}`"))?;
        let value = serde_json::to_string(value).map_err(|e| e.to_string())?;
        out.push_str(&format!("  // {doc}\n  {field:?}: {value}"));
        out.push_str(if index + 1 == docs.len() { "\n" } else { ",\n\n" });
    }
    out.push_str("}\n");
    Ok(out)
}

/// A template in `assets/` has to *be* what the code would write, or the file
/// the user is handed documents a version of the editor that no longer exists.
/// The test asserts it; `TEXTEDITOR_REGEN=1 cargo test` writes it instead, so
/// adding a setting is adding a line to `DOCS` and rerunning the tests.
#[cfg(test)]
pub fn expect_asset(relative: &str, shipped: &str, produced: &str) {
    if std::env::var_os("TEXTEDITOR_REGEN").is_some() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, produced).unwrap();
        return;
    }
    assert_eq!(
        shipped, produced,
        "{relative} is stale — regenerate it with TEXTEDITOR_REGEN=1 cargo test"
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

pub fn dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("TEXTEDITOR_USER_DIR") {
        return Some(PathBuf::from(path));
    }
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    }?;
    Some(base.join("text-editor"))
}

/// Where language servers the editor installed for itself live.
///
/// Its own prefix, never the system's: installing a server must not need root,
/// must not fight with what a project or a distribution already put on `PATH`,
/// and must be undoable by deleting one directory. Data, not configuration, so
/// it sits under `$XDG_DATA_HOME` rather than in the user folder —
/// `$TEXTEDITOR_SERVERS_DIR` overrides it.
pub fn servers_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("TEXTEDITOR_SERVERS_DIR") {
        return Some(PathBuf::from(path));
    }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
    }?;
    Some(base.join("text-editor").join("servers"))
}

/// Where an installed server's executable can end up: one directory per
/// ecosystem's idea of where binaries go. Looked at in order when resolving a
/// server's command, before falling back to `PATH`.
pub fn server_bin_dirs() -> Vec<PathBuf> {
    let Some(root) = servers_dir() else {
        return Vec::new();
    };
    vec![
        root.join("bin"),
        root.join("venv").join("bin"),
        root.join("venv").join("Scripts"),
        root.join("gems").join("bin"),
    ]
}

/// `$TEXTEDITOR_KEYMAP` still wins, so an existing override keeps working.
pub fn keymap_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("TEXTEDITOR_KEYMAP") {
        return Some(PathBuf::from(path));
    }
    dir().map(|d| d.join(KEYMAP))
}

pub fn mousemap_path() -> Option<PathBuf> {
    dir().map(|d| d.join(MOUSEMAP))
}

pub fn settings_path() -> Option<PathBuf> {
    dir().map(|d| d.join(SETTINGS))
}

pub fn theme_path() -> Option<PathBuf> {
    dir().map(|d| d.join(THEME))
}

/// The folder of colour schemes. One `.json` per scheme, listed when the
/// switcher is opened and read when one is picked — never both at once, and
/// never at start-up.
pub fn schemes_dir() -> Option<PathBuf> {
    dir().map(|d| d.join(SCHEMES_DIR))
}

pub fn session_path() -> Option<PathBuf> {
    dir().map(|d| d.join(SESSION))
}

/// True for a file whose contents change how input is interpreted, so saving
/// or externally editing one can reload the map.
pub fn is_settings_file(path: &Path) -> bool {
    let menu_files = menus::MenuId::ALL
        .iter()
        .map(|id| dir().map(|d| d.join(id.file_name())));
    [settings_path(), theme_path(), keymap_path(), mousemap_path()]
        .into_iter()
        .chain(menu_files)
        .flatten()
        .any(|p| p == path)
        // A scheme is only reread when it is picked, but the one in force is
        // in the theme the editor is drawing with right now, so saving it has
        // to reach the screen the way editing `theme.json` does.
        || schemes_dir().is_some_and(|d| path.parent() == Some(d.as_path()))
}

/// Create the folder and any missing template file, then hand back the folder.
/// Existing files are never rewritten — this is the user's copy.
pub fn ensure() -> Result<PathBuf, String> {
    ensure_in(&dir().ok_or("no config directory")?)
}

fn ensure_in(dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    migrate_in(dir);
    for (name, template) in TEMPLATES.iter().chain(DATA_FILES) {
        let path = dir.join(name);
        if !path.exists() {
            // A template may live in a folder of its own — the folder is part
            // of what the user is being handed.
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::write(&path, template).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(dir.to_path_buf())
}

/// Carry a folder laid out the old way across to the new one.
///
/// Best effort and silent: a move that fails leaves the old file exactly where
/// it was, and the worst outcome is the default of that file being used until
/// the user moves it themselves. Nothing is overwritten — a folder that
/// already has the new file keeps it.
fn migrate_in(dir: &Path) {
    for (old, new) in MOVED {
        let from = dir.join(old);
        let to = dir.join(new);
        if !from.is_file() || to.exists() {
            continue;
        }
        if let Some(parent) = to.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // Rename first: it keeps the file's identity, so an editor with it
        // open is looking at the same inode. A copy is the fallback for the
        // folder living across a mount point from itself, which it does not.
        if std::fs::rename(&from, &to).is_err() && std::fs::copy(&from, &to).is_ok() {
            let _ = std::fs::remove_file(&from);
        }
    }
}

/// Put every template back the way it ships, overwriting what is there.
///
/// The one function in this file that destroys the user's work, which is the
/// whole point of it: `restore_default_config` is for a folder that has been
/// edited into a corner — a keymap that will not parse, a menu with nothing in
/// it — and half a restore would leave exactly the file that was wrong. It
/// touches only the templates: `session.json` and `syntaxes/` are not defaults
/// of ours to reinstate.
pub fn restore_defaults() -> Result<PathBuf, String> {
    let dir = dir().ok_or("no config directory")?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for (name, template) in TEMPLATES {
        // Through `path_for`, so an overridden `$TEXTEDITOR_KEYMAP` is the file
        // that gets restored — the one the editor actually reads.
        let path = path_for(name).ok_or("no config directory")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, template).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(dir)
}

/// Same, but hand back one file inside it — what a menu entry that opens the
/// keymap needs. Honours the per-file overrides, so `$TEXTEDITOR_KEYMAP` opens
/// the file the editor actually reads.
pub fn ensure_file(name: &str) -> Result<PathBuf, String> {
    ensure()?;
    let path = path_for(name).ok_or("no config directory")?;
    if !path.exists() {
        let template = TEMPLATES
            .iter()
            .chain(DATA_FILES)
            .find(|(n, _)| *n == name)
            .map(|(_, t)| *t)
            .unwrap_or("[]\n");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, template).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder comes up with working copies of the built-in maps, and a
    /// second call never touches what the user has edited.
    #[test]
    fn templates_are_written_once() {
        let dir = std::env::temp_dir().join(format!("text-editor-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        ensure_in(&dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join(KEYMAP)).unwrap(),
            DEFAULT_KEYMAP
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(MOUSEMAP)).unwrap(),
            DEFAULT_MOUSEMAP
        );

        std::fs::write(dir.join(KEYMAP), "[]").unwrap();
        ensure_in(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(KEYMAP)).unwrap(), "[]");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn path_for(name: &str) -> Option<PathBuf> {
    match name {
        SETTINGS => settings_path(),
        THEME => theme_path(),
        folders::FOLDERS => folders::path(),
        KEYMAP => keymap_path(),
        MOUSEMAP => mousemap_path(),
        SESSION => session_path(),
        other => dir().map(|d| d.join(other)),
    }
}
