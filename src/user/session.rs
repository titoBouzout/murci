//! The session: what was open last time, restored on the next start.
//!
//! Only that — but "what was open" includes what was *typed*: a buffer with
//! changes nobody saved is part of what was open, and coming back to find it
//! gone is the editor having thrown work away on the way out. Text is carried
//! here only when it differs from the file, so the ordinary tab is still a
//! path and the file is still read from disk.
//!
//! Preferences — zoom, the font, the sidebar's shape — live in
//! `settings.json`, because they are choices rather than the residue of one
//! work session, and this file is rewritten on every exit. There is one set of
//! them for the editor, so no window carries any of its own here.
//!
//! The exception is what a *view* said about itself — wrapped, no minimap — and
//! that is not a preference: it is about one view of one file, it is `None`
//! everywhere the view never said anything, and only what was actually said is
//! written (`ViewPrefs`).
//!
//! It lives in the user folder next to the maps, is plain JSON, and every field
//! is optional-by-default — a hand-edited file loses at most the fields it does
//! not mention. A session that fails to parse is ignored rather than fatal: the
//! worst outcome of a bad session file is an empty editor.
//!
//! Nothing here is kept for the sake of an older build. There was a `files`
//! beside `tabs` and a path-only `expanded`/`selected` beside `open`/`picked`,
//! written so a build that predated tabs and rows could still read the file;
//! they were three ways of saying something the newer field said better, and a
//! reader had to know which of the pair won. What is written is what is read,
//! once, and a session from a build that wrote the others simply comes back
//! without its sidebar — which the next exit puts right.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::state::groups::{GroupId, Groups};

/// Where a window was and how big it was, so it comes back the shape the user
/// made it rather than the shape the program was compiled with.
///
/// The size is always the *restored* one — what the window is when it is not
/// filling the screen — and `maximized` is kept beside it rather than instead
/// of it. A window remembered at the size of the screen is a window that
/// un-maximizes to the size of the screen, which is a shape nobody chose.
///
/// In logical pixels, which is what the window manager deals in: not the
/// editor's zoom, or a restart at a different
/// zoom would come back a different size.
///
/// Wayland answers neither question — it tells nobody where their windows are
/// and honours no request to be put back — so there this is written as
/// whatever was last known and simply has no effect. X11 and the rest place
/// the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Geometry {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub maximized: bool,
    /// The scale of the screen the rest is in the logical pixels of, on Windows,
    /// where each has its own.
    pub scale: f32,
    /// The virtual desktop it was on, where the system says.
    pub desktop: Option<Desktop>,
}

/// A virtual desktop, by the number the system knows it by: its place in the
/// row on X11, a GUID on Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Desktop(pub u128);

impl Desktop {
    /// A window that is on every one of them.
    pub const ALL: Desktop = Desktop(u128::MAX);
    /// No window of ours is on the one that is shown.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub const NONE: Desktop = Desktop(u128::MAX - 1);

    /// Whether a window there can be seen, `shown` being the one on the
    /// screen. All of them can, where nobody knows.
    pub fn is_shown(self, shown: Option<Desktop>) -> bool {
        self == Desktop::ALL || shown.is_none_or(|shown| shown == self)
    }
}

/// As text: JSON has no number this long.
impl Serialize for Desktop {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(&format_args!("{:x}", self.0))
    }
}

impl<'de> Deserialize<'de> for Desktop {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Desktop, D::Error> {
        let text = String::deserialize(from)?;
        u128::from_str_radix(&text, 16).map(Desktop).map_err(serde::de::Error::custom)
    }
}

impl Geometry {
    /// The size, when there is one worth using. A window is never zero points
    /// across, so anything that is not a positive, finite pair is a field that
    /// was never written or was hand-edited into nonsense.
    pub fn size(&self) -> Option<[f32; 2]> {
        (self.w.is_finite() && self.h.is_finite() && self.w >= 1.0 && self.h >= 1.0)
            .then_some([self.w, self.h])
    }

    /// Where a window opened from this one goes: its size, a step down and to
    /// the right. None when nobody said where this one is.
    pub fn beside(self) -> Option<Geometry> {
        const STEP: f32 = 28.0;
        self.pos().map(|[x, y]| Geometry { x: x + STEP, y: y + STEP, maximized: false, desktop: None, ..self })
    }

