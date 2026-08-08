//! The user folder: one directory holding everything the editor reads that the
//! user owns, sorted into one folder per question it answers — `settings/` how
//! the editor behaves, `theme/` how it looks and the colours it is drawn in,
//! `shortcuts/` and `menus/` what an input means, `session/` where you were.
//!
//! It is created on demand, and created *from the built-in templates*, so the
//! defaults are the documentation: the first time you open it you are looking
//! at a working copy of what the editor already does, not an empty folder.
//!
//! **The editor is portable.** Everything it keeps lives beside the binary —
//! `<the folder the executable is in>/user`, `…/servers`, `…/run` — so an
//! install is one directory you can move to another disk, copy to another
//! machine or delete, and nothing of the editor's is left anywhere else.
//! Location, in order: `$TEXTEDITOR_USER_DIR`, else beside the executable when
//! that folder can be written to, else the platform's config directory —
//! `%APPDATA%\text-editor`, `$XDG_CONFIG_HOME/text-editor`,
//! `~/.config/text-editor` — for the case where it cannot, which is a binary
//! in `/usr/bin` put there by a package manager.
//! Every function here touches the filesystem, so none of them may be called
//! from the UI thread — dispatch through the fs worker or a one-shot thread.

pub mod folders;
pub mod git;
pub mod jsonc;
pub mod language_tool;
pub mod lsp;
pub mod menus;
pub mod places;
pub mod schemes;
pub mod session;
pub mod settings;
pub mod theme;
pub mod undo;

use std::path::{Path, PathBuf};

/// The built-in maps. Also what gets written into a fresh user folder.
pub const DEFAULT_KEYMAP: &str = include_str!("../../assets/shortcuts/keymap.json");
pub const DEFAULT_MOUSEMAP: &str = include_str!("../../assets/shortcuts/mousemap.json");

/// What the editor does, as opposed to what it looks like: `settings/` holds
/// the preferences and the prose checker's configuration, both of them answers
/// to "how should it behave".
pub const SETTINGS: &str = "settings/settings.json";
/// What it looks like: the geometry, and beside it the colours it is drawn in.
/// One folder, because a look is the two of them together — you tune
/// `theme.json` and swap a scheme, and both questions are asked here.
pub const THEME: &str = "theme/theme.json";
/// The two maps live together, because they are one question — what an input
/// means — asked of two devices.
pub const KEYMAP: &str = "shortcuts/keymap.json";
pub const MOUSEMAP: &str = "shortcuts/mousemap.json";
/// Where you were, rather than what you chose: `session/` holds what was open,
/// where you were in files that no longer are, and the folders you work in.
/// None of it is a default of ours — it is what the editor accumulated.
pub const SESSION: &str = "session/session.json";
/// Where the user drops `.sublime-syntax` files of their own. A folder rather
/// than a file, so adding a language is copying something in.
pub const SYNTAXES_README: &str = "syntaxes/README.md";
/// Same idea for colours: a folder of `.json` files, one scheme each, and
/// adding one is copying it in.
pub const SCHEMES_DIR: &str = "theme/color-schemes";
/// Fonts the user drops in, the way they drop in schemes and syntaxes. Named
/// by `settings.json`; a name nothing answers to leaves the built-in font in
/// force rather than being an error, because the editor still has to be
/// readable enough to fix the typo.
pub const FONTS_DIR: &str = "fonts";
/// The note that makes the folder exist and says what to put in it.
pub const FONTS_README: &str = "fonts/README.md";

