//! The one tooltip in the program.
//!
//! It started as the box beside a diagnostic squiggle, which is the only place
//! in the editor that had a tooltip worth the name — themed, capped, readable.
//! Everything else reached for `Response::on_hover_text` and got egui's, which
//! is a different width, a different colour and a different size. So the
//! squiggle's box moved here and the others call it: a tooltip looks the same
//! wherever it appears, and changing how one looks changes all of them.
//!
//! Three rules hold for every one of them:
//!
//! - **Centred on what it explains.** Never beside the pointer, which puts the
//!   same tooltip in a different place depending on where in a tab you happened
//!   to stop. It is centred under the box that raised it, and flips above only
//!   when there is no room below.
//! - **Selectable.** A tooltip is often the *whole* of a name that did not
//!   fit — the point of showing it is sometimes to copy it.
//! - **Which is why it does not vanish the moment the pointer leaves.** The
//!   text inside is an interactive widget, so egui keeps the tooltip up while
//!   the pointer is over it or on its way to it, and there is time to reach it.
//!
//! Nothing here costs anything on a frame where the pointer is not resting on
//! something — egui only calls the closure while a tooltip is actually up.

use crate::state::AppState;

/// How wide a tooltip may get before it wraps. Wide enough for a sentence of a
/// compiler's prose, narrow enough that the eye finds the next line.
pub const MAX_WIDTH: f32 = 520.0;

/// Attach a tooltip to something that was allocated: hovering the response
/// shows it, centred under it.
pub fn on(state: &AppState, response: &egui::Response, text: impl AsRef<str>) {
    let text = text.as_ref();
    if text.is_empty() {
        return;
    }
    raise(state, egui::Tooltip::for_enabled(response), text.to_string());
}

/// The same box, for something the caller painted rather than allocated: the
/// editor draws through a painter and decides for itself what the pointer is
/// on, so it says *when* and *around what* rather than only where.
pub fn show(state: &AppState, response: &egui::Response, around: egui::Rect, text: impl AsRef<str>) {
    let text = text.as_ref();
    if text.is_empty() {
        return;
    }
    let tip = egui::Tooltip::always_open(
        response.ctx.clone(),
        response.layer_id,
        response.id,
        around,
    );
    raise(state, tip, text.to_string());
}

/// Where a tooltip is put and what it is drawn in — the half that is the same
/// for both entry points.
fn raise(state: &AppState, mut tip: egui::Tooltip<'_>, text: String) {
    let theme = &state.theme;
    let metrics = &theme.metrics;
    let frame = egui::Frame::NONE
        .fill(theme.tooltip)
        .stroke(egui::Stroke::new(metrics.border, theme.border))
        .corner_radius(crate::user::theme::rounding(metrics.popup_rounding))
        .inner_margin(metrics.tooltip_padding.margin())
        .shadow(egui::epaint::Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: egui::Color32::from_black_alpha(72),
        });
    // Centred below, and — through `align`'s own symmetries — centred above
    // when there is no room below. Never at the pointer.
    tip.popup = tip
        .popup
        .align(egui::RectAlign::BOTTOM)
        .gap(metrics.tooltip_gap)
        .frame(frame);
    let color = theme.text;
    tip.show(|ui| body(ui, color, &text));
}

/// What is inside one.
fn body(ui: &mut egui::Ui, color: egui::Color32, text: &str) {
    ui.set_max_width(MAX_WIDTH);
    // egui turns selection off inside tooltips, on the grounds that a tooltip
    // you can interact with is a tooltip that sticks around. Both halves of
    // that are what we want: the text can be selected and copied, and it is
    // the selectable label being interactive that makes egui keep the box up
    // long enough for the pointer to arrive.
    ui.style_mut().interaction.selectable_labels = true;
    ui.add(egui::Label::new(egui::RichText::new(text).size(11.5).color(color)).selectable(true));
}