    /// And the position, on the same terms. Negative is ordinary — a window
    /// on the monitor to the left of the primary one — so only the finite
    /// test applies, and a position past the last monitor is the window
    /// manager's to clamp, which is what every one of them does.
    pub fn pos(&self) -> Option<[f32; 2]> {
        (self.x.is_finite() && self.y.is_finite() && self.size().is_some())
            .then_some([self.x, self.y])
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub active: Option<usize>,
    /// Every tab of the first window, in order, whether it has a file or not.
    pub tabs: Vec<TabSession>,
    /// The windows opened on top of the first one, in the order they were
    /// opened. Empty in the ordinary one-window case — which is why the first
    /// window is these plain fields rather than element zero of this list.
    pub windows: Vec<WindowSession>,
    /// The first window's sidebar: every folder it showed at the top level, in
    /// order. This is the whole answer to what the window was working in —
    /// there is no folder above them and no folder outside them.
    #[serde(with = "names")]
    pub tree_roots: Vec<PathBuf>,
    /// The open folders as *rows*: the root each one was open under, and the
    /// folder. Two roots showing one folder are two rows, and which of them
    /// you had open is not a thing a list of paths could say — which is why a
    /// row is what is written, and the only thing written.
    #[serde(with = "names")]
    pub open: Vec<(PathBuf, PathBuf)>,
    /// The first window's recently closed tabs, oldest first — what
    /// `undo_close_tab` walks back through. Here for the same reason as the
    /// other first-window fields.
    pub closed: Vec<ClosedSession>,
    /// The command the first window's palette last ran, by the caption it is
    /// listed under. Here for the same reason as the other first-window
    /// fields; every window's is in its own entry.
    pub last_command: Option<String>,
    /// The first window's last folder, tree selection and splits. Beside
    /// the rest of the first window's shape, which is what this level of the
    /// file is; every other window's are in its own entry.
    #[serde(with = "names")]
    pub last_dir: Option<PathBuf>,
    /// And the selection as rows, for the reason `open` gives.
    #[serde(with = "names")]
    pub picked: Vec<(PathBuf, PathBuf)>,
    /// See `WindowSession::groups`.
    pub groups: Groups,
    /// See `WindowSession::sidebar`.
    pub sidebar: SidebarPrefs,
    /// The first window's trail; see `WindowSession::places`.
    #[serde(with = "names")]
    pub places: Vec<(PathBuf, usize, bool)>,
    /// Where the first window was and how big; see `WindowSession::geometry`.
    /// Read before there is a window at all — it is what the first one is
    /// *built* with — which is why `main` reads the session rather than
    /// leaving all of it to `App::new`.
    pub geometry: Geometry,
    /// What has been searched for, most recent first — what Up in a query box
    /// walks back through.
    ///
    /// The editor's and not a window's, like the places cache and unlike
    /// everything else at this level: it is the same list wherever the next
    /// search is typed. Bounded where it is kept
    /// (`AppState::remember_search`), so this is at most a few dozen short
    /// strings.
    pub searches: Vec<String>,
    /// What the compositor calls the set of windows this program had open,
    /// where the compositor keeps such a thing (`xdg-session-management-v1`,
    /// which KDE has and most do not yet).
    ///
    /// The one answer about a window here that is not the editor's own: on
    /// Wayland a client is never told where its windows are and cannot put one
    /// anywhere, so `Geometry`'s position is a field that is never learned and
    /// never honoured. What the compositor stores against this string is where
    /// each window of the session was, and it puts them back itself as they are
    /// mapped. Handed to `winit` before the event loop exists, because the
    /// session has to be asked for before the first window is made.
    pub wayland_session: Option<String>,
}

/// What a window has said about its own sidebar. `None` follows the settings,
/// like a view's answers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarPrefs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
}