/// The files laid down when the folder is created, and their contents. The
/// context menus are here too, so every one of them is visible and editable
/// from the moment the folder exists.
///
/// `assets/` is laid out the same way, so each template sits at the path it
/// will have in the user folder — `assets/theme/color-schemes/dark.json`
/// becomes `<user>/theme/color-schemes/dark.json`. Sorting the folder by the
/// question a file answers is only half the job if the copy it is made from is
/// somewhere else entirely; a file that moves here moves there in the same
/// change.
const TEMPLATES: &[(&str, &str)] = &[
    (SETTINGS, settings::DEFAULT_SETTINGS),
    (THEME, theme::DEFAULT_THEME),
    (language_tool::LANGUAGE_TOOL, language_tool::DEFAULT_LANGUAGE_TOOL),
    (lsp::LSP, lsp::DEFAULT_LSP),
    (git::GIT, git::DEFAULT_GIT),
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
    // Not a menu a right-click opens: the list two of them include, which is
    // why it is named here rather than by a `MenuId`.
    (menus::GIT, menus::DEFAULT_GIT),
    (
        SYNTAXES_README,
        include_str!("../../assets/syntaxes/README.md"),
    ),
    (
        schemes::README,
        include_str!("../../assets/theme/color-schemes/README.md"),
    ),
    (FONTS_README, include_str!("../../assets/fonts/README.md")),
];

/// Where a file used to live, and where it lives now.
///
/// The user folder grew flat — `keymap.json`, `settings.json`, `theme.json`
/// all at the top level — and is now sorted into one folder per question:
/// `settings/`, `theme/`, `session/`, `shortcuts/`, `menus/`. A folder that predates any of that is
/// carried across rather than left behind: `ensure` only ever *adds* missing
/// templates, so without this a user who had customised their keymap would
/// quietly be handed a fresh default one and never be told where theirs went.
/// The move happens once; after it the old names are simply absent.
const MOVED: &[(&str, &str)] = &[
    ("keymap.json", KEYMAP),
    // The prose checker's file, named for what it configures rather than for
    // the word "language", which in an editor means the language of the code.
    ("language.json", language_tool::LANGUAGE_TOOL),
    ("language-tool.json", language_tool::LANGUAGE_TOOL),
    ("mousemap.json", MOUSEMAP),
    ("menu-tab.json", "menus/tab.json"),
    ("menu-editor.json", "menus/editor.json"),
    ("menu-tree.json", "menus/tree.json"),
    // The rest of the flat folder, sorted by the question each file answers:
    // how it behaves, how it looks, and where you were.
    ("settings.json", SETTINGS),
    ("theme.json", THEME),
    ("session.json", SESSION),
    ("places.bin", places::PLACES),
    ("folders.json", folders::FOLDERS),
];

/// The same, for a folder: `color-schemes/` is now `theme/color-schemes/`,
/// and the user's own schemes are in it. Separate from [`MOVED`] because a
/// directory moves by rename or by copying its contents, never by `fs::copy`.
const MOVED_DIRS: &[(&str, &str)] = &[("color-schemes", SCHEMES_DIR)];

/// Files the folder is created *with* but that are not defaults of ours to put
/// back: they hold what the user has accumulated, not what the editor does.
/// `restore_default_config` leaves these alone — an empty `folders.json` is a
/// correct default and a terrible thing to restore over a list of projects.
const DATA_FILES: &[(&str, &str)] = &[
    (
        folders::FOLDERS,
        include_str!("../../assets/session/folders.json"),
    ),
    // The prose checker's two lists, for the same reason: they are what the
    // user accepted and what they switched off, one click at a time. Created
    // empty so the folder says they exist and can be hand-edited, never put
    // back over what has accumulated in them.
    (
        language_tool::IGNORED_WORDS,
        language_tool::DEFAULT_IGNORED_WORDS,
    ),
    (
        language_tool::SKIPPED_FILES,
        language_tool::DEFAULT_SKIPPED_FILES,
    ),
];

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
    static ROOT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        // Canonicalised, so a symlink on `PATH` pointing into the install
        // folder finds the install folder rather than `~/.local/bin`.
        let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
        let dir = exe.parent()?.to_path_buf();
        // Writable is asked by writing: permission bits lie about read-only
        // mounts, about ACLs, and about being root.
        let probe = dir.join(format!(".text-editor-write-test-{}", std::process::id()));
        match std::fs::write(&probe, b"") {
            Ok(()) => {
                let _ = std::fs::remove_file(&probe);
                Some(dir)
            }
            Err(_) => None,
        }
    })
    .as_deref()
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
    Some(base.join("text-editor"))
}

