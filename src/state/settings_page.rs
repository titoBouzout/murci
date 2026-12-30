//! What the settings window is editing, and what Cancel puts back.
//!
//! The window shows every file of ours that is a list of *answers* as one page
//! — `settings.json`, `editor.json`, `theme.json`, `colors.json`, `colors-light.json`, `lsp.json`,
//! `language-tool.json`, `git.json`, `find.json`, `format.json`, `external.json` — and every change it makes is applied to the
//! editor the moment it is made, because that is the only honest preview: a
//! preference held in here and not in `AppState` would be a second answer to
//! what the editor is, and the file on disk would be a third (the sixth rule
//! says why that ends badly).
//!
//! So this holds no live values at all. It holds what those files said
//! *when the window opened*, and the name of every setting this window has
//! moved since — which is exactly what Cancel needs and nothing more.
//!
//! Only what this window moved is put back. A zoom chord in another window, a
//! sidebar dragged wider, `settings.json` saved by hand in a tab — all of them
//! can happen while this window is open, and restoring a whole snapshot over
//! them would take back work nobody asked this window about.

use std::collections::{BTreeMap, BTreeSet};

use crate::user::colors::{Colors, Shade};
use crate::user::external::External;
use crate::user::find::Find;
use crate::user::format::Format;
use crate::user::git::Git;
use crate::user::language_tool::LanguageTool;
use crate::user::lsp::Lsp;
use crate::user::settings::Settings;
use crate::user::theme::Metrics;

/// Which file a setting is in — one fewer group than there are files, because
/// `settings.json` and `editor.json` are one `Settings` between them and
/// always have been.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Group {
    /// A preference: `settings.json` or `editor.json`.
    Settings,
    /// A gap or a size: `theme.json`.
    Theme,
    /// A colour of the interface: `colors.json` or `colors-light.json`.
    Colors(Shade),
    /// What the language server is asked: `lsp.json`.
    Lsp,
    /// How prose is checked: `language-tool.json`.
    LanguageTool,
    /// The argv the Git menu runs: `git.json`.
    Git,
    /// What a find-files walk goes past: `find.json`.
    Find,
    /// How a file is laid out, and by what: `format.json`.
    Format,
    /// Where servers and tools are downloaded from: `external.json`.
    External,
    /// The editing area's colours: the scheme's `globals`, written to its
    /// `.sublime-color-scheme`.
    ColorScheme,
}

/// What the files said when the window opened, one snapshot each.
///
/// A struct rather than eight arguments, and it earns it the way `Group` does:
/// a file added to the page adds a field here and nothing else, and the call
/// site reads as a list of files rather than as a row of values whose order
/// nobody can check.
pub struct Was {
    pub settings: Settings,
    pub metrics: Metrics,
    pub colors: [Colors; Shade::ALL.len()],
    pub lsp: Lsp,
    pub language_tool: LanguageTool,
    pub git: Git,
    pub find: Find,
    pub format: Format,
    pub external: External,
    /// The globals the scheme's customization said, and which scheme that was.
    pub scheme: (String, BTreeMap<String, serde_json::Value>),
}

pub struct SettingsPage {
    /// What the files said when the window opened. Read for one thing only:
    /// what to put back for a setting this window has moved.
    pub was: Was,
    /// What this window has moved, by name. Cancel walks this and nothing
    /// else.
    pub touched: BTreeSet<(Group, String)>,
    /// And for the files of one syntax: the syntax, and the name.
    pub touched_in: BTreeSet<(String, String)>,
    /// The two settings that cannot be previewed, held until Save.
    ///
    /// `window_decorations` and `display_server` are decided when a window is
    /// *made*, so applying one restarts the editor
    /// (`user::settings::needs_restart`) — and a restart in the middle of a
    /// preview would take this window, its snapshot and the user's other
    /// changes with it. So they are shown as what they will be, and are the
    /// one thing Save does that the editing did not already do.
    pub pending: BTreeMap<String, serde_json::Value>,
}

impl SettingsPage {
    pub fn new(was: Was) -> SettingsPage {
        SettingsPage { was, touched: BTreeSet::new(), touched_in: BTreeSet::new(), pending: BTreeMap::new() }
    }

    /// Whether there is anything to keep or to throw away — what the close
    /// button has to ask about.
    pub fn dirty(&self) -> bool {
        !self.touched.is_empty() || !self.touched_in.is_empty() || !self.pending.is_empty()
    }
}
