use crate::state::action::Action;
use crate::ui::Ctx;

use super::{Panel, PanelId};

pub struct SearchPanel;

impl Panel for SearchPanel {
    fn id(&self) -> PanelId {
        PanelId::Search
    }
    fn title(&self) -> &'static str {
        "Search"
    }
    fn icon(&self) -> &'static str {
        crate::ui::icon::SEARCH
    }

    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action> {
        let mut actions = Vec::new();
        let state = cx.state;
        let theme = state.theme();

        let names = state.search.names;

        // Whatever the search is scoped to, said plainly: a search that only
        // covers one folder must not look like a search of the project.
        let scope = match (&state.search.scope, &state.win().workspace) {
            (Some(scope), _) => scope.display().to_string(),
            (None, Some(root)) => root.display().to_string(),
            (None, None) => "no folder open".to_string(),
        };
        ui.label(
            egui::RichText::new(format!(
                "{} in {scope}",
                if names { "file names" } else { "contents" }
            ))
            .size(cx.state.ui_font_size())
            .color(theme.text_dim),
        );

        // The widget edits a scratch copy; `state.search.query` stays the single
        // source of truth and is updated through an action.
        let mut query = state.search.query.clone();
        let response = ui.add(
            egui::TextEdit::singleline(&mut query)
                .hint_text(if names { "File name…" } else { "Find…" })
                .desired_width(f32::INFINITY),
        );
        if response.changed() {
            actions.push(Action::SetSearchQuery(query));
        }
        let submitted =
            response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

        // Replacing a file name is a rename, not a search-and-replace, so the
        // field is only there in contents mode.
        if !names {
            let mut replacement = state.search.replacement.clone();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut replacement)
                        .hint_text("Replace with…")
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                actions.push(Action::SetSearchReplacement(replacement));
            }
        }

        ui.horizontal(|ui| {
            let mut case = state.search.case_sensitive;
            if ui.checkbox(&mut case, "Aa").changed() {
                actions.push(Action::ToggleSearchCase);
            }
            if ui.button("Search").clicked() || submitted {
                actions.push(Action::RunSearch);
            }
            if !names {
                let response = ui.button("Replace All");
                crate::ui::tooltip::on(state, &response, "Rewrite every match on disk");
                if response.clicked() {
                    actions.push(Action::ReplaceAll);
                }
            }
            if state.search.running {
                ui.spinner();
            }
        });

        let count = state.search.results.len();
        ui.label(
            egui::RichText::new(if state.search.truncated {
                format!("{count}+ results (truncated)")
            } else {
                format!("{count} results")
            })
            .size(cx.state.ui_font_size())
            .color(theme.text_dim),
        );
        ui.separator();

        // A hit is two lines — the file, then the line it matched on — so the
        // theme's row height is doubled and its padding counted once.
        let metrics = &cx.state.theme().metrics;
        let row_h = (metrics.row_height * 2.0)
            .max(ui.text_style_height(&egui::TextStyle::Body) * 2.0 + metrics.row_padding.vertical());
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, row_h, count, |ui, range| {
                for index in range {
                    let hit = &state.search.results[index];
                    let name = hit
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let response = ui
                        .allocate_ui(egui::vec2(ui.available_width(), row_h), |ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    egui::RichText::new(if names {
                                        name.clone()
                                    } else {
                                        format!("{name}:{}", hit.line + 1)
                                    })
                                    .size(cx.state.ui_font_size())
                                    .color(theme.accent),
                                );
                                ui.label(
                                    egui::RichText::new(hit.text.trim())
                                        .size(cx.state.ui_font_size())
                                        .monospace()
                                        .color(theme.text_dim),
                                );
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if response.clicked() {
                        // Open, then jump. The goto lands on the tab the open
                        // activates, resolved when the action is applied.
                        actions.push(Action::RevealLocation {
                            path: hit.path.clone(),
                            line: hit.line,
                            col: hit.col,
                            // A search hit is counted in characters, the way
                            // the rope counts.
                            utf16: false,
                        });
                    }
                }
            });

        actions
    }
}
