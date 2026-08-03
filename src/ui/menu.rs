use crate::keymap::Command;
use crate::state::action::{Action, Side};
use crate::state::AppState;
use crate::state::tab::Case;
use crate::syntax::Language;
use crate::user::menus::MenuId;
use crate::workers::lsp::Ask;

/// A menu entry for a keymap command. Just the caption: chords live in
/// `keymap.json`, and repeating them here only makes the menu wider.
fn item(state: &AppState, ui: &mut egui::Ui, label: &str, command: Command) -> Option<Action> {
    if ui.button(label).clicked() {
        ui.close();
        return command.to_action(state);
    }
    None
}

/// A menu entry for a command that flips a preference. It shows the setting as
/// it is right now, so a toggle whose effect is invisible — word wrap on a file
/// with no long lines — still reads as having done something.
fn toggle(
    state: &AppState,
    ui: &mut egui::Ui,
    label: &str,
    on: bool,
    command: Command,
) -> Option<Action> {
    let mut on = on;
    if ui.checkbox(&mut on, label).clicked() {
        ui.close();
        return command.to_action(state);
    }
    None
}

pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let active_tab = state.active_tab_id();

    egui::MenuBar::new().ui(ui, |ui| {
        ui.menu_button("File", |ui| {
            actions.extend(item(state, ui, "New File", Command::NewFile));
            actions.extend(item(state, ui, "Open File…", Command::OpenFile));
            actions.extend(item(state, ui, "Open Folder…", Command::OpenFolder));
            actions.extend(item(state, ui, "New Window", Command::NewWindow));
            actions.extend(item(
                state,
                ui,
                "Open in New Window",
                Command::OpenInNewWindow,
            ));
            actions.extend(item(state, ui, "Close Window", Command::CloseWindow));
            ui.separator();
            actions.extend(item(state, ui, "Save", Command::Save));
            actions.extend(item(state, ui, "Save As…", Command::SaveAs));
            actions.extend(item(state, ui, "Save All", Command::SaveAll));
            actions.extend(item(state, ui, "Revert", Command::Reload));
            ui.separator();
            actions.extend(item(state, ui, "Reveal", Command::Reveal));
            actions.extend(item(state, ui, "Locate in Sidebar", Command::Locate));
            ui.separator();
            actions.extend(item(state, ui, "Next Tab", Command::NextTab));
            actions.extend(item(state, ui, "Previous Tab", Command::PrevTab));
            actions.extend(item(state, ui, "Move Tab Left", Command::MoveTab(-1)));
            actions.extend(item(state, ui, "Move Tab Right", Command::MoveTab(1)));
            ui.separator();
            actions.extend(item(state, ui, "Close Tab", Command::CloseTab));
            actions.extend(item(
                state,
                ui,
                "Close Other Tabs",
                Command::CloseOtherTabs { force: false },
            ));
            actions.extend(item(state, ui, "Close All Tabs", Command::CloseAllTabs));
            actions.extend(item(
                state,
                ui,
                "Reopen Closed Tab",
                Command::ReopenClosedTab,
            ));
            actions.extend(item(state, ui, "Quit", Command::Quit));
        });

        ui.menu_button("Edit", |ui| {
            ui.add_enabled_ui(active_tab.is_some(), |ui| {
                actions.extend(item(state, ui, "Undo", Command::Undo));
                actions.extend(item(state, ui, "Redo", Command::Redo));
                ui.separator();
                actions.extend(item(state, ui, "Cut", Command::Cut));
                actions.extend(item(state, ui, "Copy", Command::Copy));
                actions.extend(item(state, ui, "Paste", Command::Paste));
                ui.separator();
                actions.extend(item(state, ui, "Select All", Command::SelectAll));
                actions.extend(item(state, ui, "Select Line", Command::SelectLine { add: false }));
                actions.extend(item(state, ui, "Toggle Comment", Command::ToggleComment));
                actions.extend(item(state, ui, "Indent", Command::Indent));
                actions.extend(item(state, ui, "Outdent", Command::Outdent));
                ui.separator();
                actions.extend(item(state, ui, "Duplicate Line", Command::DuplicateLine));
                actions.extend(item(state, ui, "Delete Line", Command::DeleteLine));
                actions.extend(item(
                    state,
                    ui,
                    "Move Line Up",
                    Command::MoveLines { down: false },
                ));
                actions.extend(item(
                    state,
                    ui,
                    "Move Line Down",
                    Command::MoveLines { down: true },
                ));
                ui.separator();
                actions.extend(item(state, ui, "Title Case", Command::Recase(Case::Title)));
                actions.extend(item(state, ui, "lowercase", Command::Recase(Case::Lower)));
                actions.extend(item(state, ui, "UPPERCASE", Command::Recase(Case::Upper)));
            });
            ui.separator();
            actions.extend(item(
                state,
                ui,
                "Find and Replace…",
                Command::Find { names: false },
            ));
            actions.extend(item(
                state,
                ui,
                "Find Files Named…",
                Command::Find { names: true },
            ));
        });

        // Everything a language server can answer. Greyed out when there is no
        // document to ask about, like the Edit menu.
        ui.menu_button("Code", |ui| {
            ui.add_enabled_ui(active_tab.is_some(), |ui| {
                actions.extend(item(state, ui, "Show Type", Command::Hover));
                ui.separator();
                actions.extend(item(
                    state,
                    ui,
                    "Go to Definition",
                    Command::Goto {
                        kind: Ask::Definition,
                        peek: false,
                    },
                ));
                actions.extend(item(
                    state,
                    ui,
                    "Peek Definition",
                    Command::Goto {
                        kind: Ask::Definition,
                        peek: true,
                    },
                ));
                actions.extend(item(
                    state,
                    ui,
                    "Go to Type Definition",
                    Command::Goto {
                        kind: Ask::TypeDefinition,
                        peek: false,
                    },
                ));
                actions.extend(item(
                    state,
                    ui,
                    "Peek Type Definition",
                    Command::Goto {
                        kind: Ask::TypeDefinition,
                        peek: true,
                    },
                ));
                actions.extend(item(
                    state,
                    ui,
                    "Go to Implementation",
                    Command::Goto {
                        kind: Ask::Implementation,
                        peek: false,
                    },
                ));
                actions.extend(item(
                    state,
                    ui,
                    "Go to Declaration",
                    Command::Goto {
                        kind: Ask::Declaration,
                        peek: false,
                    },
                ));
                actions.extend(item(
                    state,
                    ui,
                    "Find References",
                    Command::Goto {
                        kind: Ask::References,
                        peek: false,
                    },
                ));
            });
            ui.separator();
            actions.extend(item(
                state,
                ui,
                "Install Language Server…",
                Command::InstallLanguageServer,
            ));
            actions.extend(item(
                state,
                ui,
                "Update Sublime Syntaxes…",
                Command::UpdateSyntaxes,
            ));
            // The language decides which server answers, so it belongs here
            // rather than three menus away.
            ui.menu_button("Language", |ui| {
                let current = state.active_doc().map(|d| d.language);
                for language in Language::ALL {
                    if ui
                        .radio(current == Some(*language), language.name())
                        .clicked()
                    {
                        actions.push(Action::SetLanguage(*language));
                        ui.close();
                    }
                }
            });
        });

        ui.menu_button("View", |ui| {
            // How a view draws is the view's own answer; the preference is
            // only what a new one starts as, so the ticks report the view the
            // keyboard is in.
            let view = state.focused_view();
            let (wrap, minimap, current_line) = match view {
                Some(view) => (view.word_wrap, view.minimap, view.current_line),
                None => (state.word_wrap, state.minimap, state.current_line),
            };
            actions.extend(toggle(
                state,
                ui,
                "Sidebar",
                state.win().sidebar.visible,
                Command::ToggleSidebar,
            ));
            actions.extend(toggle(
                state,
                ui,
                "Minimap",
                minimap,
                Command::ToggleMinimap,
            ));
            actions.extend(toggle(
                state,
                ui,
                "Current Line",
                current_line,
                Command::ToggleCurrentLine,
            ));
            actions.extend(toggle(
                state,
                ui,
                "Word Wrap",
                wrap,
                Command::ToggleWordWrap,
            ));
            ui.separator();
            let left = state.win().sidebar.side == Side::Left;
            if ui.radio(left, "Sidebar Left").clicked() {
                actions.push(Action::SetSidebarSide(Side::Left));
                ui.close();
            }
            if ui.radio(!left, "Sidebar Right").clicked() {
                actions.push(Action::SetSidebarSide(Side::Right));
                ui.close();
            }
            ui.separator();
            for panel in &state.panels {
                let selected = state.win().sidebar.active == panel.id() && state.win().sidebar.visible;
                if ui.radio(selected, panel.title()).clicked() {
                    actions.push(Action::ActivatePanel(panel.id()));
                    ui.close();
                }
            }
            ui.separator();
            actions.extend(item(state, ui, "Zoom In", Command::AdjustZoom(0.1)));
            actions.extend(item(state, ui, "Zoom Out", Command::AdjustZoom(-0.1)));
            actions.extend(item(state, ui, "Reset Zoom", Command::SetZoom(1.0)));
            ui.separator();
            actions.extend(item(
                state,
                ui,
                "Bigger Editor Font",
                Command::AdjustFontSize(1.0),
            ));
            actions.extend(item(
                state,
                ui,
                "Smaller Editor Font",
                Command::AdjustFontSize(-1.0),
            ));
            actions.extend(item(
                state,
                ui,
                "Reset Editor Font",
                Command::SetFontSize(14.0),
            ));
        });

        ui.menu_button("User", |ui| {
            actions.extend(item(
                state,
                ui,
                "Open User Folder",
                Command::OpenUserFolder,
            ));
            ui.separator();
            actions.extend(item(state, ui, "Edit Settings…", Command::OpenSettings));
            actions.extend(item(state, ui, "Edit Keymap…", Command::OpenKeymap));
            actions.extend(item(state, ui, "Edit Mousemap…", Command::OpenMousemap));
            ui.menu_button("Edit Context Menus", |ui| {
                actions.extend(item(
                    state,
                    ui,
                    "Tab Bar…",
                    Command::OpenMenu(MenuId::Tab),
                ));
                actions.extend(item(
                    state,
                    ui,
                    "Editor…",
                    Command::OpenMenu(MenuId::Editor),
                ));
                actions.extend(item(
                    state,
                    ui,
                    "File Tree…",
                    Command::OpenMenu(MenuId::Tree),
                ));
            });
            actions.extend(item(state, ui, "Reload Settings", Command::ReloadSettings));
            actions.extend(item(
                state,
                ui,
                "Restore Default Config…",
                Command::RestoreDefaultConfig,
            ));
            ui.separator();
            let folder = match crate::user::dir() {
                Some(dir) => dir.display().to_string(),
                None => "no config directory".to_string(),
            };
            ui.label(
                egui::RichText::new(folder)
                    .size(11.0)
                    .color(state.theme.text_dim),
            );
            if state.keymap.sources.is_empty() {
                ui.label(
                    egui::RichText::new("built-in defaults only")
                        .size(11.0)
                        .color(state.theme.text_dim),
                );
            }
            for source in &state.keymap.sources {
                let name = source
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| source.display().to_string());
                ui.label(
                    egui::RichText::new(format!("loaded {name}"))
                        .size(11.0)
                        .color(state.theme.text_dim),
                );
            }
            for error in state
                .keymap
                .errors
                .iter()
                .chain(state.menus.errors.iter())
                .take(8)
            {
                ui.label(
                    egui::RichText::new(error)
                        .size(11.0)
                        .color(state.theme.error),
                );
            }
        });
    });

    actions
}
