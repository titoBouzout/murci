//! The shelf: one row under the tab bar, about the tab under it.
//!
//! What it is and why it exists is [`crate::state::shelf`]; this is the row of
//! pixels. It is a band of chrome the width of the window — the sentence on the
//! left, the buttons on the right — laid out with the
//! status line's rhythm, because it is the same kind of thing at the other end
//! of the document: gaps measured between the *texts*, one padding on
//! everything that can be pressed.
//!
//! No line under it, for the reason the status line has none over it: a band of
//! chrome against the page is already an edge, and egui's separator would put a
//! second one a pixel away from it — two edges read as a seam.
//!
//! It draws nothing when the tab in front has no shelf, which is nearly always,
//! and it never asks the state for anything but that one lookup.

use crate::keymap::command::Target;
use crate::state::action::Action;
use crate::state::AppState;
use crate::state::tab::TabId;

/// The shelf of the tab in front, if it has one.
pub fn of_active(state: &AppState) -> Option<TabId> {
    let view = state
        .win()
        .active_tab
        .and_then(|i| state.win().tabs.get(i))
        .map(|tab| tab.id)?;
    state.shelves.contains_key(&view).then_some(view)
}

pub fn ui(state: &AppState, ui: &mut egui::Ui, view: TabId) -> Vec<Action> {
    let Some(shelf) = state.shelves.get(&view) else {
        return Vec::new();
    };
    let mut actions = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let size = state.ui_font_size();
    let pad = metrics.shelf_item_padding;

    ui.horizontal_centered(|ui| {
        // The status line's arrangement, for the reason given there: the gap
        // belongs between the texts, so a button's own padding is subtracted
        // from it and two buttons stand as far apart as two words do.
        ui.spacing_mut().button_padding.x = pad;
        ui.spacing_mut().item_spacing.x = (metrics.shelf_gap - pad * 2.0).max(0.0);

        // What this is about, first and in the reading direction. It is a
        // sentence, so it is cropped rather than allowed to push the buttons
        // off the end of a narrow window — the buttons are the part you cannot
        // do without.
        ui.label(
            egui::RichText::new(&shelf.message)
                .size(size)
                .color(match shelf.busy {
                    // Running says so by colour as well as by words: the row
                    // is glanced at, not read, while something is happening.
                    true => theme.accent,
                    false => theme.text,
                }),
        );

        // The buttons at the other end. Drawn from the right, and the list
        // walked backwards, so reading the row left to right is reading the
        // shelf's own order — the one you are most likely to want first.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Dismissing is always available and is never the first thing
            // reached for: it is the one control that is an icon rather than a
            // caption, at the very end, where the close button of everything
            // else in this editor already is.
            let close = ui.add(
                egui::Button::new(
                    egui::RichText::new(super::icon::CLOSE).size(size).color(theme.text_dim),
                )
                .frame(false),
            );
            super::tooltip::on(state, &close, "put this away");
            if close.clicked() {
                actions.push(Action::DismissShelf { view });
            }

            for button in shelf.buttons.iter().rev() {
                let response = ui.add(egui::Button::new(
                    egui::RichText::new(&button.caption).size(size).color(theme.text),
                ));
                if let Some(hint) = &button.hint {
                    super::tooltip::on(state, &response, hint.clone());
                }
                if response.clicked() {
                    // Through the command, not around it: the button says
                    // which command, and the command works out what it means
                    // here — the same resolution a chord or the palette gets.
                    if let Some(action) = button.command.to_action_for(state, &Target::None) {
                        actions.push(action);
                    }
                }
            }
        });
    });

    actions
}
