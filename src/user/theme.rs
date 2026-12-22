//! `theme.json`: every gap in the interface, as a number you can change.
//!
//! Colours are not here — the interface's are `colors.json` beside this and
//! the code's are a scheme in `color-schemes/`, because you pick those and
//! you tune these. What is here
//! is the geometry: how much air is inside a tab, how far a folder's children
//! are indented, how tall a row in the sidebar is, what a popup's corner
//! radius is. Every one of them is a padding or a margin the code used to
//! spell as a literal in the middle of a widget.
//!
//! Padding is given in all four directions. A single number means all four, a
//! pair means vertical then horizontal, and four mean top, right, bottom, left
//! — the order CSS uses, because that is the order the people editing this
//! file already know.
//!
//! It is watched like the rest of the user folder: saving it reloads it and
//! the next frame is drawn with it. Nothing here is read per frame from disk —
//! the file becomes a `Metrics` once, and the frame reads the struct.

use serde::{Deserialize, Serialize};

pub const DEFAULT_THEME: &str = include_str!("../../assets/theme/theme.json");

/// Padding or margin, in points, on each side.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    pub const fn all(v: f32) -> Edges {
        Edges { top: v, right: v, bottom: v, left: v }
    }

    pub const fn symmetric(vertical: f32, horizontal: f32) -> Edges {
        Edges { top: vertical, right: horizontal, bottom: vertical, left: horizontal }
    }

    pub const fn new(top: f32, right: f32, bottom: f32, left: f32) -> Edges {
        Edges { top, right, bottom, left }
    }

    pub fn margin(self) -> egui::Margin {
        egui::Margin {
            top: self.top as i8,
            right: self.right as i8,
            bottom: self.bottom as i8,
            left: self.left as i8,
        }
    }

    pub fn horizontal(self) -> f32 {
        self.left + self.right
    }

    pub fn vertical(self) -> f32 {
        self.top + self.bottom
    }
}

impl From<Edges> for egui::Margin {
    fn from(edges: Edges) -> egui::Margin {
        edges.margin()
    }
}

impl Serialize for Edges {
    /// Always the four-number form, so what is written back is the form the
    /// file documents rather than whichever shorthand it was read from.
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        [self.top, self.right, self.bottom, self.left].serialize(s)
    }
}

impl<'de> Deserialize<'de> for Edges {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Edges, D::Error> {
        use serde::de::Error;
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            All(f32),
            List(Vec<f32>),
        }
        match Raw::deserialize(d)? {
            Raw::All(v) => Ok(Edges::all(v)),
            Raw::List(v) => match v.as_slice() {
                [all] => Ok(Edges::all(*all)),
                [vertical, horizontal] => Ok(Edges::symmetric(*vertical, *horizontal)),
                [t, r, b, l] => Ok(Edges::new(*t, *r, *b, *l)),
                other => Err(D::Error::custom(format!(
                    "padding takes 1, 2 or 4 numbers, not {}",
                    other.len()
                ))),
            },
        }
    }
}