/// One more window, and what it was showing — its tabs *and* its sidebar.
///
/// The listings are shared by every window, but which folders a window shows
/// and which of them are open are that window's own: two windows are two
/// places you are working, and coming back to find them both showing the first
/// one's folders is one of them lost.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSession {
    pub active: Option<usize>,
    pub tabs: Vec<TabSession>,
    #[serde(with = "names")]
    pub tree_roots: Vec<PathBuf>,
    /// The open folders as rows — see the same field at the top level.
    #[serde(with = "names")]
    pub open: Vec<(PathBuf, PathBuf)>,
    /// What this window closed lately, oldest first.
    pub closed: Vec<ClosedSession>,
    /// The command this window's palette last ran, by the caption the palette
    /// lists it under — a name a person can read and edit, and one that says
    /// nothing if this build no longer has that entry. Per window like the
    /// tabs: repeating what you last did is about the window you did it in.
    pub last_command: Option<String>,
    /// The folder of the last file on disk this window showed — where its file
    /// dialogs open. Without it the first Save As after a restart drops you
    /// somewhere unrelated, usually the process's working directory, rather
    /// than where you had been working all along.
    #[serde(with = "names")]
    pub last_dir: Option<PathBuf>,
    /// What was picked in this window's sidebar, as rows. The roots and the
    /// open folders come back already; without this the tree comes back with
    /// nothing selected, so the keyboard has no row to move from and every
    /// command that acts on the selection has nothing to act on.
    #[serde(with = "names")]
    pub picked: Vec<(PathBuf, PathBuf)>,
    /// The places this window was working in, oldest last: a file, a line, and
    /// whether it was worked in or only read. What back and forward walk.
    ///
    /// Per window like the tabs, and worth keeping for the same reason the
    /// closed list is: "where was I on Friday" is a question a restart should
    /// not be able to erase. As lines rather than offsets — the ropes are gone
    /// by the time this is read, and a line is what a file on disk can be
    /// asked for. Bounded where it is kept.
    #[serde(with = "names")]
    pub places: Vec<(PathBuf, usize, bool)>,
    /// How this window was split, and how far each strip was scrolled: clamped
    /// to what fits on the first frame back.
    pub groups: Groups,
    /// Whether this window's sidebar was shown and how wide, where that is not
    /// what the settings say.
    pub sidebar: SidebarPrefs,
    /// Where this window was on the desktop and how big it was. Per window
    /// for the reason everything here is: two windows are two places you are
    /// working, and one of them is the tall one on the second screen.
    pub geometry: Geometry,
}

/// One tab, and what it takes to bring it back.
///
/// A tab that is exactly its file is a path and nothing else: the file is
/// where the text lives, and re-reading it is the cheapest, freshest way to
/// get it. A tab whose buffer says something the file does not — work in
/// progress, or a buffer that was never given a name — carries that text
/// here, because this file is the only place it exists.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TabSession {
    #[serde(with = "names")]
    pub path: Option<PathBuf>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_pinned: bool,
    /// Which group of its window it was in, and whether that one was showing it
    /// while another was worked in.
    #[serde(skip_serializing_if = "GroupId::is_first")]
    pub group: GroupId,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_front: bool,
    /// One more view of what that tab of this window shows, by its place in the
    /// list: how a buffer without a file is still one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<usize>,
    /// Its file is not followed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_held: bool,
    /// What the file is read and written in, when it is not UTF-8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,
    /// And whether somebody said so, or it was found out by reading it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_encoding_chosen: bool,
    /// The syntax and the indentation, when they were chosen by hand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub syntax: Option<String>,
    #[serde(skip_serializing_if = "crate::user::settings::SyntaxIndent::is_empty")]
    pub indent: crate::user::settings::SyntaxIndent,
    /// The project a file outside every one on show was reached from, whose
    /// language server knows it.
    #[serde(with = "names", skip_serializing_if = "Option::is_none")]
    pub sender: Option<PathBuf>,
    #[serde(with = "rope_text")]
    pub text: Option<ropey::Rope>,
    /// The mark of what the file held when that text was made from it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk: Option<u64>,
    /// A tab that was git output: the command that filled it, not what it
    /// said. Text a command can print again is not text worth keeping — and
    /// keeping it would be keeping something that stopped being true the
    /// moment the editor closed. It is run again on the way back, so the
    /// `status` you left open is the status now.
    pub git: Option<GitSession>,
    /// A tab that was a find-files answer: the *question*, not the list. Same
    /// reasoning as `git` — a list of paths is something the walk can produce
    /// again, and one written down on the way out would be a list of files
    /// that may not be there any more by the time it is read back. It is asked
    /// again on the way in, so the search you left open is the search now.
    pub find: Option<FindSession>,
    /// A tab that was a find-in-files answer: the question, asked again on
    /// the way in for the same reason. What was typed through it lives in its
    /// files, which are kept as tabs of their own.
    pub search: Option<SearchSession>,
    /// Where in the file you were, and how you were reading it. A tab that
    /// comes back at the top of the file is a tab you have to find your place
    /// in again — the text is only half of what was open.
    pub view: ViewSession,
}

