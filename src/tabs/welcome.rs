use crate::state::action::Action;
use crate::ui::Ctx;

use super::TabContent;

pub struct WelcomeTab;

impl TabContent for WelcomeTab {
    fn title(&self, _cx: &Ctx<'_>) -> String {
        "Welcome".into()
    }

    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action> {
        let mut actions = Vec::new();
        let theme = &cx.state.theme;
        ui.painter()
            .rect_filled(ui.max_rect(), 0.0, theme.bg);

        ui.vertical_centered(|ui| {
            ui.add_space(80.0);
            ui.label(
                egui::RichText::new("text-editor")
                    .size(30.0)
                    .color(theme.text),
            );
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("derived state · nothing blocks the frame")
                    .size(13.0)
                    .color(theme.text_dim),
            );
            ui.add_space(28.0);

            if ui.button("Open Folder…").clicked() {
                actions.push(Action::OpenFolderDialog);
            }
            if ui.button("Open File…").clicked() {
                actions.push(Action::OpenFileDialog);
            }
            if ui.button("New File").clicked() {
                actions.push(Action::NewFile);
            }

            ui.add_space(28.0);
            ui.label(
                egui::RichText::new(SHORTCUTS)
                    .size(12.0)
                    .monospace()
                    .color(theme.text_dim),
            );
        });

        actions
    }
}

const SHORTCUTS: &str = "\
Ctrl+O  open file        Ctrl+S  save
Ctrl+N  new file         Ctrl+W  close tab
Ctrl+B  toggle sidebar   Ctrl+/  toggle comment
Ctrl+Z  undo             Ctrl+Shift+Z  redo
Ctrl+F  project search   Ctrl+= / Ctrl+-  font size";
