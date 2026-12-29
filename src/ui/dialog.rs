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

use egui::{FocusDirection, Key, Modifiers};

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

    // Left and Right are the dialog's own too, and they are answered here
    // rather than left to egui. egui moves the focus by direction at the *end*
    // of the pass, picking the best-scoring widget from every rect it has seen
    // interested in focus — including the ones the dialog is covering, which
    // are still drawn behind it and so keep their entry in that cache. Left
    // could therefore land on a row in the sidebar or in the text instead of
    // the button beside it; the next frame that widget is behind the modal, so
    // it surrenders the focus, nothing in the dialog has it, and the safe
    // answer takes it back below. From the user's side the ring simply jumps
    // back to where it started, and only when the layout happens to put
    // something closer to the left of the button than the button's neighbour —
    // which is why it came and went.
    let step = ui.ctx().input_mut(|i| {
        i32::from(i.consume_key(Modifiers::NONE, Key::ArrowRight))
            - i32::from(i.consume_key(Modifiers::NONE, Key::ArrowLeft))
    });

    egui::Modal::new(egui::Id::unique(("dialog", state.win().id.0)))
        .frame(
            egui::Frame::NONE
                .fill(theme.chrome)
                .stroke(egui::Stroke::new(metrics.border, theme.border))
                .corner_radius(metrics.rounding(metrics.dialog_rounding))
                .inner_margin(metrics.dialog_padding)
                .shadow(crate::ui::shadow(metrics)),
        )
        .show(ui.ctx(), |ui| {
            ui.set_max_width(metrics.dialog_width);
            crate::ui::words::label(ui, 
                egui::RichText::new(&dialog.title)
                    .strong()
                    .size(state.ui_font_size() + 1.0)
                    .color(theme.text),
            );
            ui.add_space(metrics.dialog_gap);
            // A server may say any amount: the buttons stay in the window.
            let tallest = ui.ctx().content_rect().height() * 0.4;
            egui::ScrollArea::vertical().id_salt("message").max_height(tallest).min_scrolled_height(tallest).show(ui, |ui| {
                crate::ui::words::label(ui, egui::RichText::new(&dialog.message).color(theme.text_dim));
            });

            // The paths the question is about: one label each, so they are a
            // list to read down rather than a paragraph to pick apart. A size
            // up from the message and in the colour of ordinary text, because
            // they are the part being pointed at — the message explains, these
            // are what is about to happen to.
            //
            // Capped and scrolled: a paste over two hundred files is a real
            // answer to give, and a modal taller than the screen has its
            // buttons off the bottom of it — which is a question that cannot be
            // answered at all. Bounded by the room the theme gives the list,
            // never by how many paths there are.
            if !dialog.paths.is_empty() {
                ui.add_space(metrics.dialog_gap);
                egui::ScrollArea::vertical()
                    .max_height(metrics.dialog_paths_height)
                    // The room offered is the last dialog's, which may have been shorter.
                    .min_scrolled_height(metrics.dialog_paths_height)
                    .show(ui, |ui| {
                        for path in &dialog.paths {
                            crate::ui::words::label(ui, 
                                egui::RichText::new(path)
                                    .size(state.ui_font_size() + 1.0)
                                    .color(theme.text),
                            );
                        }
                    });
            }

            ui.add_space(metrics.dialog_gap * 2.0);

            // Every answer in one row, in the order the question asks them.
            //
            // The one Enter presses is the one that has the keyboard, so that
            // is the one drawn lit and ringed — the answer is read off the
            // screen instead of remembered, and it moves with Tab. egui lights
            // a focused button for us (`widgets.active`); the ring is ours,
            // because "which button" has to be obvious at a glance rather than
            // findable on inspection.
            let mut focused = None;
            let mut fallback = None;
            // The buttons in the order they are drawn: the row is laid out
            // right to left from the last of them, so index 0 is the leftmost
            // and Left is one index down.
            let mut ids = vec![egui::Id::NULL; dialog.buttons.len()];
            // As tall as a button and no more: a bare layout takes the height
            // the area remembers, which is the last dialog's.
            let button_h = (ui.text_style_height(&egui::TextStyle::Button) + ui.spacing().button_padding.y * 2.0)
                .max(ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), button_h),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    for (index, button) in dialog.buttons.iter().enumerate().rev() {
                        let response = ui.add(
                            egui::Button::new(egui::RichText::new(&button.caption))
                                .min_size(egui::vec2(metrics.dialog_button_width, 0.0)),
                        );
                        ids[index] = response.id;
                        if index == dialog.default {
                            fallback = Some(response.id);
                        }
                        if response.has_focus() {
                            focused = Some(index);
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
            let moved = focused.filter(|_| step != 0).map(|index| {
                ids[(index as i32 + step).clamp(0, ids.len() as i32 - 1) as usize]
            });

            if let Some(id) = moved.or(fallback.filter(|_| focused.is_none())) {
                ui.ctx().memory_mut(|m| m.request_focus(id));
                // The ring is painted from the focus, which only exists from
                // the next frame: without this it would appear on whatever
                // repaint happened to come next.
                ui.ctx().request_repaint();
            }

            // Whatever the arrows were, they end here: egui resolves a
            // direction against every widget it knows, and the dialog is the
            // only thing the keyboard may reach while it is up.
            ui.ctx().memory_mut(|m| m.move_focus(FocusDirection::None));
        });

    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::dialog::{Button, Dialog};

    /// Two dialogs follow each other with the window still showing the first.
    #[test]
    fn a_dialog_is_as_tall_as_its_own_content() {
        let long = "a line of the question\n".repeat(12);
        let paths = |count: usize| (0..count).map(|n| format!("/a/file/{n}")).collect::<Vec<_>>();
        let dialog = |message: &str, count: usize| {
            let mut dialog = Dialog::confirm("Title", message, Button::cancel("Yes"));
            dialog.paths = paths(count);
            dialog
        };
        let after = |shown: Vec<Dialog>| {
            let ctx = egui::Context::default();
            let mut state = AppState::default();
            let (w, _rx) = crate::workers::Workers::new();
            let mut asked = false;
            let id = egui::Id::unique(("dialog", state.win().id.0));
            for dialog in shown {
                // Queued behind the one up, which is then answered.
                state.ask(dialog);
                if asked {
                    state.apply(Action::AnswerDialog(1), &w);
                }
                asked = true;
                for _ in 0..4 {
                    let raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))),
                        ..Default::default()
                    };
                    crate::testing::frame(&ctx, raw, |ui| {
                        super::ui(&state, ui);
                    });
                }
            }
            ctx.memory(|m| m.area_rect(id)).expect("the dialog").height()
        };
        let short = after(vec![dialog("Sure?", 0)]);
        let tall = after(vec![dialog(&long, 0)]);
        let listed = after(vec![dialog("Sure?", 200)]);
        assert!(tall > short + 50.0 && listed > short + 50.0, "{short} {tall} {listed}");
        assert_eq!(after(vec![dialog(&long, 0), dialog("Sure?", 0)]), short);
        // However much there is to say, what answers it is in the window.
        assert!(after(vec![dialog(&long.repeat(20), 200)]) < 700.0);
        assert_eq!(after(vec![dialog("Sure?", 0), dialog("Sure?", 200)]), listed);
    }
}