/// A rope as the string it holds, or null.
mod rope_text {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(text: &Option<ropey::Rope>, s: S) -> Result<S::Ok, S::Error> {
        match text {
            Some(text) => s.collect_str(text),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<ropey::Rope>, D::Error> {
        Ok(Option::<String>::deserialize(d)?.map(|text| ropey::Rope::from_str(&text)))
    }
}

/// Paths, as text or as the numbers a name is made of when it is no text: one
/// of those must not keep the rest of the session from being written.
mod names {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::ffi::OsString;
    use std::path::PathBuf;

    #[cfg(unix)]
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    #[cfg(windows)]
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    #[cfg(unix)]
    type Unit = u8;
    #[cfg(windows)]
    type Unit = u16;

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    pub enum Name {
        Text(String),
        Units(Vec<Unit>),
    }

    /// What holds paths, and what it is written as.
    pub trait Named: Sized {
        type Written: Serialize + for<'de> Deserialize<'de>;
        fn written(&self) -> Self::Written;
        fn read(written: Self::Written) -> Self;
    }

    impl Named for PathBuf {
        type Written = Name;

        fn written(&self) -> Name {
            match self.to_str() {
                Some(text) => Name::Text(text.to_string()),
                #[cfg(unix)]
                None => Name::Units(self.as_os_str().as_bytes().to_vec()),
                #[cfg(windows)]
                None => Name::Units(self.as_os_str().encode_wide().collect()),
            }
        }

        fn read(written: Name) -> PathBuf {
            match written {
                Name::Text(text) => text.into(),
                #[cfg(unix)]
                Name::Units(units) => OsString::from_vec(units).into(),
                #[cfg(windows)]
                Name::Units(units) => OsString::from_wide(&units).into(),
            }
        }
    }

    impl<T: Named> Named for Option<T> {
        type Written = Option<T::Written>;
        fn written(&self) -> Self::Written {
            self.as_ref().map(T::written)
        }
        fn read(written: Self::Written) -> Self {
            written.map(T::read)
        }
    }

    impl<T: Named> Named for Vec<T> {
        type Written = Vec<T::Written>;
        fn written(&self) -> Self::Written {
            self.iter().map(T::written).collect()
        }
        fn read(written: Self::Written) -> Self {
            written.into_iter().map(T::read).collect()
        }
    }

    impl Named for (PathBuf, PathBuf) {
        type Written = (Name, Name);
        fn written(&self) -> Self::Written {
            (self.0.written(), self.1.written())
        }
        fn read((root, dir): Self::Written) -> Self {
            (PathBuf::read(root), PathBuf::read(dir))
        }
    }

    impl Named for (PathBuf, usize, bool) {
        type Written = (Name, usize, bool);
        fn written(&self) -> Self::Written {
            (self.0.written(), self.1, self.2)
        }
        fn read((path, line, worked_in): Self::Written) -> Self {
            (PathBuf::read(path), line, worked_in)
        }
    }

    pub fn serialize<T: Named, S: Serializer>(paths: &T, s: S) -> Result<S::Ok, S::Error> {
        paths.written().serialize(s)
    }

    pub fn deserialize<'de, T: Named, D: Deserializer<'de>>(d: D) -> Result<T, D::Error> {
        T::Written::deserialize(d).map(T::read)
    }
}

/// The question a find-in-files tab was asking.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchSession {
    pub query: String,
    pub replacement: String,
    #[serde(flatten)]
    pub how: crate::state::needle::Matching,
    pub without: bool,
    pub reach: crate::state::shelf::Reach,
    /// Which files there, as typed.
    pub include: String,
    /// Whether the lines around a match are shown, and how many when the row
    /// says so itself rather than following `find.json`.
    pub context: bool,
    pub context_lines: Option<usize>,
    /// The folders and files searched. Empty means the folders the window is
    /// showing.
    #[serde(with = "names")]
    pub roots: Vec<PathBuf>,
}

/// The question a find-files tab was asking, as little of it as brings the tab
/// back: what was typed, how it was being matched, and where.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FindSession {
    pub query: String,
    /// `plain`, `regex` or `fuzzy`. A word rather than a number, because this
    /// file is hand-editable and a number would say nothing to a person
    /// reading it; a word this build does not know comes back as `plain`.
    pub mode: String,
    pub case: bool,
    /// The folders walked. Empty means the folders the window is showing,
    /// which is what it meant while the tab was open.
    #[serde(with = "names")]
    pub roots: Vec<PathBuf>,
}

