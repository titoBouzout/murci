//! The colour wheel, over the value it is editing.
//!
//! Not a [`crate::state::popup::Popup`], for the reason
//! [`crate::ui::report`] is not one either: a popup is a *view* — a rope,
//! carets, the editor widget — and this is a wheel and two sliders. Nothing
//! here takes the keyboard; the caret stays where it was, and Escape
//! (`close_popup`, which answers the picker first) puts it away.
//!
//! What is dragged is written straight into the document, in the notation that
//! was there — so the colour is seen in its place, next to the ones around it,
//! which is the only way to choose one. The whole drag is one undo
//! ([`crate::state::document::Grouping::Picking`]).

use egui::Pos2;

use crate::state::action::Action;
use crate::state::popup::ColorPick;
use crate::state::AppState;

/// How far above the pointer the box sits when the pointer opened it, in
/// points. Clear of the cursor, so the wheel does not open with the hand
/// already on it and the value it is about is not covered by its own picker.
const AIM_GAP: f32 = 14.0;

/// What the wheel comes to, near enough to decide whether it fits below the
/// value or has to go above it. egui lays the picker out at its own size and
/// the real height is not known until it has; this is only ever used to choose
/// a side, and the box is constrained to the screen either way.
const GUESS_H: f32 = 260.0;

pub fn show(state: &AppState, ui: &egui::Ui, pick: &ColorPick, anchor: Pos2) -> Vec<Action> {
    let mut actions: Vec<Action> = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let screen = ui.ctx().content_rect();
    let width = metrics.report_width.min(screen.width() - 8.0);

    // Under the value, or above it when there is more room up there — the same
    // flip a popup does. A pointer-opened one is placed around the pointer
    // instead, which is where the hand already is.
    let mut pos = match pick.pointer {
        Some((x, y)) => Pos2::new(x - width * 0.5, y + AIM_GAP),
        None => anchor,
    };
    if screen.bottom() - pos.y < GUESS_H && pos.y - screen.top() > screen.bottom() - pos.y {
        let over = match pick.pointer {
            Some((_, y)) => y - AIM_GAP,
            None => anchor.y - state.ui_font_size(),
        };
        pos.y = (over - GUESS_H).max(screen.top());
    }
    pos.x = pos
        .x
        .min(screen.right() - width - 4.0)
        .max(screen.left() + 4.0);

    // What the picker is being asked about, and what it hands back. egui's
    // wheel wants somewhere to write to; the answer is an `Action` like every
    // other thing the interface can do, so the buffer is a local and the
    // change is reported rather than applied here.
    let [r, g, b, a] = pick.rgba;
    let mut color = egui::Color32::from_rgba_unmultiplied(r, g, b, a);

    let response = egui::Area::new(egui::Id::new(("picker", pick.view)))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .constrain_to(screen)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(theme.chrome)
                .stroke(egui::Stroke::new(metrics.border, theme.border))
                .corner_radius(crate::user::theme::rounding(metrics.popup_rounding))
                .inner_margin(metrics.report_padding)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 2],
                    blur: 12,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(96),
                })
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().slider_width = width;
                    // Alpha is offered because CSS has it in every notation
                    // here, and a value that had none simply grows one the
                    // moment it stops being opaque — `rgb(…)` becomes
                    // `rgba(…)`, `#abc` becomes `#aabbccdd`.
                    let changed = egui::widgets::color_picker::color_picker_color32(
                        ui,
                        &mut color,
                        egui::widgets::color_picker::Alpha::OnlyBlend,
                    );
                    if changed {
                        actions.push(Action::ColorPicked {
                            rgba: color.to_srgba_unmultiplied(),
                        });
                    }
                    // What is in the document, spelled out: the wheel says
                    // which colour, and this says what the file now reads —
                    // which is the half a wheel cannot show, since the same
                    // colour is `#f80`, `rgb(255 136 0)` or `orange` depending
                    // on what was written there.
                    let text = crate::syntax::color::format(pick.rgba, pick.notation);
                    if let Some(text) = text {
                        ui.add_space(metrics.report_gap);
                        ui.label(
                            egui::RichText::new(text)
                                .monospace()
                                .size(state.ui_font_size())
                                .color(theme.text_dim),
                        );
                    }
                });
        })
        .response;

    // A click anywhere else is the user going back to what they were doing.
    // Not a press *inside* it — the wheel is in there — and not the click that
    // opened it, which egui reports on the frame the area first exists.
    let clicked_out = ui.ctx().input(|i| i.pointer.any_pressed())
        && !response.rect.contains(
            ui.ctx()
                .pointer_interact_pos()
                .unwrap_or(Pos2::new(f32::MIN, f32::MIN)),
        );
    if clicked_out {
        actions.push(Action::ClosePicker);
    }
    actions
}
