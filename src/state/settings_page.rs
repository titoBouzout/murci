//! What the settings window is editing, and what Cancel puts back.
//!
//! The window shows four files as one page — `settings.json`, `editor.json`,
//! `theme.json`, `colors.json` — and every change it makes is applied to the
//! editor the moment it is made, because that is the only honest preview: a
//! preference held in here and not in `AppState` would be a second answer to
//! what the editor is, and the file on disk would be a third (the sixth rule
//! says why that ends badly).
//!
//! So this holds no live values at all. It holds what the four files said
//! *when the window opened*, and the name of every setting this window has
//! moved since — which is exactly what Cancel needs and nothing more.
//!
//! Only what this window moved is put back. A zoom chord in another window, a
//! sidebar dragged wider, `settings.json` saved by hand in a tab — all of them
//! can happen while this window is open, and restoring a whole snapshot over
//! them would take back work nobody asked this window about.

use std::collections::{BTreeMap, BTreeSet};

use crate::user::colors::Colors;
use crate::user::settings::Settings;
use crate::user::theme::Metrics;

/// Which of the four files a setting is in — three structs, because
/// `settings.json` and `editor.json` are one `Settings` between them and
/// always have been.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Group {
    /// A preference: `settings.json` or `editor.json`.
    Settings,
    /// A gap or a size: `theme.json`.
    Theme,
    /// A colour of the interface: `colors.json`.
    Colors,
}

pub struct SettingsPage {
    /// What the files said when the window opened. Read for one thing only:
    /// what to put back for a setting this window has moved.
    pub was_settings: Settings,
    pub was_metrics: Metrics,
    pub was_colors: Colors,
    /// What this window has moved, by name. Cancel walks this and nothing
    /// else.
    pub touched: BTreeSet<(Group, String)>,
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
    pub fn new(settings: Settings, metrics: Metrics, colors: Colors) -> SettingsPage {
        SettingsPage {
            was_settings: settings,
            was_metrics: metrics,
            was_colors: colors,
            touched: BTreeSet::new(),
            pending: BTreeMap::new(),
        }
    }

    /// Whether there is anything to keep or to throw away — what the close
    /// button has to ask about.
    pub fn dirty(&self) -> bool {
        !self.touched.is_empty() || !self.pending.is_empty()
    }
}
