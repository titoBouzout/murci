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
//! Location, in order: `$MURCI_USER_DIR`, else beside the executable when
//! that folder can be written to, else the platform's config directory —
//! `%APPDATA%\murci`, `$XDG_CONFIG_HOME/murci`,
//! `~/.config/murci` — for the case where it cannot, which is a binary
//! in `/usr/bin` put there by a package manager.
//! Every function here touches the filesystem, so none of them may be called
//! from the UI thread — dispatch through the fs worker or a one-shot thread.

pub mod colors;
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
/// What it looks like: the geometry in one file, the colours of the interface
/// in the other. One folder, because a look is the two of them together — you
/// tune the gaps and you pick the colours in the same sitting.
///
/// Neither of them is the colour of the *code* or of the page it is on: that
/// is a color scheme in `color-schemes/`, which is Sublime's division between
/// a color scheme and a theme.
pub const THEME: &str = "theme/theme.json";
pub const COLORS: &str = "theme/colors.json";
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
/// Where you were, rather than what you chose: `session/` holds what was open,
/// where you were in files that no longer are, and the folders you work in.
/// None of it is a default of ours — it is what the editor accumulated.
pub const SESSION: &str = "session/session.json";
/// Where the user drops `.sublime-syntax` files of their own. A folder rather
/// than a file, so adding a language is copying something in.
pub const SYNTAXES_README: &str = "syntaxes/README.md";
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
/// will have in the user folder — `assets/theme/colors.json`
/// becomes `<user>/theme/colors.json`. Sorting the folder by the
/// question a file answers is only half the job if the copy it is made from is
/// somewhere else entirely; a file that moves here moves there in the same
/// change.
const TEMPLATES: &[(&str, &str)] = &[
    (SETTINGS, settings::DEFAULT_SETTINGS),
    (EDITOR, settings::DEFAULT_EDITOR),
    (THEME, theme::DEFAULT_THEME),
    (language_tool::LANGUAGE_TOOL, language_tool::DEFAULT_LANGUAGE_TOOL),
    (lsp::LSP, lsp::DEFAULT_LSP),
    (git::GIT, git::DEFAULT_GIT),
    (find::FIND, find::DEFAULT_FIND),
    (format::FORMAT, format::DEFAULT_FORMAT),
    (KEYMAP, DEFAULT_KEYMAP),
    (MOUSEMAP, DEFAULT_MOUSEMAP),
    (KEYMAP_TREE, DEFAULT_KEYMAP_TREE),
    (MOUSEMAP_TREE, DEFAULT_MOUSEMAP_TREE),
    (KEYMAP_PALETTE, DEFAULT_KEYMAP_PALETTE),
    (KEYMAP_FIELD, DEFAULT_KEYMAP_FIELD),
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
        menus::MenuId::Widget.file_name(),
        menus::MenuId::Widget.default_json(),
    ),
    // Not a menu a right-click opens: the list two of them include, which is
    // why it is named here rather than by a `MenuId`.
    (menus::GIT, menus::DEFAULT_GIT),
    (menus::LSP, menus::DEFAULT_LSP),
    (
        SYNTAXES_README,
        include_str!("../../assets/syntaxes/README.md"),
    ),
    (
        color_scheme::README,
        include_str!("../../assets/color-schemes/README.md"),
    ),
    (COLORS, colors::DEFAULT_COLORS),
    (FONTS_README, include_str!("../../assets/fonts/README.md")),
];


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
        // On the line with its name, unless it holds a shape of its own —
        // then it is laid out over several lines and indented to sit under
        // the name. A list of four numbers reads as a list of four numbers;
        // a map of maps, which is what to say to each language server, is a
        // line four hundred characters long in a file whose whole point is
        // that a person edits it.
        let value = match nested(value) {
            true => indented(&serde_json::to_string_pretty(value).map_err(|e| e.to_string())?),
            false => serde_json::to_string(value).map_err(|e| e.to_string())?,
        };
        out.push_str(&format!("  // {doc}\n  {field:?}: {value}"));
        out.push_str(if index + 1 == docs.len() { "\n" } else { ",\n\n" });
    }
    out.push_str("}\n");
    Ok(out)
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

