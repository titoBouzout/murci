//! The command vocabulary a keymap can bind to.
//!
//! A command is a *name plus arguments* — the stable, serializable surface that
//! `keymap.json` talks to. `Action` is the internal one, and stays free to
//! carry things (`TabId`, `DocId`) that no config file could name. Resolving a
//! command reads state (which tab is active, what the current zoom is) and
//! produces at most one action.
//!
//! Adding a command is one variant, one arm in `parse`, one arm in `to_action`.

use std::path::PathBuf;

use serde_json::Value;

use crate::panels::PanelId;
use crate::state::action::{Action, ClipOp, Side};
use crate::state::tab::EditOp;
use crate::state::AppState;
use crate::syntax::Language;
use crate::user::menus::MenuId;

/// What a command was invoked *on*. A keyboard chord has no target and acts on
/// whatever is active; a context menu entry acts on the row or tab that was
/// right-clicked, which is not necessarily the active one.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Target {
    #[default]
    None,
    Tab(usize),
    Path(PathBuf),
}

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
    CloseOtherTabs,
    CloseAllTabs,
    NextTab,
    PrevTab,
    Quit,
    /// Open the target: a file in a tab, a folder by expanding it.
    Open,
    /// Make the target folder (or a file's folder) the workspace.
    SetWorkspaceHere,
    CopyPath,
    CopyName,
    RevealInTree,
    NewFileHere,
    NewFolderHere,
    Rename,
    Delete,
    SetLanguage(Language),

    // ---- shell -----------------------------------------------------------
    ToggleSidebar,
    ToggleMinimap,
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
    Cut,
    Copy,
    Paste,

    // ---- the user folder ---------------------------------------------------
    OpenKeymap,
    OpenMousemap,
    /// Open one of the context menu files.
    OpenMenu(MenuId),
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
            "close_other_tabs" => Command::CloseOtherTabs,
            "close_all_tabs" => Command::CloseAllTabs,
            "next_tab" => Command::NextTab,
            "prev_tab" => Command::PrevTab,
            "quit" => Command::Quit,

            "open" => Command::Open,
            "set_workspace_here" | "open_folder_here" => Command::SetWorkspaceHere,
            "copy_path" => Command::CopyPath,
            "copy_name" => Command::CopyName,
            "reveal_in_tree" => Command::RevealInTree,
            "new_file_here" => Command::NewFileHere,
            "new_folder_here" => Command::NewFolderHere,
            "rename" => Command::Rename,
            "delete" => Command::Delete,
            "set_language" => {
                let id = string("language")?;
                Command::SetLanguage(
                    Language::from_id(&id).ok_or_else(|| format!("unknown language `{id}`"))?,
                )
            }

            "toggle_sidebar" => Command::ToggleSidebar,
            "toggle_minimap" => Command::ToggleMinimap,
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
            "cut" => Command::Cut,
            "copy" => Command::Copy,
            "paste" => Command::Paste,

            "open_keymap" => Command::OpenKeymap,
            "open_mousemap" => Command::OpenMousemap,
            "open_menu" => Command::OpenMenu(match string("menu")?.as_str() {
                "tab" | "tabs" => MenuId::Tab,
                "editor" | "file" => MenuId::Editor,
                "tree" | "filetree" | "sidebar" => MenuId::Tree,
                other => return Err(format!("unknown menu `{other}`")),
            }),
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

    /// Resolve against the current state, with no target: what a keyboard
    /// chord or a menu bar entry does.
    pub fn to_action(&self, state: &AppState) -> Option<Action> {
        self.to_action_for(state, &Target::None)
    }

    /// Resolve against the current state and what was right-clicked. `None`
    /// means "nothing to do right now" — no active tab, no path to act on, or
    /// a deliberately unbound chord.
    pub fn to_action_for(&self, state: &AppState, target: &Target) -> Option<Action> {
        // A targeted command falls back to the active tab, so the same entry
        // works from a context menu and from the keyboard.
        let index = match target {
            Target::Tab(index) if *index < state.tabs.len() => Some(*index),
            _ => state.active_tab,
        };
        let tab = index.and_then(|i| state.tabs.get(i)).map(|t| t.id);
        let edit = |op: EditOp| tab.map(|tab| Action::Edit { tab, op });
        // The file a command acts on: the clicked row, else the clicked or
        // active tab's document.
        let path = || -> Option<PathBuf> {
            match target {
                Target::Path(path) => Some(path.clone()),
                _ => tab.and_then(|t| state.doc_of(t)).and_then(|d| d.path.clone()),
            }
        };
        // Where a "new file here" lands: the folder itself, or the folder the
        // clicked file is in.
        let dir = || -> Option<PathBuf> {
            let path = path()?;
            if path.is_dir() {
                Some(path)
            } else {
                path.parent().map(|p| p.to_path_buf())
            }
        };

        Some(match self {
            Command::None => return None,

            Command::NewFile => Action::NewFile,
            Command::OpenFile => Action::OpenFileDialog,
            Command::OpenFolder => Action::OpenFolderDialog,
            Command::Save => match target {
                Target::Tab(_) => Action::SaveTab(index?),
                _ => Action::Save,
            },
            Command::SaveAs => Action::SaveAs,
            Command::CloseTab => Action::CloseTab(index?),
            Command::CloseOtherTabs => Action::CloseOtherTabs(index?),
            Command::CloseAllTabs => Action::CloseAllTabs,

            Command::Open => Action::OpenPath(path()?),
            Command::SetWorkspaceHere => Action::SetWorkspace(dir()?),
            Command::CopyPath => Action::CopyText(path()?.display().to_string()),
            Command::CopyName => Action::CopyText(
                path()?
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())?,
            ),
            Command::RevealInTree => Action::RevealInTree(path()?),
            Command::NewFileHere => Action::NewFileIn(dir()?),
            Command::NewFolderHere => Action::NewFolderIn(dir()?),
            Command::Rename => Action::RenamePath(path()?),
            Command::Delete => Action::DeletePath(path()?),
            Command::SetLanguage(language) => Action::SetLanguage(*language),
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
            Command::ToggleMinimap => Action::ToggleMinimap,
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
            Command::Cut => Action::Clipboard(ClipOp::Cut),
            Command::Copy => Action::Clipboard(ClipOp::Copy),
            Command::Paste => Action::Clipboard(ClipOp::Paste),

            Command::OpenKeymap => Action::OpenUserFile(crate::user::KEYMAP),
            Command::OpenMousemap => Action::OpenUserFile(crate::user::MOUSEMAP),
            Command::OpenMenu(id) => Action::OpenUserFile(id.file_name()),
            Command::OpenUserFolder => Action::OpenUserFolder,
            Command::ReloadKeymap => Action::ReloadKeymap,
        })
    }
}
