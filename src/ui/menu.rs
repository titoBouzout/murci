//! The pieces every menu in the editor is built out of.
//!
//! There are five places that put a list of captions on screen — the
//! data-defined context menus, the three status-bar menus, the folder list —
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
/// Laid out as a `LayoutJob` rather than as two widgets, for the same reason
/// the tick used to be glued into the caption: an entry that is a switch has to
/// be the same shape and the same height as one that is not, and two widgets in
/// a row are a row with its own spacing. The job also carries its own wrapping —
/// none — so a caption is safe here even where the surrounding style was never
/// told.
pub fn item(state: &AppState, ui: &mut egui::Ui, mark: Mark, caption: &str) -> egui::Response {
    ui.add(egui::Button::new(label(state, ui, mark, None, caption)))
}

/// The same row, with something in front of the caption that is *about* it
/// rather than part of it — drawn in the dim so the eye lands on the caption.
///
/// One caller: the syntax list, where every row says which project the
/// definition came from. Three hundred rows all beginning `ST: ` is a column
/// of noise if it is drawn in the colour of the thing being read.
pub fn item_prefixed(
    state: &AppState,
    ui: &mut egui::Ui,
    mark: Mark,
    prefix: &str,
    caption: &str,
) -> egui::Response {
    ui.add(egui::Button::new(label(state, ui, mark, Some(prefix), caption)))
}

/// The same row, greyed: something the menu has to say rather than something to
/// pick. "No folders yet" is a sentence in the shape of an entry, not an entry
/// that happens to be unavailable.
pub fn note(state: &AppState, ui: &mut egui::Ui, caption: &str) {
    let label = label(state, ui, Mark::None, None, caption);
    ui.add_enabled(false, egui::Button::new(label));
}

/// A caption that opens onto more captions.
pub fn submenu<R>(
    state: &AppState,
    ui: &mut egui::Ui,
    caption: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) {
    let label = label(state, ui, Mark::None, None, caption);
    ui.menu_button(label, |ui| {
        scrolled(state, ui, |ui| {
            add(ui);
        });
    });
}

/// The same, for content that scrolls itself: the room and the no-wrap rule of
/// [`scrolled`] without its scroll area, so a list that virtualises its own rows
/// is not put inside a second scroller that can only scroll onto blank space.
pub fn submenu_scrolling<R>(
    state: &AppState,
    ui: &mut egui::Ui,
    caption: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) {
    let label = label(state, ui, Mark::None, None, caption);
    ui.menu_button(label, |ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.set_max_height(room(state, ui));
        add(ui);
    });
}

/// The text of a row, as one laid-out run: the glyph in the colour that says
/// whether it is on, then the caption in the colour text is.
fn label(
    state: &AppState,
    ui: &egui::Ui,
    mark: Mark,
    prefix: Option<&str>,
    caption: &str,
) -> egui::text::LayoutJob {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = ui.visuals().widgets.inactive.fg_stroke.color;
    let mut job = egui::text::LayoutJob::default();
    let mut run = |text: &str, color| {
        job.append(
            text,
            0.0,
            egui::TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
    };
    if let Some((glyph, on)) = mark.glyph() {
        // The one in force is in the accent, the rest in the dim: a menu is
        // read by glancing down the left edge of it, and the answer has to be
        // findable there without reading a single caption.
        run(glyph, if on { state.theme().accent } else { state.theme().text_dim });
        run(" ", text);
    }
    if let Some(prefix) = prefix {
        run(prefix, state.theme().text_dim);
    }
    run(caption, text);
    job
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
    // Inherited by everything drawn inside, submenus included, so a caption is
    // safe wherever it is put rather than only in the rows built by `item`.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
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
    egui::ScrollArea::vertical().max_height(room).show(ui, add);
}

/// How much room a menu's rows may take before they scroll — the same number
/// [`scrolled`] works out, for the one list that virtualises its own rows and
/// therefore builds its scroll area itself.
pub fn room(state: &AppState, ui: &egui::Ui) -> f32 {
    let frame = ui.style().spacing.menu_margin.sum().y + 8.0;
    let window = ui.ctx().viewport_rect().height() - frame;
    let cap = state.theme().metrics.menu_max_height;
    if cap > 0.0 { window.min(cap) } else { window }.max(64.0)
}
