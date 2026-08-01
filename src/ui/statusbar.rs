use crate::state::action::Action;
use crate::state::document::Severity;
use crate::state::AppState;

pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = &state.theme;
    let small = |text: String| egui::RichText::new(text).size(11.0).color(theme.text_dim);

    ui.horizontal(|ui| {
        if let (Some(doc), Some(view)) = (state.active_doc(), state.active_view()) {
            let pos = view.cursor.min(doc.len_chars());
            let line = doc.text.char_to_line(pos);
            let col = pos - doc.text.line_to_char(line);
            ui.label(small(format!("Ln {}, Col {}", line + 1, col + 1)));

            if view.has_selection() {
                let (a, b) = view.selection();
                ui.label(small(format!("({} selected)", b - a)));
            }

            ui.separator();
            ui.label(small(format!("{} lines", doc.len_lines())));

            ui.separator();
            if ui
                .selectable_label(false, small(doc.language.name().to_string()))
                .clicked()
            {
                // The Language menu owns the list; this is just a jump hint.
                actions.push(Action::Status("Language menu ↑".into()));
            }

            ui.separator();
            let status = state.lsp_status(doc.language);
            ui.label(small(format!("LSP: {}", status.label())));

            if let Some(items) = doc.diagnostics.get() {
                let errors = items
                    .iter()
                    .filter(|d| d.severity == Severity::Error)
                    .count();
                let warnings = items
                    .iter()
                    .filter(|d| d.severity == Severity::Warning)
                    .count();
                if errors + warnings > 0 {
                    ui.separator();
                    ui.label(
                        egui::RichText::new(format!("✖ {errors}"))
                            .size(11.0)
                            .color(theme.error),
                    );
                    ui.label(
                        egui::RichText::new(format!("⚠ {warnings}"))
                            .size(11.0)
                            .color(theme.warning),
                    );
                }
            }

            // Honest signal: colors on screen predate the newest keystroke.
            if doc.highlights.is_stale(doc.version) {
                ui.separator();
                ui.label(small("syntax…".into()));
            }
        } else {
            ui.label(small("no document".into()));
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !state.status.is_empty() {
                ui.label(small(state.status.clone()));
            }
        });
    });

    actions
}
