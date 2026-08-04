//! One icon font, so every glyph in the chrome is drawn by the same hand.
//!
//! The shell used to reach for whatever Unicode character looked closest — `✕`
//! for close, `🗀` for the file tree, `⟳` for refresh. Those come from whatever
//! font on the machine happens to have them, which means different weights,
//! different sizes, different vertical centres, and on a machine with none of
//! them a box. Material Icons ships with the binary and covers all of it, so an
//! icon looks the same on every machine and there is no glyph to be missing.
//!
//! The font is installed as a *fallback*, last in both families: text keeps the
//! proportional font it already had, and only the private-use codepoints below —
//! which nothing else defines — reach Material. So an icon is a `&str` constant
//! and a plain label renders it; no separate font family, no size juggling.

/// Material Icons, ~350 KB, compiled in. Apache-2.0, like the rest of the
/// Material set — the licence travels with the file in the repository.
const FONT: &[u8] = include_bytes!("../../assets/MaterialIcons-Regular.ttf");

const NAME: &str = "material-icons";

/// Add the icon font to both families, as the last place either looks. Called
/// once, at startup: it rebuilds the atlas, so it is not something to redo per
/// frame or per settings reload.
pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        NAME.to_string(),
        std::sync::Arc::new(egui::FontData::from_static(FONT)),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push(NAME.to_string());
    }
    ctx.set_fonts(fonts);
}

// The codepoints, from the font's own `.codepoints` table. Private-use area,
// so none of these can collide with a character a document contains.
pub const CLOSE: &str = "\u{e5cd}";
pub const ADD: &str = "\u{e145}";
pub const REFRESH: &str = "\u{e5d5}";
pub const FOLDER: &str = "\u{e2c7}";
pub const FOLDER_TREE: &str = "\u{e97a}";
pub const SEARCH: &str = "\u{e8b6}";
pub const WARNING: &str = "\u{e002}";
pub const ERROR: &str = "\u{e000}";
pub const CHEVRON_LEFT: &str = "\u{e5cb}";
pub const CHEVRON_RIGHT: &str = "\u{e5cc}";
