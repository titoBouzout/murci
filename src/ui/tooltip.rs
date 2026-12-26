//! The one tooltip in the program.
//!
//! It started as the box beside a diagnostic squiggle, which was the only
//! place in the editor that had a tooltip worth the name — themed, capped,
//! readable. Everything else reached for `Response::on_hover_text` and got
//! egui's, which is a different width, a different colour and a different
//! size. So the squiggle's box moved here and the others call it: a tooltip
//! looks the same wherever it appears, and changing how one looks changes all
//! of them.
//!
//! The squiggle itself has since stopped using it. A complaint is something
//! said about the text, and the text answers in a popup — which scrolls,
//! selects, and holds the server's answer above it; a tooltip is for a *label*
//! that did not fit, which is what every caller left here is.
//!
//! Three rules hold for every one of them:
//!
//! - **Centred on what it explains.** Beside a menu's row, under anything else. Never beside the pointer, which puts the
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
    if text.is_empty() || super::words::menu_is_open(&response.ctx) {
        return;
    }
    let tip = match response.enabled() {
        true => egui::Tooltip::for_enabled(response),
        false => egui::Tooltip::for_disabled(response),
    };
    // egui turns to the side that fits, but where the box is too wide to be
    // centred at the window's edge none does, and it would be over its words.
    let id = egui::Tooltip::next_tooltip_id(&response.ctx, response.id);
    let height = egui::AreaState::load(&response.ctx, id).and_then(|area| area.size).map_or(0.0, |size| size.y);
    let window = response.ctx.content_rect();
    let below = window.bottom() - response.rect.bottom() - state.theme().metrics.tooltip_gap;
    let above = response.rect.top() - window.top();
    let side = match below < height && above > below {
        true => egui::RectAlign::TOP,
        false => egui::RectAlign::BOTTOM,
    };
    raise(state, tip, side, text.to_string());
}

/// The same for a row of a menu, beside it: under it is the next row.
pub fn beside(state: &AppState, row: &egui::Response, text: String) {
    raise(state, egui::Tooltip::for_enabled(row), egui::RectAlign::RIGHT, text);
}

/// Where a tooltip is put and what it is drawn in — the half that is the same
/// for both entry points.
fn raise(state: &AppState, mut tip: egui::Tooltip<'_>, side: egui::RectAlign, text: String) {
    let theme = state.theme();
    let metrics = &theme.metrics;
    let frame = egui::Frame::NONE
        .fill(theme.tooltip)
        .stroke(egui::Stroke::new(metrics.border, theme.border))
        .corner_radius(metrics.rounding(metrics.popup_rounding))
        .inner_margin(metrics.tooltip_padding.margin())
        .shadow(crate::ui::shadow(metrics));
    // Centred on that side, and — through `align`'s own symmetries — on the
    // opposite one when there is no room. Never at the pointer.
    tip.popup = tip
        .popup
        .align(side)
        .gap(metrics.tooltip_gap)
        .frame(frame);
    let color = theme.text;
    let size = state.ui_font_size();
    tip.show(|ui| body(ui, color, size, &text));
}

/// What is inside one.
fn body(ui: &mut egui::Ui, color: egui::Color32, size: f32, text: &str) {
    ui.set_max_width(MAX_WIDTH);
    // Its words sense the pointer, which is what makes egui keep the box up
    // long enough for it to arrive.
    super::words::label(ui, egui::RichText::new(text).size(size).color(color));
}
