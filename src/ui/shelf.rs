//! The shelf: one row under the tab bar, about the tab under it.
//!
//! What it is and why it exists is [`crate::state::shelf`]; this is the row of
//! pixels. It is a band of chrome the width of the window — the sentence on the
//! left, the buttons on the right — laid out with the status line's rhythm,
//! because it is the same kind of thing at the other end of the document: gaps
//! measured between the *texts*, one padding on everything that can be pressed.
//!
//! No line under it, for the reason the status line has none over it: a band of
//! chrome against the page is already an edge, and egui's separator would put a
//! second one a pixel away from it — two edges read as a seam.
//!
//! It draws nothing when the tab in front has no shelf, which is nearly always,
//! and it never asks the state for anything but that one lookup.

use crate::keymap::command::{Command, Target};
use crate::state::action::Action;
use crate::state::AppState;
use crate::state::tab::TabId;

/// The shelf of the tab in front, if it has one. `AppState`'s answer, because
/// the commands aimed at the shelf need the same one and there is only room for
/// one idea of which row is on screen.
pub fn of_active(state: &AppState) -> Option<TabId> {
    state.active_shelf()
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

    // The status line's arrangement, for the reason given there: the gap
    // belongs between the texts, so a button's own padding is subtracted from
    // it and two buttons stand as far apart as two words do.
    ui.spacing_mut().button_padding.x = pad;
    ui.spacing_mut().item_spacing.x = (metrics.shelf_gap - pad * 2.0).max(0.0);

    // The buttons first, though they are read last — the same two-step the
    // status line takes, and for the same reason. `Label::truncate` crops to
    // the width of the `Ui` it is in, and in a plain row that runs to the far
    // edge of the band: a sentence measured against every pixel the buttons
    // have not been drawn on *yet* is a sentence that crops to the whole shelf
    // and is painted straight over them. The buttons go down first, and the
    // message gets what survives that, as an explicit rectangle.
    //
    // Which way round it has to be is decided by what the row is *for*: the
    // sentence says what has happened, the buttons are what can be done about
    // it, so a shelf too narrow for both keeps the buttons.
    let room = ui.available_rect_before_wrap();
    let right = ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(room)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        |ui| {
            let mut actions = Vec::new();
            // Dismissing is at the very end, where the close button of
            // everything else in this editor already is, and it is the one
            // control drawn as an icon rather than a caption — it is about the
            // row, not about the tab.
            let close = ui.add(
                egui::Button::new(
                    egui::RichText::new(super::icon::CLOSE).size(size).color(theme.text_dim),
                )
                .frame(false),
            );
            super::tooltip::on(state, &close, "put this away");
            if close.clicked() {
                press(state, &Command::DismissShelf, &mut actions);
            }

            // Then the shelf's own, walked backwards so that reading the row
            // left to right is reading the shelf's order — the one you are
            // most likely to want first.
            for button in shelf.buttons.iter().rev() {
                let response = ui.add(
                    egui::Button::new(
                        egui::RichText::new(&button.caption).size(size).color(theme.text),
                    )
                    // A button that says which of several answers is in force
                    // is drawn as the one in force — the match modes. egui
                    // paints a selected button in the accent, which is what
                    // every other "this is the one" in the editor is drawn in.
                    .selected(button.on),
                );
                if let Some(hint) = &button.hint {
                    super::tooltip::on(state, &response, hint.clone());
                }
                if response.clicked() {
                    press(state, &button.command, &mut actions);
                }
            }
            actions
        },
    );
    actions.extend(right.inner);

    // And the sentence in what is left. Cropped rather than wrapped: the shelf
    // is one row high, and a message that decided otherwise would shove the
    // document down the window. When the buttons have taken the whole band
    // there is no room for it at all, and it is left out rather than drawn over
    // the things it is telling you about.
    let left = egui::Rect::from_min_max(
        room.min,
        egui::pos2(right.response.rect.left() - metrics.shelf_gap, room.max.y),
    );
    if left.width() > 0.0 {
        let inner = ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(left)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                let mut actions = Vec::new();
                // The field first, where the eye lands and where the caret is
                // going: what is typed is the question, and the sentence after
                // it is what came back.
                if let Some(field) = &shelf.field {
                    // The widget edits a scratch copy and the shelf keeps the
                    // answer, exactly as every other field in the editor does:
                    // state is changed by an action or it is not changed.
                    let mut text = field.text.clone();
                    let width = metrics.shelf_field_width.min(ui.available_width());
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .desired_width(width)
                            .font(egui::FontId::proportional(size))
                            .hint_text(
                                egui::RichText::new(&field.hint).size(size).color(theme.text_dim),
                            ),
                    );
                    if text != field.text {
                        actions.push(Action::SetShelfQuery { view, text });
                    }
                    // The keyboard, on the frame the row goes up and not
                    // after: a shelf that grabbed it whenever it was drawn
                    // would take back every click that landed in the document
                    // under it.
                    if field.grab {
                        if !edit.has_focus() {
                            edit.request_focus();
                        }
                        actions.push(Action::ShelfFieldFocused { view });
                    }
                    // Enter is the search, and the caret stays where it is —
                    // egui takes the focus off a single-line field when Enter
                    // is pressed in it, and a field you have to click back
                    // into to try again is a field that answered once.
                    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        edit.request_focus();
                        press(state, &Command::RunShelf, &mut actions);
                    }
                }
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&shelf.message).size(size).color(match shelf.busy {
                            // Running says so by colour as well as by words:
                            // the row is glanced at, not read, while something
                            // is happening.
                            true => theme.accent,
                            false => theme.text,
                        }),
                    )
                    // A truncated `Label` puts the full text on hover itself,
                    // and only when it was actually cropped — so nothing of
                    // ours on top of it.
                    .truncate(),
                );
                actions
            },
        );
        actions.extend(inner.inner);
    }

    actions
}

/// What pressing one of these means: the command resolved against the state,
/// exactly as a chord or the palette resolves it.
///
/// Through the command and never around it — that is the rule the whole row is
/// built on, and the close button is not an exception to it.
fn press(state: &AppState, command: &Command, actions: &mut Vec<Action>) {
    if let Some(action) = command.to_action_for(state, &Target::None) {
        actions.push(action);
    }
}
