//! The session: what was open last time, restored on the next start.
//!
//! Only that. Preferences — zoom, font size, word wrap, the sidebar's shape —
//! live in `settings.json`, because they are choices rather than the residue of
//! one work session, and this file is rewritten on every exit.
//!
//! It lives in the user folder next to the maps, is plain JSON, and every field
//! is optional-by-default — an older or hand-edited file loses at most the
//! fields it does not mention. A session that fails to parse is ignored rather
//! than fatal: the worst outcome of a bad session file is an empty editor.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub workspace: Option<PathBuf>,
    /// Open files of the first window, in tab order. Unsaved buffers have no
    /// path and are skipped.
    pub files: Vec<PathBuf>,
    pub active: Option<usize>,
    /// The windows opened on top of the first one, in the order they were
    /// opened. Empty in the ordinary one-window case, and absent from a file
    /// written by a build that had no second window — which is why the first
    /// window keeps the plain `files`/`active` fields rather than becoming
    /// element zero of this list.
    pub windows: Vec<WindowSession>,
    /// Every folder the sidebar showed at the top level, in order. The
    /// workspace is normally the first of them — but it is a root the user can
    /// close like any other, so it is listed rather than assumed.
    pub tree_roots: Vec<PathBuf>,
    /// Expanded directories, so the tree comes back the shape you left it.
    pub expanded: Vec<PathBuf>,
}

/// One more window, and what it was showing. The tree is shared by every
/// window, so there is nothing about it here.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSession {
    pub files: Vec<PathBuf>,
    pub active: Option<usize>,
}

/// Restoring must never cost more than opening the same things by hand would,
/// so the two unbounded lists are capped.
pub const MAX_FILES: usize = 64;
pub const MAX_EXPANDED: usize = 256;
/// Roots are one listing and one watch each, and a sidebar of them is a
/// sidebar nobody can read anyway.
pub const MAX_TREE_ROOTS: usize = 32;
/// Windows are cheap, but a session that reopens forty of them is a session
/// nobody meant to save.
pub const MAX_WINDOWS: usize = 16;

impl Session {
    /// `None` when there is no session file, or it is unreadable garbage.
    pub fn load() -> Option<Session> {
        let path = super::session_path()?;
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = super::session_path().ok_or("no config directory")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hand-edited file that mentions one field must not blank the rest, and
    /// a file written by an older build — which kept the preferences here — is
    /// still readable: the moved fields are simply ignored.
    #[test]
    fn missing_and_unknown_fields_are_survivable() {
        let session: Session =
            serde_json::from_str(r#"{ "zoom": 1.5, "active": 2 }"#).unwrap();
        assert_eq!(session.active, Some(2));
        assert!(session.files.is_empty());
        assert!(session.workspace.is_none());
    }

    #[test]
    fn round_trips() {
        let mut session = Session::default();
        session.files = vec![PathBuf::from("/tmp/a.rs")];
        session.active = Some(0);
        session.expanded = vec![PathBuf::from("/tmp")];
        let text = serde_json::to_string(&session).unwrap();
        let back: Session = serde_json::from_str(&text).unwrap();
        assert_eq!(back.files, session.files);
        assert_eq!(back.active, Some(0));
        assert_eq!(back.expanded, session.expanded);
    }
}
