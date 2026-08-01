//! The session: what was open last time, restored on the next start.
//!
//! It lives in the user folder next to the maps, is plain JSON, and every field
//! is optional-by-default — an older or hand-edited file loses at most the
//! fields it does not mention. A session that fails to parse is ignored rather
//! than fatal: the worst outcome of a bad session file is an empty editor.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::panels::PanelId;
use crate::state::action::Side;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub workspace: Option<PathBuf>,
    /// Open files, in tab order. Unsaved buffers have no path and are skipped.
    pub files: Vec<PathBuf>,
    pub active: Option<usize>,
    /// Extra folders shown in the tree beside the workspace (the user folder).
    pub tree_roots: Vec<PathBuf>,
    /// Expanded directories, so the tree comes back the shape you left it.
    pub expanded: Vec<PathBuf>,
    pub sidebar_side: Side,
    pub sidebar_width: f32,
    pub sidebar_visible: bool,
    pub panel: PanelId,
    pub font_size: f32,
    pub minimap: bool,
    pub zoom: f32,
}

/// Restoring must never cost more than opening the same things by hand would,
/// so the two unbounded lists are capped.
pub const MAX_FILES: usize = 64;
pub const MAX_EXPANDED: usize = 256;

impl Default for Session {
    fn default() -> Self {
        Session {
            workspace: None,
            files: Vec::new(),
            active: None,
            tree_roots: Vec::new(),
            expanded: Vec::new(),
            sidebar_side: Side::Left,
            sidebar_width: 260.0,
            sidebar_visible: true,
            panel: PanelId::Files,
            font_size: 14.0,
            minimap: true,
            zoom: 1.0,
        }
    }
}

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

    /// A hand-edited file that mentions one field must not blank the rest.
    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let session: Session = serde_json::from_str(r#"{ "zoom": 1.5 }"#).unwrap();
        assert_eq!(session.zoom, 1.5);
        assert_eq!(session.font_size, 14.0);
        assert_eq!(session.sidebar_side, Side::Left);
        assert_eq!(session.panel, PanelId::Files);
        assert!(session.files.is_empty());
    }

    #[test]
    fn round_trips() {
        let mut session = Session::default();
        session.files = vec![PathBuf::from("/tmp/a.rs")];
        session.active = Some(0);
        session.sidebar_side = Side::Right;
        session.panel = PanelId::Search;
        let text = serde_json::to_string(&session).unwrap();
        let back: Session = serde_json::from_str(&text).unwrap();
        assert_eq!(back.files, session.files);
        assert_eq!(back.active, Some(0));
        assert_eq!(back.sidebar_side, Side::Right);
        assert_eq!(back.panel, PanelId::Search);
    }
}
