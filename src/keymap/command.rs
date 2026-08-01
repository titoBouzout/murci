//! The command vocabulary a keymap can bind to.
//!
//! A command is a *name plus arguments* — the stable, serializable surface that
//! `keymap.json` talks to. `Action` is the internal one, and stays free to
//! carry things (`TabId`, `DocId`) that no config file could name. Resolving a
//! command reads state (which tab is active, what the current zoom is) and
//! produces at most one action.
//!
//! Adding a command is one variant, one arm in `parse`, one arm in `to_action`.

use serde_json::Value;

use crate::panels::PanelId;
use crate::state::action::{Action, Side};
use crate::state::tab::EditOp;
use crate::state::AppState;

#[derive(Clone, PartialEq, Debug)]
pub enum Command {
    /// Bound to nothing on purpose: shadows an earlier binding on that chord.
    None,

    // ---- files and tabs --------------------------------------------------
    NewFile,
    OpenFile,
    OpenFolder,
    Save,
    SaveAs,
    CloseTab,
    NextTab,
    PrevTab,
    Quit,

    // ---- shell -----------------------------------------------------------
    ToggleSidebar,
    ShowPanel(PanelId),
    SidebarSide(Side),
    RefreshTree,

    // ---- zoom ------------------------------------------------------------
    /// Whole-UI zoom: editor text, chrome, spacing, everything.
    AdjustZoom(f32),
    SetZoom(f32),
    /// Editor text only, in points, independent of the UI zoom.
    AdjustFontSize(f32),
    SetFontSize(f32),

    // ---- editor ----------------------------------------------------------
    Undo,
    Redo,
    SelectAll,
    ToggleComment,
    Indent,
    Outdent,

    // ---- the user folder ---------------------------------------------------
    OpenKeymap,
    OpenMousemap,
    /// Show the user folder in the file tree.
    OpenUserFolder,
    ReloadKeymap,
}

impl Command {
    pub fn parse(name: &str, args: &Value) -> Result<Command, String> {
        let number = |key: &str, default: f64| -> Result<f32, String> {
            match args.get(key) {
                None => Ok(default as f32),
                Some(Value::Number(n)) => Ok(n.as_f64().unwrap_or(default) as f32),
                Some(other) => Err(format!("`{key}` must be a number, got {other}")),
            }
        };
        let string = |key: &str| -> Result<String, String> {
            match args.get(key) {
                Some(Value::String(s)) => Ok(s.to_lowercase()),
                Some(other) => Err(format!("`{key}` must be a string, got {other}")),
                None => Err(format!("`{name}` needs a `{key}` argument")),
            }
        };

        Ok(match name {
            "none" => Command::None,

            "new_file" => Command::NewFile,
            "open_file" => Command::OpenFile,
            "open_folder" => Command::OpenFolder,
            "save" => Command::Save,
            "save_as" => Command::SaveAs,
            "close_tab" => Command::CloseTab,
            "next_tab" => Command::NextTab,
            "prev_tab" => Command::PrevTab,
            "quit" => Command::Quit,

            "toggle_sidebar" => Command::ToggleSidebar,
            "show_panel" => Command::ShowPanel(match string("panel")?.as_str() {
                "files" | "filetree" | "explorer" => PanelId::Files,
                "search" | "find" => PanelId::Search,
                "diagnostics" | "problems" => PanelId::Diagnostics,
                other => return Err(format!("unknown panel `{other}`")),
            }),
            "sidebar_side" => Command::SidebarSide(match string("side")?.as_str() {
                "left" => Side::Left,
                "right" => Side::Right,
                other => return Err(format!("unknown side `{other}`")),
            }),
            "refresh_tree" => Command::RefreshTree,

            "adjust_zoom" => Command::AdjustZoom(number("delta", 0.1)?),
            "set_zoom" => Command::SetZoom(number("zoom", 1.0)?),
            "adjust_font_size" => Command::AdjustFontSize(number("delta", 1.0)?),
            "set_font_size" => Command::SetFontSize(number("size", 14.0)?),

            "undo" => Command::Undo,
            "redo" => Command::Redo,
            "select_all" => Command::SelectAll,
            "toggle_comment" => Command::ToggleComment,
            "indent" => Command::Indent,
            "outdent" => Command::Outdent,

            "open_keymap" => Command::OpenKeymap,
            "open_mousemap" => Command::OpenMousemap,
            "open_user_folder" => Command::OpenUserFolder,
            "reload_keymap" | "reload_settings" => Command::ReloadKeymap,

            other => return Err(format!("unknown command `{other}`")),
        })
    }

    /// Scale a relative command by how far the input moved. Anything absolute
    /// or discrete is unaffected: half a wheel notch still opens one file.
    pub fn scaled(&self, factor: f32) -> Command {
        match self {
            Command::AdjustZoom(delta) => Command::AdjustZoom(delta * factor),
            Command::AdjustFontSize(delta) => Command::AdjustFontSize(delta * factor),
            other => other.clone(),
        }
    }

    /// Resolve against the current state. `None` means "nothing to do right
    /// now" — no active tab, or a deliberately unbound chord.
    pub fn to_action(&self, state: &AppState) -> Option<Action> {
        let tab = state.active_tab_id();
        let edit = |op: EditOp| tab.map(|tab| Action::Edit { tab, op });

        Some(match self {
            Command::None => return None,

            Command::NewFile => Action::NewFile,
            Command::OpenFile => Action::OpenFileDialog,
            Command::OpenFolder => Action::OpenFolderDialog,
            Command::Save => Action::Save,
            Command::SaveAs => Action::SaveAs,
            Command::CloseTab => Action::CloseTab(state.active_tab?),
            Command::NextTab => {
                let index = state.active_tab?;
                Action::SelectTab((index + 1) % state.tabs.len().max(1))
            }
            Command::PrevTab => {
                let index = state.active_tab?;
                let count = state.tabs.len().max(1);
                Action::SelectTab((index + count - 1) % count)
            }
            Command::Quit => Action::Quit,

            Command::ToggleSidebar => Action::ToggleSidebar,
            Command::ShowPanel(id) => Action::ActivatePanel(*id),
            Command::SidebarSide(side) => Action::SetSidebarSide(*side),
            Command::RefreshTree => Action::RefreshTree,

            Command::AdjustZoom(delta) => Action::AdjustZoom(*delta),
            Command::SetZoom(zoom) => Action::SetZoom(*zoom),
            Command::AdjustFontSize(delta) => Action::AdjustFontSize(*delta),
            Command::SetFontSize(size) => Action::SetFontSize(*size),

            Command::Undo => Action::Undo { tab: tab? },
            Command::Redo => Action::Redo { tab: tab? },
            Command::SelectAll => Action::SelectAll { tab: tab? },
            Command::ToggleComment => edit(EditOp::ToggleComment)?,
            Command::Indent => edit(EditOp::Indent)?,
            Command::Outdent => edit(EditOp::Outdent)?,

            Command::OpenKeymap => Action::OpenUserFile(crate::user::KEYMAP),
            Command::OpenMousemap => Action::OpenUserFile(crate::user::MOUSEMAP),
            Command::OpenUserFolder => Action::OpenUserFolder,
            Command::ReloadKeymap => Action::ReloadKeymap,
        })
    }
}
