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
    // Centred on the pointer rather than hung below it.
    //
    // egui's default is to put the menu's top-left corner at the pointer and,
    // when that does not fit, try the corner above instead. Neither fits for a
    // long menu opened halfway down the window, and what is left is a menu the
    // window's own edge cuts short — the entries past it get a scrollbar, so
    // the file you right-clicked offers you eight of its fourteen commands and
    // makes you scroll for the rest.
    //
    // Anchoring the middle of the menu at the pointer means a menu shorter than
    // the window always fits somewhere, and `Area` slides it up or down to
    // wherever that is. The alternatives are turned off so nothing overrides
    // that: they are what would otherwise re-corner it. Only when the menu is
    // taller than the whole window is there genuinely nothing to slide it to,
    // and there `scrolled` still gives it a bar.
    egui::Popup::context_menu(response)
        .align(egui::RectAlign {
            parent: egui::Align2::LEFT_CENTER,
            child: egui::Align2::LEFT_CENTER,
        })
        .align_alternatives(&[])
        .show(|ui| {
            scrolled(state, ui, |ui| {
                entries(state, ui, state.menus.get(id), &target, actions);
            });
        });
}

/// A menu no taller than the window it is in.
///
/// A menu is as long as it has entries — nothing here shortens one that fits,
/// and by default nothing shortens one at all until it runs out of window.
/// `menu_max_height` is a ceiling for anyone who wants one, and `0` — the
/// default — means the only ceiling is the window: the scroll area shrinks to
/// its content, so the bar appears solely when the entries genuinely do not
/// fit. Without any cap the entries past the edge are drawn where no pointer
/// can reach them, which is a menu that lies about what it offers.
pub fn scrolled(state: &AppState, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    // The window, less what the menu's own frame is about to add around the
    // rows: margin at both ends and the hairline round it. Measure the rows
    // against the window itself and the frame pushes the last of them past the
    // bottom edge, where the scroll area has already decided nothing needs
    // scrolling — the entries would simply not be there.
    let frame = ui.style().spacing.menu_margin.sum().y + 8.0;
    let window = ui.ctx().viewport_rect().height() - frame;
    let cap = state.theme.metrics.menu_max_height;
    let room = if cap > 0.0 { window.min(cap) } else { window }.max(64.0);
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