/// Where the user's files live: `user/` inside the install, or the platform's
/// config directory when there is no writable install folder.
pub fn dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("TEXTEDITOR_USER_DIR") {
        return Some(PathBuf::from(path));
    }
    match portable_root() {
        Some(root) => Some(root.join("user")),
        None => platform_dir(true),
    }
}

/// Where language servers the editor installed for itself live.
///
/// Its own prefix, never the system's: installing a server must not need root,
/// must not fight with what a project or a distribution already put on `PATH`,
/// and must be undoable by deleting one directory. Data, not configuration, so
/// it is `servers/` beside the binary rather than inside the user folder —
/// `$TEXTEDITOR_SERVERS_DIR` overrides it.
pub fn servers_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("TEXTEDITOR_SERVERS_DIR") {
        return Some(PathBuf::from(path));
    }
    match portable_root() {
        Some(root) => Some(root.join("servers")),
        None => platform_dir(false).map(|d| d.join("servers")),
    }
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

/// What the prose checker asks and where. Watched like the rest, because the
/// editor writes it too: "ignore this word" is a line appended to it.
pub fn language_tool_path() -> Option<PathBuf> {
    dir().map(|d| d.join(language_tool::LANGUAGE_TOOL))
}

/// The words it accepts and the files it leaves alone: two lists the editor
/// appends to, each in a file of its own so that adding one word does not
/// rewrite the settings beside it. Watched like the rest — a word deleted by
/// hand has to take the squiggle back.
pub fn ignored_words_path() -> Option<PathBuf> {
    dir().map(|d| d.join(language_tool::IGNORED_WORDS))
}

pub fn skipped_files_path() -> Option<PathBuf> {
    dir().map(|d| d.join(language_tool::SKIPPED_FILES))
}

/// What the language server is asked and how its answers are shown. Watched
/// like the rest; the editor never writes it.
pub fn lsp_path() -> Option<PathBuf> {
    dir().map(|d| d.join(lsp::LSP))
}

/// The argv the Git menu runs. Watched and never written, like `lsp.json`.
pub fn git_settings_path() -> Option<PathBuf> {
    dir().map(|d| d.join(git::GIT))
}

/// The folder of colour schemes. One `.json` per scheme, listed when the
/// switcher is opened and read when one is picked — never both at once, and
/// never at start-up.
pub fn schemes_dir() -> Option<PathBuf> {
    dir().map(|d| d.join(SCHEMES_DIR))
}

/// The folder of fonts. Read once, at start and on a settings reload: adding a
/// font to the atlas rebuilds it, so it is not something to redo per frame.
pub fn fonts_dir() -> Option<PathBuf> {
    dir().map(|d| d.join(FONTS_DIR))
}

pub fn session_path() -> Option<PathBuf> {
    dir().map(|d| d.join(SESSION))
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

/// Which of the editor's own files a path is, when it is one of them.
///
/// The point of naming them one by one is that a change to one of these is a
/// reason to re-read *that* file and nothing else. Re-reading the lot means
/// `settings.json` — the file the editor only writes on the way out — coming
/// back over preferences the user changed with a chord this session, so
/// ignoring a word would quietly undo their zoom.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UserFile {
    /// `settings.json`: how the editor behaves.
    Settings,
    /// `theme.json` or a scheme under `color-schemes/`: how it looks.
    Theme,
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
    /// `folders.json`: the workspaces on offer.
    Folders,
}

