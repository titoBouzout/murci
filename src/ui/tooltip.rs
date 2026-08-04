//! The one tooltip in the program.
//!
//! It started as the box beside a diagnostic squiggle, which is the only place
//! in the editor that had a tooltip worth the name — themed, capped, readable.
//! Everything else reached for `Response::on_hover_text` and got egui's, which
//! is a different width, a different colour and a different size. So the
//! squiggle's box moved here and the others call it: a tooltip looks the same
//! wherever it appears, and changing how one looks changes all of them.
//!
//! Nothing here costs anything on a frame where the pointer is not resting on
//! something — egui only calls the closure while a tooltip is actually up.

use crate::state::AppState;

/// How wide a tooltip may get before it wraps. Wide enough for a sentence of a
/// compiler's prose, narrow enough that the eye finds the next line.
pub const MAX_WIDTH: f32 = 520.0;

/// Attach a tooltip to something that was allocated: hovering the response
/// shows it, beside the pointer.
pub fn on(state: &AppState, response: &egui::Response, text: impl AsRef<str>) {
    let text = text.as_ref();
    if text.is_empty() {
        return;
    }
    let color = state.theme.text;
    let text = text.to_string();
    response.clone().on_hover_ui(move |ui| body(ui, color, &text));
}

/// The same box, for something the caller painted rather than allocated: the
/// tab strip and the editor draw through a painter and decide for themselves
/// what the pointer is on, so they say *when* rather than *where*.
pub fn show(state: &AppState, response: &egui::Response, text: impl AsRef<str>) {
    let text = text.as_ref();
    if text.is_empty() {
        return;
    }
    let color = state.theme.text;
    let text = text.to_string();
    response.clone().show_tooltip_ui(move |ui| body(ui, color, &text));
}

/// What is inside either of them. The frame around it is the scheme's — set
/// once in [`crate::ui::theme::Theme::apply`], so it is the editor's colours
/// and the editor's corner radius rather than egui's defaults.
fn body(ui: &mut egui::Ui, color: egui::Color32, text: &str) {
    ui.set_max_width(MAX_WIDTH);
    ui.label(egui::RichText::new(text).size(11.5).color(color));
}