/// How narrow and how wide the sidebar may be.
pub const SIDEBAR_WIDTH: egui::Rangef = egui::Rangef { min: 140.0, max: 800.0 };

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Metrics {
    // ---- the shell -------------------------------------------------------
    /// Whether anything is drawn with rounded corners at all.
    ///
    /// One answer above all the radii below, because "square corners" is a
    /// taste about the whole program, not a tour of nine numbers that have to
    /// be found and zeroed one at a time — and a tenth added later would be
    /// round again in a window that had said it wanted none. Off means *none*:
    /// every radius here reads as zero through `Metrics::rounding`, and egui's
    /// own widgets are squared off with them in `Theme::apply`.
    ///
    /// The numbers themselves are left as they are, so turning it back on
    /// restores the geometry that was tuned rather than a file full of zeroes.
    pub rounded_corners: bool,
    /// Thickness of the hairline between one section of the shell and the next.
    pub border: f32,
    /// How far a surface drawn over the document casts a shadow onto it — the
    /// gutter onto the text, the minimap onto the text — in place of a rule.
    ///
    /// A hairline says two surfaces are different; a shadow says which of them
    /// is on top, which is the true thing here: the text scrolls *under* the
    /// gutter and *under* the map. Zero turns it off, and then the two meet
    /// with nothing between them.
    pub shadow_width: f32,
    /// How far the shadow under a surface the editor *raises* — a popup, a
    /// menu, the palette, a dialog, a tooltip — spreads out from under it.
    ///
    /// One number for all of them, and it is cast straight down rather than to
    /// a side: a box lifted off the page is lit from in front, so the dark it
    /// leaves is even all the way round it. Offsetting it would say the light
    /// comes from somewhere, and then every box that disagreed about where
    /// would read as a different height. Zero turns it off and they sit flat
    /// on the page.
    pub shadow_blur: f32,
    /// How wide the strip you can grab to drag an edge is: the sidebar's, the
    /// minimap's, a popup's, the picker's, and the window's own corners. One
    /// number, so the gesture feels like one idea wherever it is offered.
    pub grip: f32,
    /// How far a box that the *pointer* opened sits from the pointer, in
    /// points — the colour wheel, the report under a squiggle. Clear of the
    /// cursor, so it does not open with the hand already on a button and does
    /// not cover the word it is about, and close enough that the answer is one
    /// twitch away rather than a diagonal across the screen.
    pub aim_gap: f32,
    /// Space between two things laid out side by side anywhere in the chrome.
    pub item_spacing: f32,
    /// Air inside an ordinary button.
    pub button_padding: Edges,
    /// How big the chrome's text is, in points.
    ///
    /// Every caption the editor draws that is *not* about a document — a tab, a
    /// row in the sidebar, the status line, a menu, a dialog, a popup's title —
    /// is one size, and that size is the *application's*, not the code's. It
    /// grows with `zoom`, which is the whole interface, and stays exactly where
    /// it is when the font size changes: turning the code up is a decision
    /// about the text being read, not a request for a taller status bar, and a
    /// wheel gesture over the document that resized the menus and the tabs
    /// moved the furniture every time somebody leaned in to read a line.
    ///
    /// A size rather than a fraction, because there is nothing left for it to
    /// be a fraction *of*: the zoom already scales it, in points, along with
    /// every other number in this file.
    pub ui_font_size: f32,
    /// How big text *about* the code is, as a fraction of the editor's
    /// `font_size` — the prose checker's complaint under a squiggle, and
    /// anything else said next to a word the way that is.
    ///
    /// The one thing that does follow the document. A box that opens on a word
    /// and offers to replace it is read at the same moment as the word, so at
    /// 24-point code it would be a whisper beside what it is about; the tab bar
    /// across the top is not, which is why it is not this.
    ///
    /// A fraction rather than a size, because it is subordinate to what it
    /// annotates: three quarters is 10.5 points against the default 14-point
    /// font. A fraction this file can hold exactly — 0.8 is not one, and would
    /// be written back as 0.800000011920929.
    pub note_font_scale: f32,

    // ---- the tab bar -----------------------------------------------------
    pub tabbar_height: f32,
    pub tabbar_padding: Edges,
    pub tab_padding: Edges,
    pub tab_spacing: f32,
    pub tab_min_width: f32,
    pub tab_max_width: f32,
    pub tab_rounding: f32,
    /// The blank kept at the end of the tab bar, before the corner controls.
    /// With no title bar it is the piece of the window you can always take hold
    /// of to move it, so it is reserved even when the tabs would otherwise fill
    /// the bar.
    pub tabbar_grip: f32,

    // ---- the icons in the chrome ----------------------------------------
    /// The square one icon button occupies, wherever one is drawn.
    pub icon_button: f32,
    /// The glyph inside it.
    pub icon_size: f32,

    // ---- the sidebar -----------------------------------------------------
    /// How wide the sidebar opens. Dragged by its inner edge, and written back
    /// here — this is a width in points like every other number in this file,
    /// and the fact that a drag is one way of setting it does not make it a
    /// preference about how the editor behaves.
    pub sidebar_width: f32,
    pub sidebar_padding: Edges,
    /// One row of any sidebar list — a file, a search hit, a diagnostic.
    pub row_height: f32,
    pub row_padding: Edges,
    /// How far one level of nesting moves a row to the right.
    pub row_indent: f32,
    /// Between a row's icon and its caption.
    pub row_icon_gap: f32,
    pub row_rounding: f32,

    // ---- the shelf, under the tab bar ------------------------------------
    pub shelf_height: f32,
    pub shelf_padding: Edges,
    /// Gap between two things on the shelf, measured between their texts, so
    /// the row keeps the status line's rhythm — the sentence, then the buttons.
    pub shelf_gap: f32,
    /// Air inside one of its buttons, around the caption.
    pub shelf_item_padding: f32,
    /// How wide the field is on a shelf that has one — find files named is the
    /// one. A ceiling rather than a width: the row never gives it more than
    /// what is left after the buttons, so a narrow window shrinks the field
    /// instead of pushing them off the end.
    pub shelf_field_width: f32,

    // ---- the status bar --------------------------------------------------
    pub statusbar_height: f32,
    pub statusbar_padding: Edges,
    pub statusbar_gap: f32,
    /// Air inside one thing on the status line, whether it can be clicked or
    /// not. It is what keeps the rhythm even: the gap above is measured
    /// between the *texts*, so a fact wears the same padding a button does and
    /// the spacing between them is whatever is left of the gap.
    pub statusbar_item_padding: f32,
    /// How thick the bar under a task is drawn — the sliver across the bottom
    /// of the status line's progress button, and the bar on each row of the
    /// list it opens. One number, because they are the same bar at two sizes.
    pub progress_bar_height: f32,
    /// How wide one row of that list is, which is how wide its bar is. A row
    /// says what the job is and what it is on right now, and both are paths:
    /// this is what stops one of them making the menu as wide as the screen.
    pub progress_row_width: f32,

    // ---- the editor ------------------------------------------------------
    pub editor_padding: Edges,
    pub gutter_padding: Edges,
    /// How big the arrow that folds a block is drawn, as a fraction of the
    /// editor's `font_size` — its column in the gutter is exactly that wide.
    ///
    /// A fraction and not a width, for the reason `note_font_scale` is one: the
    /// gutter is read *beside* the line numbers, and a mark that stayed eleven
    /// points while the code went to twenty-eight is a mark that shrank. Every
    /// column of the gutter is the size of the digits next to it, at any font.
    ///
    /// Geometry only: whether this window folds at all is `folding` in
    /// `settings.json`, which is a question about behaviour rather than size.
    pub fold_scale: f32,
    /// How big the mark for a line the server complained about is drawn, as the
    /// same fraction of `font_size`, in the column at the gutter's left edge.
    ///
    /// A little under one, because an icon fills its em box and a digit does
    /// not: at the same nominal size the mark would come out a quarter taller
    /// than the numbers it stands beside. Whether it is drawn at all is
    /// `gutter_diagnostics` in `settings.json`.
    pub diagnostic_scale: f32,
    /// Extra height given to every line of text, on top of the font's own.
    pub line_spacing: f32,
    /// How wide the plain scrollbar down the right of a view is.
    pub scrollbar_width: f32,
    /// How wide the minimap strip is. Dragged by its left edge, like the
    /// sidebar's, and kept here for the same reason.
    pub minimap_width: f32,
    /// One row and one column of the minimap, in points. It is a *diagram* of
    /// the text rather than a rendering of it — no glyphs, one rectangle per
    /// run of colour — so these are the whole of its scale.
    pub minimap_row: f32,
    pub minimap_column: f32,

    // ---- popups, the palette, menus, dialogs -----------------------------
    pub popup_rounding: f32,
    /// Air between a popup's frame and the text inside it.
    pub popup_padding: Edges,
    /// How tall the fade over the text is where a popup's text runs on under
    /// the row of things it offers to ask next.
    pub popup_fade: f32,
    /// The widest a popup may open. `null` until one is dragged by its edge,
    /// and a ceiling rather than a width even then: a popup always measures
    /// itself around what it shows, and this only holds it back. A two-word
    /// hover opened at the width of a paragraph would be mostly blank, which
    /// is the thing the drag was trying to fix.
    ///
    pub popup_width: Option<f32>,
    /// The tallest one may open, the same way: a ceiling, `null` until the
    /// bottom edge of one is dragged. Past it the answer scrolls.
    pub popup_height: Option<f32>,
    /// The ceiling when nothing has been dragged: a popup is a glance at
    /// something, not a second window, and past this it wraps exactly as a tab
    /// does.
    pub popup_max_width: f32,
    /// The same for the height.
    pub popup_max_height: f32,
    /// Floors. A popup with a title bar has to be wide enough for the bar — a
    /// caption and a close button in eight points of space is unreadable
    /// chrome around readable text. One with no bar has nothing to be wide
    /// enough for, so it is as wide as the words in it and no wider.
    pub popup_min_width: f32,
    /// Air between a popup and the edge of the screen it is nearest.
    pub popup_margin: f32,
    pub palette_width: f32,
    pub palette_rows: usize,
    pub palette_row_height: f32,
    pub palette_padding: Edges,
    /// The column a symbol's icon occupies, left of its name. The same on
    /// every row, so the names line up whatever they are marked with.
    pub palette_icon_width: f32,
    pub palette_row_rounding: f32,
    /// The list of what could be typed here: how many rows of it stand on
    /// screen, how wide it may open, and how tall one row is.
    ///
    /// Its own numbers rather than the palette's, though they start out alike:
    /// the palette is a thing you stop and look at in the middle of the
    /// window, and this hangs off the caret in the middle of the text. One of
    /// them wants to be big enough to read a list in and the other small
    /// enough not to bury the line you are typing.
    pub completion_rows: usize,
    pub completion_max_width: f32,
    pub completion_row_height: f32,
    pub completion_padding: Edges,
    /// The column an item's icon occupies, left of its name — the same on
    /// every row, so the names line up whatever they are marked with.
    pub completion_icon_width: f32,
    pub menu_item_padding: Edges,
    /// Its own, not `popup_rounding`: a menu is a list to run the eye down,
    /// and a curve on every hovered row is noise in it.
    pub menu_rounding: f32,
    /// A fraction of `ui_font_size`, so a menu stays a shade quieter than the
    /// chrome it opens from however big that is.
    pub menu_font_scale: f32,
    pub menu_row_gap: f32,
    pub menu_max_height: f32,
    /// Air inside a tooltip, around what it says.
    pub tooltip_padding: Edges,
    /// Between the box a tooltip belongs to and the tooltip itself. A tooltip
    /// is centred on that box, so this is the only distance it keeps from it.
    pub tooltip_gap: f32,
    pub dialog_width: f32,
    pub dialog_padding: Edges,
    pub dialog_gap: f32,
    pub dialog_button_width: f32,
    pub dialog_rounding: f32,
    /// How tall the list of paths a dialog is about may grow before it
    /// scrolls. A paste can be about two hundred files, and a modal taller
    /// than the screen has its answers off the bottom edge.
    pub dialog_paths_height: f32,
    /// How thick the ring around the dialog button that has the keyboard is.
    /// Thicker than a border on purpose: it is the answer Enter will give, and
    /// a hairline is not something anybody notices before pressing the key.
    pub dialog_focus_ring: f32,
    /// How wide the prose checker's report may grow before the sentence in it
    /// wraps. Not the width it opens at — the box is as wide as what is in it,
    /// and a short complaint gets a short box — but the ceiling on it: a
    /// sentence set across half a screen is one nobody reads to the end of.
    pub report_width: f32,
    pub report_padding: Edges,
    pub report_gap: f32,
    /// How wide the colour picker opens, in points. Dragged by its right
    /// edge, like the sidebar and the minimap.
    ///
    /// Width only, because the picker is measured from it: the square is
    /// whatever the swatch and the two bars leave, and it is as tall as it is
    /// wide. So one number is the whole size of the box, and there is no
    /// second one to disagree with it.
    pub picker_width: f32,
    /// How tall the bar under a value that says a colour is, in points.
    ///
    /// Under the text and not beside it, because every column in the editor is
    /// one character wide and a box in the middle of a line would put every
    /// caret and click past it one place off. So the swatch takes no room: it
    /// is drawn along the bottom of the row, the width of the value, and the
    /// text sits on top of it unmoved.
    pub color_swatch_height: f32,
}

