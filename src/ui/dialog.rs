//! The modal: one question, its answers in a row, and nothing else reachable
//! until one of them is pressed.
//!
//! `egui::Modal` dims the window behind it and swallows the clicks that land
//! there; the keyboard is taken care of in `ui::render`, which stops
//! dispatching chords and stops handing the editor the keyboard while a dialog
//! is up. Between them, "modal" means what it says.
//!
//! The keyboard is not left pointing at nothing: a button takes the focus as
//! the dialog goes up — the safe answer, never the one that cannot be taken
//! back — so Enter means something from the first frame, and what it means is
//! on the screen rather than in the manual.
//!
//! Cost is the question: a title, a message and a handful of buttons.

use egui::{Key, Modifiers};

use crate::state::AppState;
use crate::state::action::Action;

pub fn ui(state: &AppState, ui: &egui::Ui) -> Vec<Action> {
    let Some(dialog) = state.win().dialog.as_ref() else {
        return Vec::new();
    };
    let mut actions = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;

    // Escape is the dialog's own, whatever has the keyboard inside it, and is
    // consumed so it cannot also reach what the dialog covers.
    //
    // Enter is deliberately *not* taken here: it belongs to the button that has
    // the focus, and egui turns Enter on a focused button into a click on it.
    // Taking it first would mean the ring said one thing and the key did
    // another as soon as the user pressed Tab.
    if ui.ctx().input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        actions.push(Action::AnswerDialog(dialog.cancel));
    }

    egui::Modal::new(egui::Id::new(("dialog", state.win().id.0)))
        .frame(
            egui::Frame::NONE
                .fill(theme.chrome)
                .stroke(egui::Stroke::new(metrics.border, theme.border))
                .corner_radius(crate::user::theme::rounding(metrics.dialog_rounding))
                .inner_margin(metrics.dialog_padding)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 6],
                    blur: 24,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(140),
                }),
        )
        .show(ui.ctx(), |ui| {
            ui.set_max_width(metrics.dialog_width);
            ui.label(
                egui::RichText::new(&dialog.title)
                    .strong()
                    .size(state.ui_font_size() + 1.0)
                    .color(theme.text),
            );
            ui.add_space(metrics.dialog_gap);
            ui.label(egui::RichText::new(&dialog.message).color(theme.text_dim));
            ui.add_space(metrics.dialog_gap * 2.0);

            // Every answer in one row, in the order the question asks them.
            //
            // The one Enter presses is the one that has the keyboard, so that
            // is the one drawn lit and ringed — the answer is read off the
            // screen instead of remembered, and it moves with Tab. egui lights
            // a focused button for us (`widgets.active`); the ring is ours,
            // because "which button" has to be obvious at a glance rather than
            // findable on inspection.
            let mut focused = false;
            let mut fallback = None;
            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    for (index, button) in dialog.buttons.iter().enumerate().rev() {
                        let response = ui.add(
                            egui::Button::new(egui::RichText::new(&button.caption))
                                .min_size(egui::vec2(metrics.dialog_button_width, 0.0)),
                        );
                        if index == dialog.default {
                            fallback = Some(response.id);
                        }
                        if response.has_focus() {
                            focused = true;
                            let ring = metrics.dialog_focus_ring;
                            ui.painter().rect_stroke(
                                response.rect.expand(ring * 0.5),
                                ui.visuals().widgets.active.corner_radius,
                                egui::Stroke::new(ring, theme.accent),
                                egui::StrokeKind::Inside,
                            );
                        }
                        if response.clicked() {
                            actions.push(Action::AnswerDialog(index));
                        }
                    }
                },
            );

            // Nothing has the keyboard on the frame a dialog goes up, so the
            // safe answer takes it: otherwise Enter would do nothing at all
            // until the user pressed Tab, and no button would look like the one
            // it meant. Asked for once — after this the focus is the user's,
            // and Tab moves it where they like.
            if !focused && let Some(id) = fallback {
                ui.ctx().memory_mut(|m| m.request_focus(id));
                // The ring is painted from the focus, which only exists from
                // the next frame: without this it would appear on whatever
                // repaint happened to come next.
                ui.ctx().request_repaint();
            }
        });

    actions
}