/// Write one of our files, making the folder it lives in if it is not there
/// yet, and hand back what was written.
///
/// The text is returned rather than dropped because every write of ours is
/// marked in `self_writes` by what it holds: the watcher's report of it is
/// then recognised as ours and dropped, instead of being read back over the
/// answer that caused it (the sixth rule).
pub fn write_user(path: Option<PathBuf>, text: &str) -> Result<String, String> {
    let path = path.ok_or("no config directory")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(text.to_string())
}

/// A template in `assets/` has to *be* what the code would write, or the file
/// the user is handed documents a version of the editor that no longer exists.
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
    static ROOT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        // Canonicalised, so a symlink on `PATH` pointing into the install
        // folder finds the install folder rather than `~/.local/bin`.
        let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
        let dir = exe.parent()?.to_path_buf();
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
    if let Some(path) = std::env::var_os("MURCI_USER_DIR") {
        return Some(PathBuf::from(path));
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
pub fn subprocess_dir() -> Option<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "murci-{}",
        std::env::var("USER").unwrap_or_else(|_| "anon".into())
    ));
    std::fs::create_dir_all(&path).ok()?;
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
    if let Some(path) = std::env::var_os("MURCI_SERVERS_DIR") {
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

/// `$MURCI_KEYMAP` still wins, so an existing override keeps working.
pub fn keymap_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MURCI_KEYMAP") {
        return Some(PathBuf::from(path));
    }
    dir().map(|d| d.join(KEYMAP))
}

pub fn settings_path() -> Option<PathBuf> {
    dir().map(|d| d.join(SETTINGS))
}