impl Default for Metrics {
    fn default() -> Metrics {
        Metrics {
            rounded_corners: true,
            border: 1.0,
            grip: 5.0,
            aim_gap: 14.0,
            // Wide enough to read as depth rather than as a thick line, narrow
            // enough that it never reaches the first column of code.
            shadow_width: 6.0,
            // Soft enough to read as air under the box rather than as a second
            // border around it.
            shadow_blur: 24.0,
            item_spacing: 6.0,
            button_padding: Edges::symmetric(3.0, 6.0),
            // Where the chrome's fixed sizes sat before there was a number for
            // them, and the zoom is what moves it.
            ui_font_size: 11.0,
            note_font_scale: 0.75,

            tabbar_height: 30.0,
            // Air above the tabs and none below: the gap under them is what
            // would stop the tab in force from meeting the document it belongs
            // to. The one above is dropped while the window is against the edge
            // of the screen — see `ui::render` — so a maximised window's tabs
            // are hit by throwing the pointer at the top of the screen.
            tabbar_padding: Edges::new(3.0, 0.0, 0.0, 3.0),
            tab_padding: Edges::new(4.0, 6.0, 1.0, 8.0),
            // The same air the strip keeps at its own edge, so the gap between
            // two tabs is *one* margin rather than each tab's own: at four
            // against the strip's three, the first tab stood closer to the
            // window than to its neighbour, and the row read as doubly spaced
            // everywhere except at the end.
            tab_spacing: 3.0,
            tab_min_width: 44.0,
            tab_max_width: 180.0,
            // Square. A tab is a panel the document continues out of, and the
            // shape that says so is the straight edge it shares with the text —
            // a radius at the top rounds the corner away from the bar and puts
            // a nick of chrome between the two. Kept as a number rather than
            // deleted: a taste for round tabs is one line of theme.json away.
            tab_rounding: 0.0,
            tabbar_grip: 30.0,

            icon_button: 24.0,
            icon_size: 15.0,

            sidebar_width: 260.0,
            sidebar_padding: Edges::symmetric(4.0, 6.0),
            row_height: 20.0,
            row_padding: Edges::symmetric(0.0, 4.0),
            // Half a row's icon: enough that a level of nesting is a step the
            // eye can follow, little enough that eight levels deep still has
            // room for a name.
            row_indent: 8.0,
            row_icon_gap: 4.0,
            row_rounding: 3.0,

            shelf_height: 28.0,
            shelf_padding: Edges::symmetric(2.0, 8.0),
            shelf_gap: 10.0,
            shelf_item_padding: 8.0,
            shelf_field_width: 320.0,
            statusbar_height: 22.0,
            statusbar_padding: Edges::symmetric(2.0, 8.0),
            statusbar_gap: 12.0,
            statusbar_item_padding: 4.0,
            // Two points: the same hairline weight the rest of the chrome is
            // ruled with, which is all a bar under a caption needs to be read
            // as a bar.
            progress_bar_height: 2.0,
            progress_row_width: 280.0,

            editor_padding: Edges::new(3.0, 0.0, 0.0, 12.0),
            gutter_padding: Edges::symmetric(0.0, 4.0),
            fold_scale: 1.015625,
            diagnostic_scale: 0.875,
            line_spacing: 0.0,
            scrollbar_width: 9.0,
            minimap_width: 60.0,
            minimap_row: 3.0,
            minimap_column: 1.0,

            popup_rounding: 4.0,
            popup_padding: Edges::all(6.0),
            popup_fade: 16.0,
            popup_width: None,
            popup_height: None,
            popup_max_width: 760.0,
            popup_max_height: 400.0,
            popup_min_width: 80.0,
            popup_margin: 4.0,
            palette_width: 560.0,
            palette_icon_width: 16.0,
            palette_rows: 12,
            palette_row_height: 22.0,
            palette_padding: Edges::all(6.0),
            palette_row_rounding: 3.0,
            completion_rows: 10,
            completion_max_width: 520.0,
            completion_row_height: 20.0,
            completion_padding: Edges::all(4.0),
            completion_icon_width: 16.0,
            menu_item_padding: Edges::symmetric(3.0, 6.0),
            menu_rounding: 0.0,
            menu_font_scale: 0.92,
            menu_row_gap: 2.0,
            // No ceiling of its own: a menu is as tall as the entries in it,
            // and the only thing that may cut it short is the window it has to
            // fit inside.
            menu_max_height: 0.0,
            tooltip_padding: Edges::symmetric(4.0, 7.0),
            tooltip_gap: 4.0,
            dialog_width: 420.0,
            dialog_padding: Edges::all(14.0),
            dialog_gap: 6.0,
            dialog_button_width: 88.0,
            dialog_rounding: 6.0,
            dialog_paths_height: 220.0,
            dialog_focus_ring: 2.0,
            report_width: 320.0,
            report_padding: Edges::all(8.0),
            report_gap: 5.0,
            picker_width: 320.0,
            color_swatch_height: 3.0,
        }
    }
}