/// The git command behind a tab, as little of it as brings the tab back.
///
/// Only the operations that *read* are ever written here — they are the only
/// ones that get a tab worth having again, and the only ones it is safe to run
/// on the way back in. Which is also why `op` is only a name: a `status`, a
/// `diff` or a `log` carries no typed-in text, so the name is the whole of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GitSession {
    /// The command name, as `keymap.json` spells it: `git_status`, `git_diff`.
    pub op: String,
    /// The repository it ran in.
    #[serde(with = "names")]
    pub root: PathBuf,
    /// What inside it, if not the whole of it.
    pub rel: Vec<String>,
}

/// One tab that was closed, and where it was when it went.
///
/// A file and a look at it, never any text: closing a tab with unsaved work in
/// it asks about that work first, so what lands here is always something the
/// file already says. That is what makes this cheap enough to keep a stack of
/// — and why "reopen" can be a plain read of the path.
///
/// Git output is the one thing here that is not a file, and it is kept the way
/// an open one is (`TabSession::git`): the command, never the text. Reopening
/// runs it again, so undoing the close of a `diff` gives the diff now — which
/// is what the tab would have been showing had it never been closed. A tab
/// that is neither a path nor a command is not kept at all: `path` and `git`
/// are never both `None` in the stack.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClosedSession {
    #[serde(with = "names")]
    pub path: Option<PathBuf>,
    pub git: Option<GitSession>,
    pub view: ViewSession,
    /// Where in the strip it was.
    pub at: usize,
}

/// How one view of one file is drawn, where that view has said so.
///
/// `None` is the whole point of the type, and it is not the same as `false`:
/// it means *this view has no opinion*, so it draws whatever `settings.json`
/// and `editor.json` say and keeps following them when they change. Only what
/// the user actually toggled here is `Some`, which is also exactly what is
/// worth writing down — a session that recorded every view's resolved answer
/// would freeze every tab ever opened against a default it happened to agree
/// with.
///
/// It travels with the *file*, not with the tab: closing a wrapped tab and
/// opening that path again gives it back wrapped, because this is written into
/// `places.bin` alongside the carets and the scroll (see
/// [`crate::user::places`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewPrefs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub word_wrap: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimap: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_line: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_whitespace: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indent_guides: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_changes: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_gutter: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_line_numbers: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folding: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sticky_headers: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sticky_header_lines: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inlay_hints: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantic_colors: Option<bool>,
}

impl ViewPrefs {
    /// Whether this view has said anything at all. What keeps a tab that
    /// simply followed the defaults out of `session.json` entirely, rather
    /// than in it as nulls.
    pub fn is_empty(&self) -> bool {
        *self == ViewPrefs::default()
    }

    /// The one that is a number, read like the others below.
    pub fn sticky_header_lines(&self, settings: &crate::user::settings::Settings) -> usize {
        let range = crate::user::settings::STICKY_HEADER_LINES;
        self.sticky_header_lines
            .unwrap_or(settings.sticky_header_lines)
            .clamp(*range.start(), *range.end())
    }
}

/// Every one of them reads the same way: what this view said, else what the
/// settings of its file's syntax say (`AppState::settings_for`). Written
/// out rather than generated because a preference is a field, and a field is
/// what the rest of the editor asks for by name.
macro_rules! view_prefs {
    ($($name:ident),* $(,)?) => {
        impl ViewPrefs {
            $(
                pub fn $name(&self, settings: &crate::user::settings::Settings) -> bool {
                    self.$name.unwrap_or(settings.$name)
                }
            )*
        }
    };
}

view_prefs!(
    word_wrap,
    minimap,
    current_line,
    show_whitespace,
    indent_guides,
    show_changes,
    show_gutter,
    show_line_numbers,
    folding,
    sticky_headers,
    inlay_hints,
    semantic_colors,
);

/// What a view has to say about an answer it was just given, which is nothing
/// at all when it comes to what the settings already say.
///
/// The difference matters twice: a view with nothing to say keeps following a
/// default that changes later, and there is nothing about it to write into the
/// session or `places.bin`.
pub fn opinion<T: PartialEq>(value: T, default: T) -> Option<T> {
    (value != default).then_some(value)
}