/// The file this path is, if the editor holds its contents in memory and would
/// have to re-read it to stay in step.
pub fn user_file(path: &Path) -> Option<UserFile> {
    let is = |p: Option<PathBuf>| p.is_some_and(|p| p == path);
    if is(settings_path()) {
        return Some(UserFile::Settings);
    }
    if is(theme_path()) {
        return Some(UserFile::Theme);
    }
    // A scheme is only reread when it is picked, but the one in force is in
    // the theme the editor is drawing with right now, so saving it has to
    // reach the screen the way editing `theme.json` does.
    if schemes_dir().is_some_and(|d| path.parent() == Some(d.as_path())) {
        return Some(UserFile::Theme);
    }
    if is(keymap_path()) || is(mousemap_path()) {
        return Some(UserFile::Keymap);
    }
    // The checker's three files answer to one reload: the two lists are held
    // in the same struct as the settings, so re-reading is `LanguageTool::load`
    // whichever of them moved. That is still "exactly the file that changed" —
    // the state and all three files agree at every moment, because every one of
    // them is written back the instant the editor changes it.
    if is(language_tool_path()) || is(ignored_words_path()) || is(skipped_files_path()) {
        return Some(UserFile::LanguageTool);
    }
    if is(lsp_path()) {
        return Some(UserFile::Lsp);
    }
    if is(git_settings_path()) {
        return Some(UserFile::Git);
    }
    if folders::is_folders_file(path) {
        return Some(UserFile::Folders);
    }
    // Any file in `menus/`, not the three by name: a menu may keep a submenu
    // in a file of its own (`"file": "menus/git.json"`), and the editor holds
    // that file's contents in memory exactly as it holds the menu that
    // included it — so saving it has to reach the screen the same way.
    if dir().is_some_and(|d| path.parent() == Some(d.join("menus").as_path())) {
        return Some(UserFile::Menus);
    }
    None
}

/// Carry a folder from before the editor was portable into the install.
///
/// The editor used to keep the user's files in `~/.config/text-editor` and its
/// language servers in `~/.local/share/text-editor`; it now keeps both beside
/// the binary. Without this, an existing install would come up on the day of
/// that change with default settings, an empty session and no servers, and the
/// files it stopped reading would sit in the home directory forever.
///
/// A *move*, not a copy: leaving the old folder behind would mean two folders
/// that disagree, and the whole point of a portable install is that there is
/// one. The old folder only goes when everything in it arrived, and nothing
/// happens at all once the new one exists — which, after the first run, is
/// always. Best effort and silent: the worst outcome is the editor coming up
/// with its defaults, which is what it would have done anyway.
///
/// Called from `main`, before anything is read. It costs one `exists` on a
/// path that is there, every run after the first.
pub fn adopt_legacy() {
    if std::env::var_os("TEXTEDITOR_USER_DIR").is_none() {
        if let (Some(new), Some(old)) = (dir(), platform_dir(true)) {
            move_tree(&old, &new);
        }
    }
    if std::env::var_os("TEXTEDITOR_SERVERS_DIR").is_none() {
        if let (Some(new), Some(old)) = (servers_dir(), platform_dir(false).map(|d| d.join("servers")))
        {
            move_tree(&old, &new);
        }
    }
}

/// Move a directory, contents and all, when the destination does not exist yet
/// and the source does. Renamed if the two are on one filesystem — an install
/// on another disk is the case this exists for, so usually they are not, and
/// then it is a copy followed by taking the original away.
fn move_tree(from: &Path, to: &Path) {
    if from == to || !from.is_dir() || to.exists() {
        return;
    }
    if let Some(parent) = to.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::rename(from, to).is_ok() {
        return;
    }
    if copy_tree(from, to, 0) {
        let _ = std::fs::remove_dir_all(from);
    }
}

/// How deep the copy will go. A user folder is two levels and a `servers` tree
/// is a package manager's, so this is far past either — it is here so that a
/// symlink pointing at its own ancestor ends the walk instead of the process.
const MAX_DEPTH: usize = 32;

