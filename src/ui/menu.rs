use crate::keymap::Command;
use crate::state::action::{Action, Side};
use crate::state::AppState;
use crate::syntax::Language;
use crate::user::menus::MenuId;

/// A menu entry for a keymap command. The shortcut it shows is whatever the
/// keymap says today, so a rebound chord relabels itself.
fn item(state: &AppState, ui: &mut egui::Ui, label: &str, command: Command) -> Option<Action> {
    let text = match state.keymap.shortcut_for(&command) {
        Some(chord) => format!("{label}      {chord}"),
        None => label.to_string(),
    };
    if ui.button(text).clicked() {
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
            ui.separator();
            actions.extend(item(state, ui, "Save", Command::Save));
            actions.extend(item(state, ui, "Save As…", Command::SaveAs));
            ui.separator();
            actions.extend(item(state, ui, "Close Tab", Command::CloseTab));
            actions.extend(item(state, ui, "Quit", Command::Quit));
        });

        ui.menu_button("Edit", |ui| {
            ui.add_enabled_ui(active_tab.is_some(), |ui| {
                actions.extend(item(state, ui, "Undo", Command::Undo));
                actions.extend(item(state, ui, "Redo", Command::Redo));
                ui.separator();
                actions.extend(item(state, ui, "Select All", Command::SelectAll));
                actions.extend(item(state, ui, "Toggle Comment", Command::ToggleComment));
                actions.extend(item(state, ui, "Indent", Command::Indent));
                actions.extend(item(state, ui, "Outdent", Command::Outdent));
            });
        });

        ui.menu_button("View", |ui| {
            actions.extend(item(state, ui, "Toggle Sidebar", Command::ToggleSidebar));
            actions.extend(item(state, ui, "Toggle Minimap", Command::ToggleMinimap));
            ui.separator();
            let left = state.sidebar.side == Side::Left;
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
                let selected = state.sidebar.active == panel.id() && state.sidebar.visible;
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

        ui.menu_button("Language", |ui| {
            let current = state.active_doc().map(|d| d.language);
            ui.add_enabled_ui(current.is_some(), |ui| {
                for language in Language::ALL {
                    let selected = current == Some(*language);
                    if ui.radio(selected, language.name()).clicked() {
                        actions.push(Action::SetLanguage(*language));
                        ui.close();
                    }
                }
            });
        });

        ui.menu_button("User", |ui| {
            actions.extend(item(
                state,
                ui,
                "Open User Folder",
                Command::OpenUserFolder,
            ));
            ui.separator();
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
            actions.extend(item(state, ui, "Reload Settings", Command::ReloadKeymap));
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

        ui.menu_button("Help", |ui| {
            ui.label("text-editor");
            ui.label(
                egui::RichText::new("A single AppState. One apply(). Workers reply with actions.")
                    .size(11.0)
                    .color(state.theme.text_dim),
            );
        });
    });

    actions
}