impl Metrics {
    /// A corner radius as the file gives it. egui counts these in whole points,
    /// so a fraction in the file is rounded rather than refused — and every one
    /// of them is zero when `rounded_corners` is off.
    ///
    /// It is a method rather than a free function precisely so that no call
    /// site can turn a number in this file into a corner without passing the
    /// answer to whether this window has corners at all.
    pub fn rounding(&self, points: f32) -> egui::CornerRadius {
        egui::CornerRadius::same(self.radius(points))
    }

    /// The same radius on the top two corners only, and square along the
    /// bottom.
    ///
    /// What a tab is: it sits *on* the thing below it, so a rounded bottom edge
    /// would draw a gap between the active tab and the document it belongs to.
    pub fn top_rounding(&self, points: f32) -> egui::CornerRadius {
        let r = self.radius(points);
        egui::CornerRadius { nw: r, ne: r, sw: 0, se: 0 }
    }

    fn radius(&self, points: f32) -> u8 {
        if !self.rounded_corners {
            return 0;
        }
        points.round().clamp(0.0, 255.0) as u8
    }

    /// The defaults, then the user's file on top of them. One that will not
    /// parse leaves `last` standing.
    /// What went wrong is reported rather than swallowed: a file that will not
    /// parse, and a name nothing answers to. Serde would drop an unknown key
    /// in silence, which is the worst possible answer to a typo — you change
    /// `raw_height` and nothing moves and nothing is said.
    pub fn load(last: &Metrics) -> (Metrics, Vec<String>) {
        let text = match super::theme_path().map(std::fs::read_to_string) {
            Some(Ok(text)) => text,
            Some(Err(err)) if err.kind() != std::io::ErrorKind::NotFound => return (last.clone(), vec![format!("theme.json: {err}")]),
            _ => return Default::default(),
        };
        let (metrics, mut errors) = super::answers_in::<Metrics>(super::THEME, &text, last);
        // Bounded by the file, and only when it is read.
        if let Ok(raw) = super::jsonc::from_str::<std::collections::BTreeMap<String, serde_json::Value>>(&text) {
            for key in raw.keys() {
                if !DOCS.iter().any(|(name, _)| name == key) {
                    errors.push(format!("theme.json: nothing is called `{key}`"));
                }
            }
        }
        (metrics.clamped(), errors)
    }

