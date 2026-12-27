//! The pieces every menu in the editor is built out of.
//!
//! There are five places that put a list of captions on screen — the
//! data-defined context menus, the status-bar menus, the folder list —
//! and each of them used to draw its own rows. Which meant each of them had its
//! own idea of what "this one is in force" looks like: a `✓` in one, a `•` in
//! the next, a blank space of a width nobody measured in front of the ones that
//! are neither. A menu is a menu wherever it is opened from, so the row, the
//! mark in front of it and the box around the lot are written once, here, and
//! everything else *uses* them.
//!
//! Two rules the whole file exists to keep:
//!
//! - **A caption is never wrapped.** egui lays a menu out top-down, and its
//!   default for a vertical layout is to wrap text at whatever width the popup
//!   happened to be sized to on the frame it opened. A path is the one caption
//!   long enough for that to bite, and a row of a menu broken across three lines
//!   is not a row any more. Extending instead makes the *menu* wider, which is
//!   what a menu with a long entry in it is supposed to do.
//! - **A switch looks like a switch.** The mark is the icon font's, like every
//!   other glyph in the chrome, so a checkbox is a checkbox and a radio button
//!   is a radio button rather than two pieces of punctuation that happen to be
//!   in the font the system chose.

use crate::state::AppState;

/// What goes in front of a caption.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// An entry that is only an entry: the caption, and nothing before it.
    None,
    /// A switch, and which way it is set. Its own state, independent of every
    /// other row.
    Check(bool),
    /// One of a set, and whether it is the one in force — picking it puts every
    /// other row in the set out.
    Radio(bool),
}

impl Mark {
    /// The glyph this mark is drawn with, and whether it is the "on" one. `None`
    /// for a row that is not a switch, which gets no glyph and no space kept for
    /// one: a menu of plain entries has nothing to line up with.
    fn glyph(self) -> Option<(&'static str, bool)> {
        use super::icon;
        match self {
            Mark::None => None,
            Mark::Check(true) => Some((icon::CHECK_BOX, true)),
            Mark::Check(false) => Some((icon::CHECK_BOX_BLANK, false)),
            Mark::Radio(true) => Some((icon::RADIO_ON, true)),
            Mark::Radio(false) => Some((icon::RADIO_OFF, false)),
        }
    }

    /// A switch built from what a command reports about itself: `None` when the
    /// command is not one.
    pub fn check(checked: Option<bool>) -> Mark {
        match checked {
            Some(on) => Mark::Check(on),
            None => Mark::None,
        }
    }
}

/// One row: the mark, then the caption, in a button the width of the two.
///
/// One button holding both rather than two widgets: an entry that is a switch
/// has to be the same shape and the same height as one that is not, and two
/// widgets in a row are a row with its own spacing.
/// `chord` is what runs the same thing from the keyboard, said when the pointer
/// rests on the row.
pub fn item(
    state: &AppState,
    ui: &mut egui::Ui,
    mark: Mark,
    caption: &str,
    chord: Option<crate::keymap::Shortcut>,
) -> egui::Response {
    item_if(state, ui, true, mark, caption, chord)
}

/// The same row, greyed and deaf where there is nothing for it to do now.
pub fn item_if(
    state: &AppState,
    ui: &mut egui::Ui,
    is_enabled: bool,
    mark: Mark,
    caption: &str,
    chord: Option<crate::keymap::Shortcut>,
) -> egui::Response {
    let mut atoms = egui::Atoms::new(label(ui, caption));
    if let Some((glyph, on)) = mark.glyph() {
        // The one in force is in the accent, the rest in the dim: a menu is
        // read by glancing down the left edge of it, and the answer has to be
        // findable there without reading a single caption.
        let color = if on { state.theme().accent } else { state.theme().text_dim };
        let font = egui::TextStyle::Button.resolve(ui.style());
        atoms.push_left(super::ink::atom(glyph, font, color));
    }
    let response = ui.add_enabled(is_enabled, egui::Button::new(atoms));
    if let Some(chord) = chord {
        super::tooltip::beside(state, &response, chord.text(ui.ctx()));
    }
    response
}

/// The same row, greyed: something the menu has to say rather than something to
/// pick. "No folders yet" is a sentence in the shape of an entry, not an entry
/// that happens to be unavailable.
pub fn note(ui: &mut egui::Ui, caption: &str) {
    let label = label(ui, caption);
    ui.add_enabled(false, egui::Button::new(label));
}

