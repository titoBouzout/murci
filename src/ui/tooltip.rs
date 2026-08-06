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

use crate::state::action::Action;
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

/// A tooltip's text is very often the *whole* of a name that did not fit — a
/// path, a message, a command about to be run — so the reason it is up at all
/// is sometimes to take a copy of it. Selecting and dragging works, and for the
/// common case where the whole of it is wanted, a right-click takes the lot.
///
/// Which needs somewhere to put the request. A tooltip is raised from nine
/// places, most of them widgets that hand back a `Response` and have nowhere to
/// return an `Action` from — threading one out of all of them would be nine
/// changed signatures for one gesture. So the gesture leaves its text here, in
/// egui's own per-frame store, and [`taken`] turns it into the `Action` it is at
/// the end of the render pass, where actions are collected anyway. Nothing is
/// mutated on the way: this is a widget saying what happened, exactly like
/// returning it would have been.
const PENDING: &str = "tooltip_copy";

/// The copy a right-click asked for this frame, as the action it means. Called
/// once, by [`super::render`].
pub fn taken(ctx: &egui::Context) -> Option<Action> {
    let id = egui::Id::new(PENDING);
    ctx.data_mut(|d| d.remove_temp::<String>(id))
        .map(Action::CopyText)
}

/// Where a tooltip is put and what it is drawn in — the half that is the same
/// for both entry points.
fn raise(state: &AppState, mut tip: egui::Tooltip<'_>, text: String) {
    let theme = state.theme();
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
    let size = state.ui_font_size();
    tip.show(|ui| body(ui, color, size, &text));
}

/// What is inside one.
fn body(ui: &mut egui::Ui, color: egui::Color32, size: f32, text: &str) {
    ui.set_max_width(MAX_WIDTH);
    // egui turns selection off inside tooltips, on the grounds that a tooltip
    // you can interact with is a tooltip that sticks around. Both halves of
    // that are what we want: the text can be selected and copied, and it is
    // the selectable label being interactive that makes egui keep the box up
    // long enough for the pointer to arrive.
    ui.style_mut().interaction.selectable_labels = true;
    let label = ui.add(
        egui::Label::new(egui::RichText::new(text).size(size).color(color))
            .selectable(true)
            // Click *and* drag: the drag is what selects part of the text, and
            // asking only for clicks would trade the finer gesture for the
            // coarser one.
            .sense(egui::Sense::click_and_drag()),
    );
    if label.secondary_clicked() {
        ui.ctx()
            .data_mut(|d| d.insert_temp(egui::Id::new(PENDING), text.to_string()));
    }
}
