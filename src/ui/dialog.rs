//! The modal: one question, its answers in a row, and nothing else reachable
//! until one of them is pressed.
//!
//! `egui::Modal` dims the window behind it and swallows the clicks that land
//! there; the keyboard is taken care of in `ui::render`, which stops
//! dispatching chords and stops handing the editor the keyboard while a dialog
//! is up. Between them, "modal" means what it says.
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

    // Keys first, and consumed, so Enter and Escape mean the dialog rather
    // than reaching whatever is underneath it.
    let (enter, escape) = ui.ctx().input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::Enter),
            i.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    if enter {
        actions.push(Action::AnswerDialog(dialog.default));
    } else if escape {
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
                    .size(state.settings().font_size + 1.0)
                    .color(theme.text),
            );
            ui.add_space(metrics.dialog_gap);
            ui.label(egui::RichText::new(&dialog.message).color(theme.text_dim));
            ui.add_space(metrics.dialog_gap * 2.0);

            // Every answer in one row, in the order the question asks them,
            // with the default pressed-looking so which one Enter means is
            // visible rather than remembered.
            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    for (index, button) in dialog.buttons.iter().enumerate().rev() {
                        let caption = egui::RichText::new(&button.caption);
                        let widget = if index == dialog.default {
                            egui::Button::new(caption.color(theme.text))
                                .fill(theme.accent.gamma_multiply(0.55))
                        } else {
                            egui::Button::new(caption)
                        };
                        if ui.add(widget.min_size(egui::vec2(metrics.dialog_button_width, 0.0)))
                            .clicked()
                        {
                            actions.push(Action::AnswerDialog(index));
                        }
                    }
                },
            );
        });

    actions
}