    /// Write the file back: the numbers that differ from the defaults, each
    /// under the line saying what it moves.
    ///
    /// Three of these are dragged rather than typed (the sidebar's width, the
    /// minimap's, the ceiling on a popup), which is the only reason the editor
    /// ever writes this file at all.
    /// Hands back what it wrote, for the same reason `Settings::save` does.
    pub fn save(&self) -> Result<String, String> {
        super::save_answers(super::THEME, super::theme_path(), self, &Metrics::default(), DOCS, |text| {
            super::answers_in::<Metrics>(super::THEME, text, &Metrics::default()).0.clamped()
        })
    }


    /// Numbers that came out of a hand-edited file, kept inside what can be
    /// laid out. A negative padding or a zero-height row is a typo, not a
    /// design, and obeying it costs the user the window they would fix it in.
    pub fn clamped(mut self) -> Metrics {
        let edges = |e: Edges| {
            Edges::new(
                e.top.clamp(0.0, 80.0),
                e.right.clamp(0.0, 80.0),
                e.bottom.clamp(0.0, 80.0),
                e.left.clamp(0.0, 80.0),
            )
        };
        self.border = self.border.clamp(0.0, 8.0);
        self.shadow_width = self.shadow_width.clamp(0.0, 40.0);
        self.shadow_blur = self.shadow_blur.clamp(0.0, 80.0);
        self.item_spacing = self.item_spacing.clamp(0.0, 40.0);
        self.button_padding = edges(self.button_padding);
        // Readable at all, and never so large that the status line and the tab
        // bar take the window off the document.
        self.ui_font_size = self.ui_font_size.clamp(6.0, 32.0);
        // Never larger than the code it annotates — a complaint that shouts
        // over the word it is about is the thing this is a fraction for — and
        // never so small that it is a smudge beside a readable font.
        self.note_font_scale = self.note_font_scale.clamp(0.4, 1.0);

        self.tabbar_height = self.tabbar_height.clamp(16.0, 120.0);
        self.tabbar_padding = edges(self.tabbar_padding);
        self.tab_padding = edges(self.tab_padding);
        self.tab_spacing = self.tab_spacing.clamp(0.0, 20.0);
        self.tab_min_width = self.tab_min_width.clamp(20.0, 400.0);
        self.tab_max_width = self.tab_max_width.max(self.tab_min_width).clamp(20.0, 900.0);
        self.tab_rounding = self.tab_rounding.clamp(0.0, 20.0);
        self.tabbar_grip = self.tabbar_grip.clamp(0.0, 400.0);
        // The shelf takes its height off the document, so it is bounded the
        // way the two bars around it are.
        self.shelf_height = self.shelf_height.clamp(16.0, 120.0);
        self.shelf_padding = edges(self.shelf_padding);
        self.shelf_gap = self.shelf_gap.clamp(0.0, 40.0);
        self.shelf_item_padding = self.shelf_item_padding.clamp(0.0, 40.0);
        self.shelf_field_width = self.shelf_field_width.clamp(60.0, 900.0);
        // A grip nobody can hit is an edge nobody can drag, and one the width
        // of the sidebar is an edge you cannot click past.
        self.grip = self.grip.clamp(1.0, 40.0);
        self.aim_gap = self.aim_gap.clamp(0.0, 200.0);
        self.scrollbar_width = self.scrollbar_width.clamp(2.0, 80.0);
        // A minimap row of zero would divide by nothing, and a document is
        // read out of the corner of the eye at these sizes or not at all.
        self.minimap_row = self.minimap_row.clamp(1.0, 20.0);
        self.minimap_column = self.minimap_column.clamp(0.5, 12.0);
        self.popup_min_width = self.popup_min_width.clamp(20.0, 2400.0);
        self.popup_max_width = self.popup_max_width.clamp(self.popup_min_width, 4000.0);
        self.popup_max_height = self.popup_max_height.clamp(40.0, 4000.0);
        self.popup_margin = self.popup_margin.clamp(0.0, 200.0);
        self.palette_icon_width = self.palette_icon_width.clamp(0.0, 120.0);

        self.icon_button = self.icon_button.clamp(10.0, 80.0);
        self.icon_size = self.icon_size.clamp(6.0, 60.0);

        self.sidebar_width = self.sidebar_width.clamp(SIDEBAR_WIDTH.min, SIDEBAR_WIDTH.max);
        self.sidebar_padding = edges(self.sidebar_padding);
        self.row_height = self.row_height.clamp(10.0, 80.0);
        self.row_padding = edges(self.row_padding);
        self.row_indent = self.row_indent.clamp(0.0, 60.0);
        self.row_icon_gap = self.row_icon_gap.clamp(0.0, 40.0);
        self.row_rounding = self.row_rounding.clamp(0.0, 20.0);

        self.statusbar_height = self.statusbar_height.clamp(12.0, 80.0);
        self.statusbar_padding = edges(self.statusbar_padding);
        self.statusbar_gap = self.statusbar_gap.clamp(0.0, 60.0);
        // Two items' padding has to fit inside the gap between them, or the
        // boxes they wear would overlap and the gap the line is tuned to would
        // stop being the gap you see.
        self.statusbar_item_padding = self.statusbar_item_padding.clamp(0.0, self.statusbar_gap / 2.0);
        // Zero leaves the caption and no bar, which is a legible answer; past
        // a few points the sliver under the button is taller than the words on
        // the line beside it.
        self.progress_bar_height = self.progress_bar_height.clamp(0.0, 12.0);
        self.progress_row_width = self.progress_row_width.clamp(120.0, 1200.0);

        self.editor_padding = edges(self.editor_padding);
        self.gutter_padding = edges(self.gutter_padding);
        // Zero takes the column away, as the preference that turns it off
        // does; past three the marks are taller than the row they are in.
        self.fold_scale = self.fold_scale.clamp(0.0, 3.0);
        self.diagnostic_scale = self.diagnostic_scale.clamp(0.0, 3.0);
        self.line_spacing = self.line_spacing.clamp(0.0, 20.0);
        // Narrower than this the diagram is a smear; wider and it is a second
        // editor nobody can read.
        self.minimap_width = self.minimap_width.clamp(30.0, 600.0);

        self.popup_rounding = self.popup_rounding.clamp(0.0, 20.0);
        // Past this a popup is more margin than answer.
        self.popup_padding = edges(self.popup_padding);
        self.popup_fade = self.popup_fade.clamp(0.0, 80.0);
        // A popup narrower than a few words, or bigger than any screen, is a
        // number that came from a file rather than from a drag.
        self.popup_width = self.popup_width.map(|w| w.clamp(120.0, 2400.0));
        self.popup_height = self.popup_height.map(|h| h.clamp(40.0, 4000.0));
        self.palette_width = self.palette_width.clamp(200.0, 1600.0);
        self.palette_rows = self.palette_rows.clamp(3, 40);
        self.palette_row_height = self.palette_row_height.clamp(12.0, 60.0);
        // Below three rows a list is not a list; past a dozen it is the file
        // it is being typed into, covered up.
        self.completion_rows = self.completion_rows.clamp(3, 30);
        self.completion_max_width = self.completion_max_width.clamp(160.0, 1600.0);
        self.completion_row_height = self.completion_row_height.clamp(12.0, 60.0);
        self.palette_padding = edges(self.palette_padding);
        self.palette_row_rounding = self.palette_row_rounding.clamp(0.0, 20.0);
        self.menu_item_padding = edges(self.menu_item_padding);
        self.menu_rounding = self.menu_rounding.clamp(0.0, 20.0);
        self.menu_font_scale = self.menu_font_scale.clamp(0.6, 1.0);
        self.menu_row_gap = self.menu_row_gap.clamp(0.0, 20.0);
        // Zero is a real answer here — "no ceiling but the window" — so it is
        // the one value the floor does not lift.
        if self.menu_max_height > 0.0 {
            self.menu_max_height = self.menu_max_height.clamp(80.0, 2000.0);
        }
        self.tooltip_padding = edges(self.tooltip_padding);
        self.tooltip_gap = self.tooltip_gap.clamp(0.0, 40.0);
        self.dialog_width = self.dialog_width.clamp(200.0, 1200.0);
        self.dialog_padding = edges(self.dialog_padding);
        self.dialog_gap = self.dialog_gap.clamp(0.0, 40.0);
        self.dialog_button_width = self.dialog_button_width.clamp(0.0, 400.0);
        self.dialog_rounding = self.dialog_rounding.clamp(0.0, 20.0);
        self.dialog_paths_height = self.dialog_paths_height.clamp(40.0, 2000.0);
        self.dialog_focus_ring = self.dialog_focus_ring.clamp(0.0, 6.0);
        self.report_width = self.report_width.clamp(160.0, 900.0);
        self.report_padding = edges(self.report_padding);
        self.report_gap = self.report_gap.clamp(0.0, 40.0);
        self.picker_width = self.picker_width.clamp(160.0, 900.0);
        self.color_swatch_height = self.color_swatch_height.clamp(1.0, 12.0);
        self
    }

}