/// One view, as far as a session can carry it: what it was looking at and how.
///
/// The carets are here as plain `(anchor, cursor)` pairs — all of them, not
/// the first one, because a view holds carets and coming back to one of the
/// four you left is coming back to a different view. Everything is optional,
/// so a tab written before this existed comes back at the top of the file
/// rather than not at all.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewSession {
    pub scroll_y: f64,
    /// How many rows of the top line were above the top edge — only ever
    /// something with word wrap on, where a line is several rows and a view
    /// can be parked inside one of them. Without it a wrapped file comes back
    /// scrolled to the top of whatever line you were halfway down.
    pub scroll_row: usize,
    pub scroll_x: f32,
    pub carets: Vec<(usize, usize)>,
    /// How this view draws, where it has said anything at all.
    #[serde(skip_serializing_if = "ViewPrefs::is_empty")]
    pub prefs: ViewPrefs,
    /// The lines the view had folded, by the line each fold *starts* on — and
    /// only that. Where a fold ends is worked out again from the text it comes
    /// back to: the file may have been edited by something else since, and a
    /// range written down last week would then cover the wrong lines. Capped
    /// like the carets, and for the same reason.
    pub folds: Vec<usize>,
    /// The ones only a language server knew the end of, which the text cannot
    /// be measured for again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub told_folds: Vec<crate::state::fold::Told>,
}

/// A view whose carets number more than this is one something generated, and
/// carrying every one of them across a restart is a session file that grows
/// without bound. The first of them is what you came back for anyway.
pub const MAX_CARETS: usize = 512;

/// And how many folds. Folds are made one at a time by hand, so this is a
/// ceiling nobody reaches rather than a number the format struggles with —
/// but a session file may not be proportional to anything, and nested folds
/// are all remembered, so it is here.
pub const MAX_FOLDS: usize = 512;

/// Restoring must never cost more than opening the same things by hand would.
/// Tabs are not capped: every one was opened by hand.
pub const MAX_EXPANDED: usize = 256;
/// Roots are one listing and one watch each, and a sidebar of them is a
/// sidebar nobody can read anyway.
pub const MAX_TREE_ROOTS: usize = 32;
/// How much of a selection is carried. A rubber-banded thousand rows is a
/// selection nobody is coming back to, and restoring one is a row of the
/// session file per file in a folder.
pub const MAX_SELECTED: usize = 256;
/// How far back "reopen closed tab" reaches. A stack, not a history: past a
/// couple of dozen nobody is undoing a mistake any more, and a day's work must
/// not turn the session file into a list of every file that was ever shut.
pub const MAX_CLOSED: usize = 32;
/// Windows are cheap, but a session that reopens forty of them is a session
/// nobody meant to save.
pub const MAX_WINDOWS: usize = 16;
/// How much of one unsaved buffer this file will carry. Past it the text is
/// left out and the tab comes back as its file — a session file is not a
/// backup service, and a buffer this size is one the editor should be asking
/// about rather than quietly copying on every exit.
pub const MAX_UNSAVED: usize = 4 * 1024 * 1024;

/// Whether the exit has written the session. Held over each write of it, so
/// two never overlap.
static LEFT: std::sync::Mutex<bool> = std::sync::Mutex::new(false);

