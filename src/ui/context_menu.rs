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
        entries(state, ui, state.menus.get(id), &target, actions);
    });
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
                    entries(state, ui, children, target, actions);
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
