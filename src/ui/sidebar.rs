use crate::state::action::{Action, Side};
use crate::state::AppState;

use super::Ctx;

/// The sidebar host. Flipping sides is a state read, not a rebuild: the panel
/// list and the active panel are identical either way.
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    if !state.sidebar.visible {
        return actions;
    }

    let panel = match state.sidebar.side {
        Side::Left => egui::Panel::left("sidebar"),
        Side::Right => egui::Panel::right("sidebar"),
    };

    let response = panel
        .resizable(true)
        .default_size(state.sidebar.width)
        .size_range(egui::Rangef::new(160.0, 720.0))
        .frame(
            egui::Frame::NONE
                .fill(state.theme.chrome)
                .inner_margin(egui::Margin::symmetric(6, 4)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for panel in &state.panels {
                    let selected = state.sidebar.active == panel.id();
                    if ui
                        .selectable_label(selected, panel.icon())
                        .on_hover_text(panel.title())
                        .clicked()
                    {
                        actions.push(Action::ActivatePanel(panel.id()));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let flip = match state.sidebar.side {
                        Side::Left => ("»", Side::Right, "Move sidebar right"),
                        Side::Right => ("«", Side::Left, "Move sidebar left"),
                    };
                    if ui.small_button(flip.0).on_hover_text(flip.2).clicked() {
                        actions.push(Action::SetSidebarSide(flip.1));
                    }
                });
            });
            ui.separator();

            let cx = Ctx {
                state,
                tab: state.active_tab_id(),
                is_active_tab: false,
            };
            if let Some(panel) = state.panels.iter().find(|p| p.id() == state.sidebar.active) {
                actions.extend(panel.ui(&cx, ui));
            }
        });

    // The user's drag is authoritative; write it back through an action so the
    // stored width and the rendered width can never disagree.
    let width = response.response.rect.width();
    if (width - state.sidebar.width).abs() > 0.5 {
        actions.push(Action::SetSidebarWidth(width));
    }

    actions
}