/// Whether the file there is one that was not read and could not be moved.
static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether another editor has the session, and this one writes a file of its own.
static APART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Leave the session to an editor that is there and does not answer. What is
/// unsaved in this one goes beside it, where somebody may find it.
pub fn stay_apart() {
    APART.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Move a file that was not read out of the way, to a name nothing has.
fn set_aside(path: &Path) -> std::io::Result<PathBuf> {
    let names = std::iter::once("unreadable.json".to_string()).chain((2..).map(|n| format!("unreadable-{n}.json")));
    let aside = names.map(|name| path.with_extension(name)).find(|aside| aside.symlink_metadata().is_err()).unwrap_or_default();
    crate::disk::patiently(|| std::fs::rename(path, &aside))?;
    Ok(aside)
}

impl WindowSession {
    /// Whether it holds text that is nowhere else.
    pub fn has_unsaved(&self) -> bool {
        self.tabs.iter().any(|tab| tab.text.is_some())
    }
}

impl Session {
    /// Which tabs there are and the text that is only here, as one number: what a
    /// session is written again for while the editor runs.
    pub fn tabs_read(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for tabs in std::iter::once(&self.tabs).chain(self.windows.iter().map(|window| &window.tabs)) {
            tabs.len().hash(&mut hasher);
            for tab in tabs {
                (&tab.path, tab.is_pinned, tab.group, tab.copy_of, &tab.text).hash(&mut hasher);
                format!("{:?} {:?} {:?}", tab.git, tab.find, tab.search).hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    /// Whether anything typed is in it.
    pub fn holds_text(&self) -> bool {
        self.tabs
            .iter()
            .chain(self.windows.iter().flat_map(|win| &win.tabs))
            .any(|tab| tab.text.as_ref().is_some_and(|text| text.len_chars() > 0))
    }

    /// `None` with no complaint when there is no session file.
    pub fn load() -> (Option<Session>, Option<String>) {
        super::session_path().map_or((None, None), |path| Session::load_from(&path))
    }

    fn load_from(path: &Path) -> (Option<Session>, Option<String>) {
        let read = match std::fs::read_to_string(path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (None, None),
            read => read.map_err(|err| err.to_string()),
        };
        match read.and_then(|text| super::jsonc::from_str(&text).map_err(|err| err.to_string())) {
            Ok(session) => (Some(session), None),
            // It may hold work that is nowhere else, and the next write goes
            // over it: put aside, not lost.
            Err(why) => (None, Some(match set_aside(path) {
                Ok(aside) => format!("session.json: {why}; kept as {}", aside.display()),
                Err(err) => {
                    HELD.store(true, std::sync::atomic::Ordering::Relaxed);
                    format!("session.json: {why}; nothing is written over it until it can be put aside: {err}")
                }
            })),
        }
    }

    /// Without what was open in a folder on show and is not there any more. The
    /// folder on show stays, and all that was open in it: its disk may only be
    /// unplugged. Asked on a thread that is not waited for past a moment: a disk
    /// that does not answer must not hold up the window.
    pub fn without_missing(mut self) -> Session {
        let mut windows: Vec<_> = self
            .windows
            .iter_mut()
            .map(|win| (&mut win.open, &mut win.last_dir))
            .collect();
        windows.push((&mut self.open, &mut self.last_dir));
        let named: std::collections::BTreeSet<PathBuf> = windows
            .iter()
            .flat_map(|(open, last)| open.iter().flat_map(|(root, dir)| [root, dir]).chain(last.iter()))
            .cloned()
            .collect();
        let (tx, rx) = crossbeam_channel::unbounded();
        crate::workers::start("session", move || {
            for dir in named {
                if !dir.is_dir() && tx.send(dir).is_err() {
                    return;
                }
            }
        });
        let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
        let gone: std::collections::HashSet<PathBuf> = std::iter::from_fn(|| rx.recv_deadline(until).ok()).collect();
        for (open, last) in windows {
            open.retain(|(root, dir)| gone.contains(root) || !gone.contains(dir));
            last.take_if(|dir| gone.contains(dir));
        }
        self
    }

    /// Write it from a worker, while the editor runs. Does nothing once the
    /// exit has written the last one, which must stay the last.
    pub fn journal(&self) -> Result<(), String> {
        let left = LEFT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match *left {
            true => Ok(()),
            false => self.save(),
        }
    }

    /// Write it on the way out: nothing is journaled after this.
    pub fn save_last(&self) -> Result<(), String> {
        let mut left = LEFT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *left = true;
        self.save()
    }

    fn save(&self) -> Result<(), String> {
        let mut path = super::session_path().ok_or("no config directory")?;
        if APART.load(std::sync::atomic::Ordering::Relaxed) {
            path.set_extension(format!("{}.json", std::process::id()));
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        if HELD.load(std::sync::atomic::Ordering::Relaxed) {
            set_aside(&path).map_err(|err| format!("the one there was not read, and cannot be put aside: {err}"))?;
            HELD.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        crate::disk::write(&path, text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session that cannot be read may be all there is of what was typed.
    #[test]
    fn a_session_that_is_not_read_is_kept_and_said() {
        let path = crate::testing::temp_path("session.json");
        assert!(matches!(Session::load_from(&path), (None, None)), "none is no complaint");
        let not_text = b"{ \"tabs\": [] } \xff\xfe".as_slice();
        for (broken, kept) in [(not_text, "unreadable.json"), (b"{ \"tabs\": [".as_slice(), "unreadable-2.json")] {
            std::fs::write(&path, broken).unwrap();
            let (session, why) = Session::load_from(&path);
            assert!(session.is_none() && why.is_some());
            assert!(!path.exists());
            assert_eq!(std::fs::read(path.with_extension(kept)).unwrap(), broken, "the one before it stays too");
        }
        // Something there that is no file is not taken for no session.
        std::fs::create_dir(&path).unwrap();
        assert!(Session::load_from(&path).1.is_some());
    }

    #[test]
    fn a_window_opened_from_another_is_not_right_over_it() {
        let from = Geometry { x: -900.0, y: 40.0, w: 800.0, h: 600.0, maximized: true, scale: 1.5, desktop: None };
        let new = from.beside().unwrap();
        assert!(new.x > from.x && new.y > from.y && !new.maximized);
        assert_eq!(new.size(), from.size());
        assert_eq!(Geometry::default().beside(), None);
    }

    /// A search comes back asking what it asked, every box of it.
    #[test]
    fn a_search_keeps_its_boxes() {
        use crate::state::needle::Matching;
        use crate::state::shelf::Reach;
        let search = SearchSession {
            query: r"a\nb".into(),
            how: Matching { case: true, whole_word: true, regex: true, lines: true, any_accent: true },
            without: true,
            reach: Reach { gitignore: false, skip_list: false, hidden: false, minified: Some(true), links: true, tabs: true },
            ..Default::default()
        };
        let written = serde_json::to_string(&search).unwrap();
        assert_eq!(serde_json::from_str::<SearchSession>(&written).unwrap(), search);
        // By hand, only what is said.
        let short: SearchSession = serde_json::from_str(r#"{ "query": "x", "regex": true, "reach": { "hidden": false } }"#).unwrap();
        assert!(short.how.regex && !short.how.case && !short.reach.hidden && short.reach.gitignore);
    }

    /// A view's own answer, then its syntax's, then the settings'.
    #[test]
    fn a_view_follows_its_syntax_before_the_settings() {
        let mut settings = crate::user::settings::Preferences::default();
        let unsaid = ViewPrefs::default();
        assert!(!unsaid.sticky_headers(settings.of(Some("Markdown"))), "off unless said");
        assert!(unsaid.sticky_headers(settings.of(Some("Rust"))));
        settings.say_in("Markdown", "word_wrap", Some(true.into()));
        assert!(unsaid.word_wrap(settings.of(Some("Markdown"))));
        assert!(!unsaid.word_wrap(settings.of(Some("Rust"))));
        assert!(!unsaid.word_wrap(settings.of(None)));
        let said = ViewPrefs { word_wrap: Some(false), ..Default::default() };
        assert!(!said.word_wrap(settings.of(Some("Markdown"))), "the view wins");
    }

    /// A hand-edited file that mentions one field must not blank the rest, and
    /// a field this build does not have — one a file written by another one
    /// carries — is ignored rather than fatal.
    #[test]
    fn missing_and_unknown_fields_are_survivable() {
        let session: Session =
            serde_json::from_str(r#"{ "zoom": 1.5, "active": 2, "files": ["/tmp/a.rs"] }"#)
                .unwrap();
        assert_eq!(session.active, Some(2));
        assert!(session.tabs.is_empty());
        assert!(session.tree_roots.is_empty());
    }

    #[test]
    fn round_trips() {
        let session = Session {
            tabs: vec![TabSession {
                path: Some(PathBuf::from("/tmp/a.rs")),
                ..TabSession::default()
            }],
            active: Some(0),
            open: vec![(PathBuf::from("/tmp"), PathBuf::from("/tmp"))],
            picked: vec![(PathBuf::from("/tmp"), PathBuf::from("/tmp/a.rs"))],
            ..Default::default()
        };
        let text = serde_json::to_string(&session).unwrap();
        let back: Session = serde_json::from_str(&text).unwrap();
        assert_eq!(back.tabs.len(), 1);
        assert_eq!(back.tabs[0].path, session.tabs[0].path);
        assert_eq!(back.active, Some(0));
        assert_eq!(back.open, session.open);
        assert_eq!(back.picked, session.picked);
    }
}