/// A caption that opens onto more captions.
pub fn submenu<R>(
    state: &AppState,
    ui: &mut egui::Ui,
    caption: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::Response {
    let label = label(ui, caption);
    ui.menu_button(label, |ui| {
        scrolled(state, ui, |ui| {
            add(ui);
        });
    })
    .response
}

/// The caption of a row, in the colour text is and on one line whatever the
/// surrounding style says about wrapping.
fn label(ui: &egui::Ui, caption: &str) -> egui::text::LayoutJob {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = ui.visuals().widgets.inactive.fg_stroke.color;
    egui::text::LayoutJob::simple_singleline(caption.to_owned(), font, text)
}

/// A menu no taller than the window it is in, and never wrapped.
///
/// A menu is as long as it has entries — nothing here shortens one that fits,
/// and by default nothing shortens one at all until it runs out of window.
/// `menu_max_height` is a ceiling for anyone who wants one, and `0` — the
/// default — means the only ceiling is the window: the scroll area shrinks to
/// its content, so the bar appears solely when the entries genuinely do not
/// fit. Without any cap the entries past the edge are drawn where no pointer
/// can reach them, which is a menu that lies about what it offers.
///
/// Width is the other way round: there is no cap at all. Every menu goes
/// through here, so this is the one place that has to say so — a vertical
/// layout wraps by default, and a folder's path is exactly the caption that
/// turns into three lines of a menu when it does.
pub fn scrolled(state: &AppState, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    scrolling(state, ui, false, add);
}

/// The same for one whose last rows are the ones to see first.
pub fn scrolled_to_end(state: &AppState, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    scrolling(state, ui, true, add);
}

fn scrolling(state: &AppState, ui: &mut egui::Ui, from_end: bool, add: impl FnOnce(&mut egui::Ui)) {
    // Inherited by everything drawn inside, submenus included, so a caption is
    // safe wherever it is put rather than only in the rows built by `item`.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    // A row's highlight, its text and the gap under it are the menu's own,
    // set here so a submenu's rows inherit them as well.
    let m = &state.theme().metrics;
    let style = ui.style_mut();
    let radius = m.rounding(m.menu_rounding);
    for widget in [
        &mut style.visuals.widgets.inactive,
        &mut style.visuals.widgets.hovered,
        &mut style.visuals.widgets.active,
        &mut style.visuals.widgets.open,
    ] {
        widget.corner_radius = radius;
    }
    style.spacing.item_spacing.y = m.menu_row_gap;
    if let Some(font) = style.text_styles.get_mut(&egui::TextStyle::Button) {
        font.size = state.ui_font_size() * m.menu_font_scale;
    }
    // The window, less what the menu's own frame is about to add around the
    // rows: margin at both ends and the hairline round it. Measure the rows
    // against the window itself and the frame pushes the last of them past the
    // bottom edge, where the scroll area has already decided nothing needs
    // scrolling — the entries would simply not be there.
    let frame = ui.style().spacing.menu_margin.sum().y + 8.0;
    let window = ui.ctx().viewport_rect().height() - frame;
    let cap = state.theme().metrics.menu_max_height;
    let room = if cap > 0.0 { window.min(cap) } else { window }.max(64.0);
    // The room has to be *given* as well as asked for. A scroll area is no
    // taller than the space its parent offers, and the space a popup offers is
    // whatever egui sized its area to on the frame it opened — 400 points, the
    // default size of an area that has never been measured. That is where the
    // scroll bar on a menu with a screenful of space beneath it came from: not
    // from the ceiling here, from the floor under it.
    ui.set_max_height(room);
    // egui hides a floating bar until it is hovered, and then nothing says that
    // there is more.
    let bar = &mut ui.spacing_mut().scroll;
    bar.dormant_handle_opacity = bar.active_handle_opacity;
    egui::ScrollArea::vertical().max_height(room).stick_to_bottom(from_end).show(ui, |ui| {
        add(ui);
        // After the rows: a submenu drawn among them is a scroll area too, and
        // the first to end takes whatever scroll has been asked for.
        wheel(ui);
    });
}

/// Scroll for a wheel anywhere on the menu, its border included: that is where
/// the click that opened it left the pointer, and egui's own reading stops short.
fn wheel(ui: &egui::Ui) {
    let ctx = ui.ctx();
    let menu = ui.layer_id();
    let Some((pointer, area)) = ctx.pointer_hover_pos().zip(ctx.memory(|m| m.area_rect(menu.id))) else {
        return;
    };
    // A corner rounded to a pixel can be a hair away from the pointer it is at.
    let over = area.expand(1.0).contains(pointer)
        && ctx.layer_id_at(pointer).is_none_or(|top| top == menu || top.order < menu.order);
    if over {
        let turned = ctx.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
        ui.scroll_with_delta_animation(egui::vec2(0.0, turned), egui::style::ScrollAnimation::none());
    }
}
