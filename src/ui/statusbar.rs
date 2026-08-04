use crate::state::action::Action;
use crate::state::document::Severity;
use crate::state::AppState;
use crate::syntax::Language;
use crate::workers::lsp::LspStatus;

pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = &state.theme;
    let small = |text: String| egui::RichText::new(text).size(11.0).color(theme.text_dim);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme.metrics.statusbar_gap;
        // The focused view, not the active tab: while a popup is up, that is
        // where the caret the user is moving actually is. Except when the
        // focus is a *composed* document — a hover reply, an install offer —
        // which has no file behind it: reporting "Markdown, no server" for one
        // of those is noise, so the tab underneath keeps the line.
        let focused = match (state.focused_doc(), state.focused_view()) {
            (Some(doc), Some(view)) if doc.path.is_some() => Some((doc, view)),
            _ => None,
        };
        if let Some((doc, view)) = focused.or_else(|| state.active_doc().zip(state.active_view())) {
            let pos = view.cursor().min(doc.len_chars());
            let line = doc.text.char_to_line(pos);
            let col = pos - doc.text.line_to_char(line);
            ui.label(small(format!("Ln {}, Col {}", line + 1, col + 1)));

            // With several carets the total is what matters — one caret's own
            // range says nothing about what Cut is about to take.
            let selected: usize = view
                .carets()
                .iter()
                .map(|c| {
                    let (a, b) = c.range();
                    b.min(doc.len_chars()) - a.min(doc.len_chars())
                })
                .sum();
            if selected > 0 {
                ui.label(small(format!("({selected} selected)")));
            }
            if view.carets().len() > 1 {
                ui.label(small(format!("{} carets", view.carets().len())));
            }

            ui.separator();
            ui.label(small(format!("{} lines", doc.len_lines())));

            ui.separator();
            // The syntax set is far wider than the Language menu, so a Zig or
            // Nix file is coloured by a definition the menu has no name for.
            // Say what is actually colouring it rather than "Plain Text",
            // which the colours on screen would plainly contradict.
            let named = match (doc.language, doc.syntax.as_deref()) {
                (Language::PlainText, Some(syntax)) if syntax != "Plain Text" => syntax.to_string(),
                (language, _) => language.name().to_string(),
            };
            if ui.selectable_label(false, small(named)).clicked() {
                // The Language menu owns the list; this is just a jump hint.
                actions.push(Action::Status("Language menu ↑".into()));
            }

            ui.separator();
            let status = state.lsp_status(doc.language);
            let label = small(format!("LSP: {}", status.label()));
            // A missing server is the one status you can do something about,
            // so it is a button: it resolves the same command the Code menu
            // does, and shows what would run before running anything.
            match status {
                LspStatus::NotInstalled(_) => {
                    if ui
                        .selectable_label(false, label)
                        .on_hover_text("no server: click to install one")
                        .clicked()
                    {
                        if let Some(view) = state.focus() {
                            actions.push(Action::OfferInstall { view });
                        }
                    }
                }
                _ => {
                    ui.label(label);
                }
            }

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
                        egui::RichText::new(format!("{} {errors}", super::icon::ERROR))
                            .size(11.0)
                            .color(theme.error),
                    );
                    ui.label(
                        egui::RichText::new(format!("{} {warnings}", super::icon::WARNING))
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
            if !state.win().status.is_empty() {
                ui.label(small(state.win().status.clone()));
            }
        });
    });

    actions
}
