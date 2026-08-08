//! The one icon button in the chrome.
//!
//! Every strip of icons in the shell used to build its own: the tab bar
//! painted glyphs into rects it had measured, the sidebar reached for
//! `selectable_label` for one, `menu_button` for the next and `small_button`
//! for the one after that. Three widgets means three sizes, three paddings and
//! three ideas of where the middle of a glyph is, in a row eight points long
//! where the whole point is that they look like a set.
//!
//! So there is one: a square of `icon_button` points with a glyph of
//! `icon_size` in the middle of it, a wash behind it while the pointer is
//! there or while it is the one in force, and the shared tooltip. Both strips
//! call it, and `theme.json` moves all of them at once.

use egui::{Align2, FontId, Rect, Sense, Vec2};

use crate::state::AppState;

/// One icon button, allocated where the layout is. For a strip built out of a
/// `ui.horizontal` — the sidebar's.
pub fn icon(
    state: &AppState,
    ui: &mut egui::Ui,
    glyph: &str,
    hint: &str,
    selected: bool,
) -> egui::Response {
    let side = state.theme().metrics.icon_button;
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    paint(state, ui, rect, glyph, selected, response.hovered());
    super::tooltip::on(state, &response, hint);
    response
}

/// The same button in a rect the caller measured. For a strip that lays itself
/// out — the tab bar's.
pub fn icon_at(
    state: &AppState,
    ui: &egui::Ui,
    rect: Rect,
    id: egui::Id,
    glyph: &str,
    hint: &str,
) -> egui::Response {
    let side = state.theme().metrics.icon_button;
    let square = Rect::from_center_size(rect.center(), Vec2::splat(side.min(rect.height())));
    let response = ui.interact(rect, id, Sense::click());
    paint(state, ui, square, glyph, false, response.hovered());
    super::tooltip::on(state, &response, hint);
    response
}

/// The glyph and whatever is behind it. Drawn through the ui's own painter, so
/// a button inside a clipped strip is clipped with it.
fn paint(
    state: &AppState,
    ui: &egui::Ui,
    rect: Rect,
    glyph: &str,
    selected: bool,
    hovered: bool,
) {
    let theme = state.theme();
    let metrics = &theme.metrics;
    if selected || hovered {
        ui.painter().rect_filled(
            rect,
            crate::user::theme::rounding(metrics.row_rounding),
            if selected { theme.chrome_active } else { theme.chrome_active.gamma_multiply(0.7) },
        );
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(metrics.icon_size),
        if selected { theme.text } else { theme.text_dim },
    );
}

/// An icon button that opens a menu. The same square as the ones beside it —
/// `menu_button` would have drawn egui's, which is a different size and a
/// different padding, and the whole point of this file is that a row of icons
/// is a row of one thing.
pub fn icon_menu<R>(
    state: &AppState,
    ui: &mut egui::Ui,
    glyph: &str,
    hint: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) {
    let side = state.theme().metrics.icon_button;
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    paint(state, ui, rect, glyph, open, response.hovered());
    super::tooltip::on(state, &response, hint);
    egui::Popup::menu(&response).show(add);
}

/// The menu button in a rect the caller measured — `icon_at` is to `icon` what
/// this is to `icon_menu`, for the tab bar, which lays its own corner out.
pub fn icon_menu_at<R>(
    state: &AppState,
    ui: &egui::Ui,
    rect: Rect,
    id: egui::Id,
    glyph: &str,
    hint: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) {
    let side = state.theme().metrics.icon_button;
    let square = Rect::from_center_size(rect.center(), Vec2::splat(side.min(rect.height())));
    let response = ui.interact(rect, id, Sense::click());
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    paint(state, ui, square, glyph, open, response.hovered());
    super::tooltip::on(state, &response, hint);
    egui::Popup::menu(&response).show(add);
}