/// Every metric, in the order the file lists them, and what each one moves.
/// Checked against the struct by a test: a gap nobody described is a gap
/// nobody will dare change.
pub const DOCS: &[(&str, &str)] = &[
    ("rounded_corners", "Whether anything is drawn with rounded corners at all. false squares off everything at once — tabs, rows, popups, dialogs, the palette, and egui's own buttons and menus — whatever the radii below say, and they are left alone so turning it back on restores them."),
    ("border", "Thickness of the hairline between one section of the shell and the next."),
    ("grip", "How wide the strip you can grab to drag an edge is, in points: the sidebar's, the minimap's, a popup's, the picker's, and the window's own corners. One number, so the gesture is the same wherever it is offered."),
    ("aim_gap", "How far a box the pointer opened sits from the pointer, in points — the colour wheel, the report under a squiggle. Clear of the cursor, so it does not open with the hand already on a button, and close enough that the answer is one twitch away."),
    ("shadow_width", "How far the gutter and the minimap shade the text they are drawn over, in place of a rule between them. 0 leaves them meeting with nothing between."),
    ("shadow_blur", "How far the shadow under a surface the editor raises — a popup, a menu, the palette, a dialog, a tooltip — spreads out from under it, in points. It is cast straight down rather than to a side, so every raised box reads as the same height. 0 leaves them flat on the page."),
    ("item_spacing", "Space between two things laid out side by side anywhere in the chrome."),
    ("button_padding", "Air inside an ordinary button."),
    ("ui_font_size", "How big the text in the chrome is — tabs, sidebar, status line, menus, dialogs, a popup's title bar — in points. It follows zoom in settings.json, like every other size here, and not the editor's font_size: turning the code up leaves the interface where it is."),
    ("note_font_scale", "How big text about the code is — the prose checker's complaint under a squiggle — as a fraction of the editor's font_size, so the one thing read at the same moment as a word grows with the word."),
    ("tabbar_height", "Height of the tab strip."),
    ("tabbar_padding", "Air around the tabs inside that strip. Nothing below them, which is where a tab meets the document — and neither the top nor the left one is paid while the window is maximized or fullscreen, so the first tab reaches the corner of the screen and every tab can be hit by throwing the pointer at the top of it."),
    ("tab_padding", "Air inside one tab, around its name. Wider on the left than on the right on purpose: the right is measured to the close square, which is a box larger than the dot or the cross drawn inside it, so an equal number leaves the name looking flush against the edge while the mark looks spaced. Taller above than below on purpose too: the name and the mark are centred in what this leaves, so more at the top drops the pair towards the seam where the tab meets the document."),
    ("tab_spacing", "Air between two tabs. The same as the strip's own left padding by default, so it is one margin, the same one the first tab keeps from the edge of the window. While the window floats it is a gap of bare bar; while it is maximized or fullscreen the same width is a border along each tab's right instead — it looks the same, and it belongs to the tab, so there is no strip of bar left between two tabs for a click to fall down."),
    ("tab_min_width", "The narrowest a tab is, however short its name. Tabs are never squeezed below their name and close button; when they do not fit, the strip scrolls."),
    ("tab_max_width", "The widest a tab grows; a longer name is cut short."),
    ("tab_rounding", "Corner radius of a tab's two top corners."),
    ("tabbar_grip", "Blank kept at the end of the tab bar, before the corner buttons, to drag the window by."),
    ("icon_button", "The square one icon button occupies, wherever one is drawn in the chrome."),
    ("icon_size", "The glyph inside an icon button."),
    ("sidebar_width", "How wide the sidebar is, in points, in a window where its inner edge has not been dragged."),
    ("sidebar_padding", "Air between the sidebar's edge and what is in it."),
    ("row_height", "Height of one row of any sidebar list — a file, a search hit, a diagnostic."),
    ("row_padding", "Air inside one of those rows, around its label."),
    ("row_indent", "How far one level of nesting moves a row to the right — half a row's icon by default."),
    ("row_icon_gap", "Gap between a row's icon and its caption."),
    ("row_rounding", "Corner radius of a row's highlight."),
    ("shelf_height", "Height of one row of the shelf: the controls under the tab bar, over the tab they are about. It is there only when that tab has something to offer — an install to run, a fetch to watch — and a shelf that asks two things, find and replace, is two rows of this."),
    ("shelf_padding", "Air between the shelf's edge and what is on it."),
    ("shelf_gap", "Gap between two things on the shelf, measured between their texts."),
    ("shelf_item_padding", "Air inside one of the shelf's buttons, around its caption."),
    ("shelf_field_width", "How wide the field is on a shelf that has one to type in — find files named. Never wider than the room the buttons leave."),
    ("statusbar_height", "Height of the status line."),
    ("statusbar_padding", "Air between the status line's edge and its text."),
    ("statusbar_gap", "Gap between two things in the status line, measured between their texts."),
    ("statusbar_item_padding", "Air inside one thing on the status line — what a clickable one highlights around its caption, and what a plain fact wears too so the gaps stay even."),
    ("progress_bar_height", "How thick the bar showing how far along a job is gets drawn: the sliver across the bottom of the status line's progress button, and the bar on each row of the list it opens. 0 leaves the captions and no bars."),
    ("progress_row_width", "How wide one row of that list is, and so how wide its bar is. A row names the job and the file it is on, both of which can be long."),
    ("editor_padding", "Air between the editor's edge and the text: the top is the band above the first line, the left is the gap between the line numbers and the code."),
    ("gutter_padding", "Air between two columns of the gutter — the diagnostic marks, the line numbers, the fold arrows — and at each end of it. `left` is that gap; `right` is the last one, between the gutter and the rule down its edge."),
    ("fold_scale", "How big a fold arrow is drawn, as a fraction of the editor's font_size — so it stays the size of the line numbers beside it at any font. Its column is exactly that wide, with the gutter's own air on each side. Whether folding happens at all is `folding` in settings.json."),
    ("diagnostic_scale", "How big the mark for a line the language server complained about is drawn, as a fraction of the editor's font_size, so it stays the size of the line numbers beside it at any font. A little under one, because an icon fills its em box where a digit does not. Its column at the gutter's left edge is exactly that wide, with the gutter's own air on each side. Whether it is drawn at all is `gutter_diagnostics` in settings.json."),
    ("line_spacing", "Extra height given to every line of text, on top of the font's own."),
    ("scrollbar_width", "How wide the plain scrollbar down the right of a view is, in points."),
    ("minimap_width", "How wide the miniature of the document is, in points. Dragged by its left edge."),
    ("minimap_row", "How tall one line of the minimap is, in points. It is a diagram of the text rather than a rendering of it, so this and the column below are the whole of its scale."),
    ("minimap_column", "How wide one character of the minimap is, in points."),
    ("popup_rounding", "Corner radius of a popup's frame."),
    ("popup_padding", "Air between a popup's frame and the text inside it."),
    ("popup_fade", "How tall the fade is where a popup's text runs on under the row of buttons along the bottom — the page's own colour, solid where it meets the row and gone by the top of the strip. Drawn only while there is text below to scroll to, so it never lies over the last line of an answer. 0 leaves the text cut off square."),
    ("popup_width", "The widest a popup may open, in points. null until one is dragged by its edge."),
    ("popup_height", "The tallest a popup may open, in points. null until one is dragged by its bottom edge or its corner. A shorter answer opens shorter, and a longer one scrolls."),
    ("popup_max_width", "The widest a popup opens when nothing has been dragged, in points. A popup is a glance at something, not a second window: past this it wraps, exactly as a tab does."),
    ("popup_max_height", "The tallest a popup opens when nothing has been dragged, in points. Past this it scrolls."),
    ("popup_min_width", "The narrowest a popup may be, in points. A popup has nothing to be wide enough for but the words in it, so this is a floor rather than a size."),
    ("popup_margin", "Air between a popup and the edge of the screen it is nearest, in points."),
    ("palette_width", "How wide the command palette opens."),
    ("palette_rows", "How many rows of it are on screen at once."),
    ("palette_row_height", "Height of one of those rows."),
    ("palette_icon_width", "The column a symbol's icon occupies in the palette, left of its name. The same on every row, so the names line up whatever they are marked with."),
    ("palette_padding", "Air inside the palette's frame."),
    ("palette_row_rounding", "Corner radius of the picked row's highlight."),
    ("completion_rows", "How many rows of the completion list stand on screen at once. The rest are scrolled to, by the arrows or the wheel."),
    ("completion_max_width", "The widest that list may open. It measures itself around the longest name it is showing and stops here, wrapping nothing: a name is one word and a box that cut it in half would be a list of halves."),
    ("completion_row_height", "Height of one of its rows."),
    ("completion_padding", "Air inside the list, around the rows."),
    ("completion_icon_width", "The column each row's icon occupies, left of the name, so the names line up whatever kind of thing they are."),
    ("menu_item_padding", "Air inside one context-menu entry."),
    ("menu_rounding", "Corner radius of a menu's frame and of the highlight under the entry the pointer is on."),
    ("menu_font_scale", "How big a menu's text is, as a fraction of ui_font_size."),
    ("menu_row_gap", "Gap between one menu entry and the next."),
    ("menu_max_height", "How tall a context menu may grow before it scrolls. 0 means no ceiling but the window's."),
    ("tooltip_padding", "Air inside a tooltip, around what it says."),
    ("tooltip_gap", "Distance between the box a tooltip belongs to and the tooltip centred under it."),
    ("dialog_width", "How wide a modal dialog opens."),
    ("dialog_padding", "Air inside a dialog's frame."),
    ("dialog_gap", "Gap between a dialog's title, message and buttons."),
    ("dialog_button_width", "How wide each of a dialog's buttons is, at least."),
    ("dialog_rounding", "Corner radius of a dialog's frame."),
    ("dialog_paths_height", "How tall the list of paths a dialog is about grows before it scrolls."),
    (
        "dialog_focus_ring",
        "How thick the ring around the dialog button Enter would press is.",
    ),
    ("report_width", "How wide the spelling and grammar report may grow before the sentence in it wraps, in points. The box is otherwise as wide as what is in it."),
    ("report_padding", "Air inside the report's frame."),
    ("report_gap", "Gap between the report's rows: what it is, what it says, what you can do about it."),
    ("picker_width", "How wide the colour picker opens, in points — which is its whole size, since the square in it is as tall as it is wide. Dragged by its right edge."),
    ("color_swatch_height", "How tall the bar of colour under a hex or rgb value is, in points. It is drawn under the text rather than beside it, so it costs no columns and moves nothing."),
];