pub fn editor_path() -> Option<PathBuf> {
    dir().map(|d| d.join(EDITOR))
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

/// What a find-files walk leaves out. Watched and never written, like
/// `git.json`.
pub fn find_settings_path() -> Option<PathBuf> {
    dir().map(|d| d.join(find::FIND))
}

/// How a file is laid out, and by what. Watched like the rest, and written
/// back when the settings window moves one of its answers.
pub fn format_settings_path() -> Option<PathBuf> {
    dir().map(|d| d.join(format::FORMAT))
}

/// The colours of the interface. Watched like the rest, and written back when
/// the settings window picks one — see `colors::Colors::save`.
pub fn colors_path() -> Option<PathBuf> {
    dir().map(|d| d.join(COLORS))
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
    /// `colors.json`: every colour the interface is drawn in. Its own kind,
    /// not the geometry's — they are two files, they change for different
    /// reasons, and reading one of them is not a reason to read the other.
    Colors,
    /// A scheme under `color-schemes/`: how the code and its page look.
    ColorScheme,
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
    /// `folders.json`: the folders on offer.
    Folders,
}

impl UserFile {
    /// Every one of them, in the order a whole reload puts them in force.
    pub const ALL: [UserFile; 12] = [
        UserFile::Keymap,
        UserFile::Menus,
        UserFile::LanguageTool,
        UserFile::Lsp,
        UserFile::Git,
        UserFile::Find,
        UserFile::Format,
        UserFile::Folders,
        UserFile::Theme,
        UserFile::Colors,
        UserFile::Settings,
        UserFile::ColorScheme,
    ];

    /// Read and parse this file: the IO half of a reload, for a worker. `None`
    /// for a scheme, which is read by name (`ColorScheme::load`).
    pub fn read(self) -> Option<Read> {
        Some(match self {
            UserFile::Settings => Read::Settings(settings::Settings::load()),
            UserFile::Theme => {
                let (metrics, errors) = theme::Metrics::load();
                Read::Theme(metrics, errors)
            }
            UserFile::Colors => {
                let (rules, errors) = colors::read();
                let mut colors = colors::Colors::default();
                colors.with(&rules);
                Read::Colors(colors, errors)
            }
            UserFile::ColorScheme => return None,
            UserFile::Keymap => Read::Keymap(crate::keymap::Keymaps::load()),
            UserFile::Menus => Read::Menus(menus::Menus::load()),
            UserFile::LanguageTool => Read::LanguageTool(language_tool::LanguageTool::load()),
            UserFile::Lsp => Read::Lsp(lsp::Lsp::load()),
            UserFile::Git => Read::Git(git::Git::load()),
            UserFile::Find => Read::Find(find::Find::load()),
            UserFile::Format => Read::Format(format::Format::load()),
            UserFile::Folders => Read::Folders(folders::load()),
        })
    }
}

/// One of the user's files as read, ready to be put in force.
pub enum Read {
    Settings(settings::Read),
    Theme(theme::Metrics, Vec<String>),
    Colors(colors::Colors, Vec<String>),
    Keymap(crate::keymap::Keymaps),
    Menus(menus::Menus),
    LanguageTool(language_tool::LanguageTool),
    Lsp(lsp::Lsp),
    Git(git::Git),
    Find(find::Find),
    Format(format::Format),
    Folders(Vec<PathBuf>),
}

/// The file this path is, if the editor holds its contents in memory and would
/// have to re-read it to stay in step.
pub fn user_file(path: &Path) -> Option<UserFile> {
    let is = |p: Option<PathBuf>| p.is_some_and(|p| p == path);
    if is(settings_path()) || is(editor_path()) {
        return Some(UserFile::Settings);
    }
    if is(theme_path()) {
        return Some(UserFile::Theme);
    }
    if is(colors_path()) {
        return Some(UserFile::Colors);
    }
    // A scheme is only reread when it is picked, but the one in force is what
    // the editor is colouring with right now, so saving it has to reach the
    // screen the way editing `theme.json` does. Only a scheme: the folder also
    // holds the note saying what to put in it, and editing that is not a
    // reason to re-colour every document on screen. Its overrides are the scheme.
    if path.extension().is_some_and(|e| {
        e.eq_ignore_ascii_case("tmTheme") || e.eq_ignore_ascii_case(color_scheme::EXTENSION)
    }) && color_scheme::dir().is_some_and(|d| path.parent() == Some(d.as_path()))
    {
        return Some(UserFile::ColorScheme);
    }
    // Every layer's files are one reload (`Keymaps::load`): which of them
    // moved is not worth telling apart, because re-reading a map costs a few
    // small files and throws nothing derived away.
    if crate::keymap::Layer::ALL
        .iter()
        .flat_map(|layer| layer.files())
        .any(|(name, _)| is(path_for(name)))
    {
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
    if is(find_settings_path()) {
        return Some(UserFile::Find);
    }
    if is(format_settings_path()) {
        return Some(UserFile::Format);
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

/// Create the folder and any missing template file, then hand back the folder.
/// Existing files are never rewritten — this is the user's copy.
pub fn ensure() -> Result<PathBuf, String> {
    let dir = dir().ok_or("no config directory")?;
    ensure_in(&dir)?;
    Ok(dir)
}

/// The same, answering with the files it wrote: on every start but the first
/// that is none, and nothing has to be read again.
pub fn create_missing() -> Result<Vec<PathBuf>, String> {
    ensure_in(&dir().ok_or("no config directory")?)
}

fn ensure_in(dir: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut created = Vec::new();
    for (name, template) in TEMPLATES.iter().chain(DATA_FILES) {
        let path = dir.join(name);
        if !path.exists() {
            // A template may live in a folder of its own — the folder is part
            // of what the user is being handed.
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::write(&path, template).map_err(|e| format!("{}: {e}", path.display()))?;
            created.push(path);
        }
    }
    Ok(created)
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
/// to — through `path_for`, so an overridden `$MURCI_KEYMAP` is the file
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

/// Every file the editor keeps: the ones it ships a template for and the ones
/// it creates empty and then writes to. What "one of ours" means when the
/// question is asked about a set rather than about one path — a watcher that
/// lost events has to ask about all of them, since it cannot know which one it
/// missed.
///
/// The paths honour the per-file overrides, so it names the files the editor
/// actually reads.
pub fn our_files() -> Vec<PathBuf> {
    TEMPLATES
        .iter()
        .chain(DATA_FILES)
        .filter_map(|(name, _)| path_for(name))
        .collect()
}

/// Same, but hand back one file inside it — what a menu entry that opens the
/// keymap needs. Honours the per-file overrides, so `$MURCI_KEYMAP` opens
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

pub fn path_for(name: &str) -> Option<PathBuf> {
    match name {
        SETTINGS => settings_path(),
        EDITOR => editor_path(),
        THEME => theme_path(),
        COLORS => colors_path(),
        folders::FOLDERS => folders::path(),
        KEYMAP => keymap_path(),
        SESSION => session_path(),
        other => dir().map(|d| d.join(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            (COLORS, Some(UserFile::Colors)),
            (KEYMAP, Some(UserFile::Keymap)),
            (MOUSEMAP, Some(UserFile::Keymap)),
            (KEYMAP_TREE, Some(UserFile::Keymap)),
            (MOUSEMAP_TREE, Some(UserFile::Keymap)),
            (KEYMAP_PALETTE, Some(UserFile::Keymap)),
            (KEYMAP_FIELD, Some(UserFile::Keymap)),
            (lsp::LSP, Some(UserFile::Lsp)),
            (git::GIT, Some(UserFile::Git)),
            (find::FIND, Some(UserFile::Find)),
            (format::FORMAT, Some(UserFile::Format)),
            (language_tool::LANGUAGE_TOOL, Some(UserFile::LanguageTool)),
            (language_tool::IGNORED_WORDS, Some(UserFile::LanguageTool)),
            ("menus/tab.json", Some(UserFile::Menus)),
            ("menus/anything-a-menu-included.json", Some(UserFile::Menus)),
            ("color-schemes/Dracula.tmTheme", Some(UserFile::ColorScheme)),
            // Not ours to reload: the note in that folder, a syntax
            // definition (the worker rebuilds its set for those), and a file
            // of the user's that merely lives nearby.
            (color_scheme::README, None),
            ("syntaxes/mine.sublime-syntax", None),
            ("theme/notes.txt", None),
        ] {
            assert_eq!(user_file(&dir.join(name)), kind, "{name}");
        }
        // And the session, which nothing derives from: it is read once at
        // start and written once on the way out.
        assert_eq!(user_file(&dir.join(SESSION)), None);
    }

    /// A fresh folder comes up with working copies of the built-in maps, and a
    /// second call never touches what the user has edited.
    #[test]
    fn templates_are_written_once() {
        let dir = crate::testing::temp_root().join(format!("murci-test-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);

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

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A restore puts our files back however they had been edited, and leaves
    /// everything else in the folder exactly where it was: the schemes and
    /// syntaxes dropped in, the session, and the lists that grew.
    #[test]
    fn a_restore_rewrites_ours_and_only_ours() {
        let dir = crate::testing::temp_root().join(format!("murci-restore-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        ensure_in(&dir).unwrap();

        // Ours, edited into a corner — the reason a restore exists.
        std::fs::write(dir.join(KEYMAP), "not json at all").unwrap();
        std::fs::write(dir.join(SETTINGS), "{ \"font_size\": 30 }").unwrap();
        // Theirs: a scheme, a syntax, the session, and two lists that grew.
        for (name, text) in [
            (SESSION, "{ \"tabs\": [] }"),
            (folders::FOLDERS, "[\"/tmp\"]"),
            (language_tool::IGNORED_WORDS, "[\"rustacean\"]"),
            ("color-schemes/mine.tmTheme", "<plist/>"),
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
            ("color-schemes/mine.tmTheme", "<plist/>"),
            ("syntaxes/mine.sublime-syntax", "name: mine"),
        ] {
            assert_eq!(
                std::fs::read_to_string(dir.join(name)).unwrap(),
                text,
                "{name} is the user's and was rewritten"
            );
        }

        let _ = crate::workers::delete::dir_all(&dir);
    }

}
