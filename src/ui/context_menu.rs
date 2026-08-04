//! Rendering for the data-defined context menus.
//!
//! Recursive over [`Entry`], like every other part of the render pass: reads
//! state, returns intents, mutates nothing. Entries whose command has nothing
//! to act on right now (no path, no tab) are shown greyed rather than hidden,
//! so a menu keeps the same shape wherever you open it.
//!
//! A menu is exactly as wide as its widest caption. Nothing here sets a
//! minimum: a floor wider than the words is blank space to the right of every
//! entry, and a menu is a list of names, not a panel.

use crate::keymap::command::Target;
use crate::state::action::Action;
use crate::state::AppState;
use crate::user::menus::{Entry, MenuId};

/// Attach a menu to a response. Right-click opens it; the actions it produces
/// come back through the same channel every other widget uses.
pub fn attach(
    state: &AppState,
    response: &egui::Response,
    id: MenuId,
    target: Target,
    actions: &mut Vec<Action>,
) {
    response.context_menu(|ui| {
        scrolled(state, ui, |ui| {
            entries(state, ui, state.menus.get(id), &target, actions);
        });
    });
}

/// A menu no taller than the screen it is on.
///
/// A list of names is normally shorter than the window and this costs nothing:
/// the scroll area shrinks to its content, so the bar appears only when the
/// entries genuinely do not fit — a short window, or a submenu with a language
/// per row. Without it the entries past the edge are drawn where no pointer can
/// reach them, which is a menu that lies about what it offers.
pub fn scrolled(state: &AppState, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    // Whichever is smaller: what the theme allows, and the window less the
    // margin a popup is kept inside of. Anything shorter than that is laid out
    // exactly as it was before.
    let room = (ui.ctx().viewport_rect().height() - 16.0)
        .min(state.theme.metrics.menu_max_height)
        .max(64.0);
    egui::ScrollArea::vertical()
        .max_height(room)
        .show(ui, add);
}

fn entries(
    state: &AppState,
    ui: &mut egui::Ui,
    list: &[Entry],
    target: &Target,
    actions: &mut Vec<Action>,
) {
    for entry in list {
        match entry {
            Entry::Separator => {
                ui.separator();
            }
            Entry::Submenu { caption, children } => {
                ui.menu_button(caption, |ui| {
                    scrolled(state, ui, |ui| {
                        entries(state, ui, children, target, actions);
                    });
                });
            }
            Entry::Item { caption, command } => {
                let action = command.to_action_for(state, target);
                let enabled = action.is_some();
                if ui
                    .add_enabled(enabled, egui::Button::new(caption))
                    .clicked()
                {
                    ui.close();
                    actions.extend(action);
                }
            }
        }
    }
}