/// Where a heading starts in the settings window's page of this file. See
/// `settings::APP_SECTIONS`: a field name and the heading that begins at it,
/// never a second list of what each section holds.
pub const SECTIONS: &[(&str, &str)] = &[
    ("rounded_corners", "The Shell"),
    ("tabbar_height", "Tabs"),
    ("icon_button", "Icon Buttons"),
    ("sidebar_width", "Sidebar"),
    ("shelf_height", "The Shelf"),
    ("statusbar_height", "Status Line"),
    ("editor_padding", "The Editor"),
    ("scrollbar_width", "Scrollbar and Minimap"),
    ("popup_rounding", "Popups"),
    ("palette_width", "Command Palette"),
    ("completion_rows", "Completion List"),
    ("menu_item_padding", "Menus"),
    ("tooltip_padding", "Tooltips"),
    ("dialog_width", "Dialogs"),
    ("report_width", "Spelling Report"),
    ("picker_width", "Color Picker"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_section_starts_at_a_metric() {
        super::super::assert_sections(DOCS, SECTIONS);
    }

    #[test]
    fn every_metric_is_documented() {
        super::super::assert_documented(&Metrics::default(), DOCS);
    }

    #[test]
    fn the_template_is_what_we_would_write() {
        super::super::expect_asset(
            "assets/theme/theme.json",
            DEFAULT_THEME,
            &super::super::documented(&Metrics::default(), DOCS).unwrap(),
        );
    }

    /// The shorthands are the point: one number for all four sides is what
    /// anybody editing this file will reach for first.
    #[test]
    fn padding_takes_one_two_or_four_numbers() {
        let one: Edges = serde_json::from_str("4").unwrap();
        assert_eq!(one, Edges::all(4.0));
        let pair: Edges = serde_json::from_str("[2, 8]").unwrap();
        assert_eq!(pair, Edges::symmetric(2.0, 8.0));
        let four: Edges = serde_json::from_str("[1, 2, 3, 4]").unwrap();
        assert_eq!(four, Edges::new(1.0, 2.0, 3.0, 4.0));
        assert!(serde_json::from_str::<Edges>("[1, 2, 3]").is_err());
    }

    /// A file full of nonsense still leaves an editor that can be used to fix
    /// the file.
    #[test]
    fn nonsense_is_clamped_not_obeyed() {
        let metrics = Metrics {
            row_height: -40.0,
            palette_rows: 9_000,
            tab_max_width: 10.0,
            ..Metrics::default()
        }
        .clamped();
        assert_eq!(metrics.row_height, 10.0);
        assert_eq!(metrics.palette_rows, 40);
        assert!(metrics.tab_max_width >= metrics.tab_min_width);
    }
}
