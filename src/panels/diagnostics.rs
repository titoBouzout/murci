use crate::state::action::Action;
use crate::workers::lsp::LspStatus;
use crate::ui::Ctx;

use super::{Panel, PanelId};

pub struct DiagnosticsPanel;

impl Panel for DiagnosticsPanel {
    fn id(&self) -> PanelId {
        PanelId::Diagnostics
    }
    fn title(&self) -> &'static str {
        "Problems"
    }
    fn icon(&self) -> &'static str {
        crate::ui::icon::WARNING
    }

    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action> {
        let mut actions = Vec::new();
        let state = cx.state;
        let theme = state.theme();

        ui.label(
            egui::RichText::new("LANGUAGE SERVERS")
                .size(11.0)
                .color(theme.text_dim),
        );
        if state.lsp.is_empty() {
            ui.label(
                egui::RichText::new("none started")
                    .size(11.0)
                    .color(theme.text_dim),
            );
        }
        let mut servers: Vec<_> = state.lsp.iter().collect();
        servers.sort_by_key(|(language, _)| language.name());
        for (language, status) in servers {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(language.name()).size(11.0));
                ui.label(
                    egui::RichText::new(status.label())
                        .size(11.0)
                        .color(theme.text_dim),
                );
                // The one status worth a button. It opens the same offer the
                // status bar and the Code menu do: what is missing, and the
                // exact command that would fetch it.
                if matches!(status, LspStatus::NotInstalled(_)) {
                    if let Some(view) = state.focus() {
                        if ui
                            .add(egui::Button::new(egui::RichText::new("install").size(10.0)))
                            .clicked()
                        {
                            actions.push(Action::OfferInstall { view });
                        }
                    }
                }
            });
        }
        ui.separator();

        let mut rows = Vec::new();
        for (index, tab) in state.win().tabs.iter().enumerate() {
            let Some(view) = state.views.get(&tab.id) else {
                continue;
            };
            let Some(doc) = state.docs.get(view.doc) else {
                continue;
            };
            let Some(items) = doc.diagnostics.get() else {
                continue;
            };
            let title = doc.title();
            for item in items {
                rows.push((index, tab.id, title.clone(), item));
            }
        }
        rows.sort_by_key(|(_, _, _, item)| (item.severity as usize, item.line));

        if rows.is_empty() {
            ui.label(
                egui::RichText::new("No problems")
                    .size(12.0)
                    .color(theme.text_dim),
            );
            return actions;
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (index, tab, title, item) in rows {
                    let response = ui
                        .horizontal_wrapped(|ui| {
                            let (dot, _) = ui.allocate_exact_size(
                                egui::vec2(9.0, 9.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().circle_filled(
                                dot.center(),
                                3.5,
                                theme.severity(item.severity),
                            );
                            ui.label(
                                egui::RichText::new(format!("{title}:{}", item.line + 1))
                                    .size(11.0)
                                    .color(theme.accent),
                            );
                            ui.label(egui::RichText::new(&item.message).size(11.0));
                        })
                        .response
                        .interact(egui::Sense::click());
                    if response.clicked() {
                        actions.push(Action::SelectTab(index));
                        actions.push(Action::GotoLine {
                            tab,
                            line: item.line,
                        });
                    }
                }
            });

        actions
    }
}