/// Copy a directory recursively. True when every entry arrived — the original
/// is only removed on a true, so a half-copy leaves the user's files where
/// they are and the editor reading its defaults.
///
/// Recursion is bounded by the user folder, which is `settings`, `theme` (and
/// the schemes inside it), `session`, `shortcuts`, `menus` and `syntaxes` — and
/// by an install's `servers`,
/// which is a package tree. Neither is walked per frame or ever again: this
/// runs once in the life of an install.
fn copy_tree(from: &Path, to: &Path, depth: usize) -> bool {
    if depth > MAX_DEPTH || std::fs::create_dir_all(to).is_err() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(from) else {
        return false;
    };
    let mut ok = true;
    for entry in entries.flatten() {
        let target = to.join(entry.file_name());
        // What a link points *at*, rather than the link: a `servers` tree made
        // by npm is full of them, and a copy of a link into a folder that is
        // about to be deleted is a copy of nothing.
        ok &= match std::fs::metadata(entry.path()) {
            Ok(meta) if meta.is_dir() => copy_tree(&entry.path(), &target, depth + 1),
            Ok(_) => std::fs::copy(entry.path(), &target).is_ok(),
            Err(_) => false,
        };
    }
    ok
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
    for (old, new) in MOVED_DIRS {
        // `move_tree` already answers "not there", "already arrived" and
        // "across a mount point" the way this wants them answered.
        move_tree(&dir.join(old), &dir.join(new));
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
    let files = templates_at().ok_or("no config directory")?;
    restore_files(&files)?;
    Ok(dir)
}

/// Write each of them, overwriting. Split out so the test can hand it a folder
/// of its own: what a restore *does* is this, and what it must not do — touch
/// anything not in the list — is a property of the list, which is
/// [`TEMPLATES`].
fn restore_files(files: &[(PathBuf, &'static str)]) -> Result<(), String> {
    for (path, template) in files {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(path, template).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// The files [`restore_defaults`] will write, at the paths it will write them
/// to — through `path_for`, so an overridden `$TEXTEDITOR_KEYMAP` is the file
/// that gets restored, the one the editor actually reads.
///
/// Exactly that list and nothing else: what the folder holds besides them — the
/// schemes and syntaxes dropped in, the session, the folders and the words the
/// checker was told to accept ([`DATA_FILES`]) — is the user's, and a restore
/// leaves it exactly as it found it.
fn templates_at() -> Option<Vec<(PathBuf, &'static str)>> {
    TEMPLATES
        .iter()
        .map(|(name, template)| path_for(name).map(|path| (path, *template)))
        .collect()
}

/// The same paths, alone: handed to the caller so it can mark them as its own
/// writes before asking for the restore. Every one of them is watched, and
/// without the mark the editor would read back a dozen files it has just
/// written itself.
pub fn template_paths() -> Vec<PathBuf> {
    templates_at().unwrap_or_default().into_iter().map(|(path, _)| path).collect()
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

    /// A flat folder is sorted into the folders it is now, edits and all —
    /// the file the user customised is the one they had, in its new place,
    /// and `ensure` does not hand them a fresh default beside it.
    #[test]
    fn a_flat_folder_is_sorted_into_folders() {
        let dir = std::env::temp_dir().join(format!("text-editor-sort-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("color-schemes")).unwrap();
        for (name, text) in [
            ("settings.json", "{ \"font_size\": 30 }"),
            ("theme.json", "{ \"tabbar_height\": 12 }"),
            ("language-tool.json", "{ \"enabled\": false }"),
            ("session.json", "{}"),
            ("folders.json", "[\"/tmp\"]"),
            ("places.bin", "not really"),
            ("color-schemes/mine.json", "{}"),
        ] {
            std::fs::write(dir.join(name), text).unwrap();
        }

        ensure_in(&dir).unwrap();

        assert_eq!(
            std::fs::read_to_string(dir.join(SETTINGS)).unwrap(),
            "{ \"font_size\": 30 }"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(THEME)).unwrap(),
            "{ \"tabbar_height\": 12 }"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(language_tool::LANGUAGE_TOOL)).unwrap(),
            "{ \"enabled\": false }"
        );
        assert_eq!(std::fs::read_to_string(dir.join(SESSION)).unwrap(), "{}");
        assert_eq!(
            std::fs::read_to_string(dir.join(folders::FOLDERS)).unwrap(),
            "[\"/tmp\"]"
        );
        assert!(dir.join(places::PLACES).is_file());
        assert!(dir.join(SCHEMES_DIR).join("mine.json").is_file());
        // And nothing is left at the top level pretending to still be read.
        for stale in ["settings.json", "theme.json", "session.json", "color-schemes"] {
            assert!(!dir.join(stale).exists(), "{stale} is still there");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A restore puts our files back however they had been edited, and leaves
    /// everything else in the folder exactly where it was: the schemes and
    /// syntaxes dropped in, the session, and the lists that grew.
    #[test]
    fn a_restore_rewrites_ours_and_only_ours() {
        let dir = std::env::temp_dir().join(format!("text-editor-restore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        ensure_in(&dir).unwrap();

        // Ours, edited into a corner — the reason a restore exists.
        std::fs::write(dir.join(KEYMAP), "not json at all").unwrap();
        std::fs::write(dir.join(SETTINGS), "{ \"font_size\": 30 }").unwrap();
        // Theirs: a scheme, a syntax, the session, and two lists that grew.
        for (name, text) in [
            (SESSION, "{ \"tabs\": [] }"),
            (folders::FOLDERS, "[\"/tmp\"]"),
            (language_tool::IGNORED_WORDS, "[\"rustacean\"]"),
            ("theme/color-schemes/mine.json", "{}"),
            ("syntaxes/mine.sublime-syntax", "name: mine"),
        ] {
            std::fs::write(dir.join(name), text).unwrap();
        }

        let files: Vec<(PathBuf, &'static str)> = TEMPLATES
            .iter()
            .map(|(name, template)| (dir.join(name), *template))
            .collect();
        restore_files(&files).unwrap();

        assert_eq!(std::fs::read_to_string(dir.join(KEYMAP)).unwrap(), DEFAULT_KEYMAP);
        assert_eq!(
            std::fs::read_to_string(dir.join(SETTINGS)).unwrap(),
            settings::DEFAULT_SETTINGS
        );
        for (name, text) in [
            (SESSION, "{ \"tabs\": [] }"),
            (folders::FOLDERS, "[\"/tmp\"]"),
            (language_tool::IGNORED_WORDS, "[\"rustacean\"]"),
            ("theme/color-schemes/mine.json", "{}"),
            ("syntaxes/mine.sublime-syntax", "name: mine"),
        ] {
            assert_eq!(
                std::fs::read_to_string(dir.join(name)).unwrap(),
                text,
                "{name} is the user's and was rewritten"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder from before the editor was portable arrives whole, and does
    /// not stay behind — one install, one copy of the user's files.
    #[test]
    fn a_legacy_folder_is_moved_in_whole() {
        let root = std::env::temp_dir().join(format!("text-editor-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (old, new) = (root.join("old"), root.join("new"));
        std::fs::create_dir_all(old.join("shortcuts")).unwrap();
        std::fs::write(old.join("settings.json"), "{}").unwrap();
        std::fs::write(old.join("shortcuts/keymap.json"), "[]").unwrap();

        move_tree(&old, &new);
        assert_eq!(std::fs::read_to_string(new.join("settings.json")).unwrap(), "{}");
        assert_eq!(std::fs::read_to_string(new.join("shortcuts/keymap.json")).unwrap(), "[]");
        assert!(!old.exists(), "the old folder is gone, not duplicated");

        // And a second run is a no-op: what is already there is the user's.
        std::fs::create_dir_all(old.join("shortcuts")).unwrap();
        std::fs::write(old.join("settings.json"), "stale").unwrap();
        move_tree(&old, &new);
        assert_eq!(std::fs::read_to_string(new.join("settings.json")).unwrap(), "{}");
        assert!(old.exists(), "a destination that exists is never overwritten");

        let _ = std::fs::remove_dir_all(&root);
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
