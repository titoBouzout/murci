use crate::state::action::{Action, Side};
use crate::state::AppState;

use super::Ctx;

/// How narrow and how wide the sidebar may be — the same range the stored
/// width is clamped to, so a fit and a drag cannot disagree about the limits.
const WIDTH_RANGE: egui::Rangef = egui::Rangef { min: 140.0, max: 800.0 };

/// The sidebar host. Flipping sides is a state read, not a rebuild: the panel
/// list and the active panel are identical either way.
pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    if !state.win().sidebar.visible {
        return actions;
    }

    let id = egui::Id::new(("sidebar", state.win().id.0));
    let panel = match state.win().sidebar.side {
        Side::Left => egui::Panel::left(id),
        Side::Right => egui::Panel::right(id),
    };

    let response = panel
        .resizable(true)
        .default_size(state.win().sidebar.width)
        .size_range(egui::Rangef::new(WIDTH_RANGE.min, WIDTH_RANGE.max))
        .frame(
            egui::Frame::NONE
                .fill(state.theme.chrome)
                .inner_margin(state.theme.metrics.sidebar_padding),
        )
        .show(ui, |ui| {
            // No strip of buttons across the top. Switching panel, flipping
            // the sidebar, loading a folder and refreshing the tree are all
            // commands, and a command is reached by name — a row of icons is
            // a second, worse way to say the same four things, and one that
            // costs the panel the height it is drawn in on every window that
            // never touches it.
            //
            // Which means claiming the width here: a panel reports the width
            // of what is *in* it, and the row of buttons used to be the widest
            // thing in an empty sidebar. Without this the sidebar would shrink
            // to fit a short file name and the width the user dragged would be
            // overwritten by it on the next frame.
            ui.set_min_width(ui.available_width());

            let cx = Ctx {
                state,
                tab: state.active_tab_id(),
                is_active_tab: false,
            };
            if let Some(panel) = state.panels.iter().find(|p| p.id() == state.win().sidebar.active) {
                actions.extend(panel.ui(&cx, ui));
            }
        });

    // The user's drag is authoritative; write it back through an action so the
    // stored width and the rendered width can never disagree.
    let width = response.response.rect.width();
    if (width - state.win().sidebar.width).abs() > 0.5 {
        actions.push(Action::SetSidebarWidth(width));
    }

    // Double-clicking the edge fits the sidebar to its content: the narrowest
    // it can be with no name cropped. Pushed after the write-back above so the
    // fit is what lands, not the width that was just rendered.
    let resized = ui.ctx().read_response(id.with("__resize"));
    if resized.is_some_and(|r| r.double_clicked()) {
        let cx = Ctx {
            state,
            tab: state.active_tab_id(),
            is_active_tab: false,
        };
        let fit = state
            .panels
            .iter()
            .find(|p| p.id() == state.win().sidebar.active)
            .and_then(|p| p.preferred_width(&cx, ui.ctx()))
            .map(|w| w.clamp(WIDTH_RANGE.min, WIDTH_RANGE.max));
        if let Some(fit) = fit {
            // egui keeps its own copy of the panel's size and prefers it to
            // anything we pass in, so a width nobody dragged has to be written
            // there as well — otherwise the state would say one thing and the
            // screen show another.
            let mut outer = response.response.rect;
            match state.win().sidebar.side {
                Side::Left => outer.max.x = outer.min.x + fit,
                Side::Right => outer.min.x = outer.max.x - fit,
            }
            ui.ctx().data_mut(|data| {
                data.insert_persisted(id, egui::PanelState { outer_rect: outer });
            });
            actions.push(Action::SetSidebarWidth(fit));
        }
    }

    actions
}
