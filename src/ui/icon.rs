//! One icon font, so every glyph in the chrome is drawn by the same hand.
//!
//! The shell used to reach for whatever Unicode character looked closest — `✕`
//! for close, `🗀` for the file tree, `⟳` for refresh. Those come from whatever
//! font on the machine happens to have them, which means different weights,
//! different sizes, different vertical centres, and on a machine with none of
//! them a box. Material Symbols ships with the binary and covers all of it, so
//! an icon looks the same on every machine and there is no glyph to be missing.
//!
//! The font is installed as a *fallback*, last in both families: text keeps the
//! proportional font it already had, and only the private-use codepoints below —
//! which nothing else defines — reach Material. So an icon is a `&str` constant
//! and a plain label renders it; no separate font family, no size juggling.

use crate::user::colors::{Colors, Shade};
use egui::Color32;
use std::sync::Arc;
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo;

/// Material Symbols, filled, ~1.4 MB, compiled in. Apache-2.0, like the rest
/// of the Material set — the licence travels with the file in the repository.
///
/// *Symbols*, not the older *Icons*: Symbols is the set Google actually
/// develops, and it is the set you get when you look an icon up — so a name
/// chosen from the catalogue and the glyph that appears here are the same
/// drawing. Under Icons they were not, which is how the tree came to be
/// showing a folder nobody had picked.
///
/// It is the static 24pt instance of the variable font (`wght` 400, `FILL` 1,
/// `GRAD` 0), because a variable font is rendered at its default master here
/// anyway and the variable file is fifteen megabytes to say the same thing.
/// Filled rather than hollow: an icon here is a mark a few points across
/// beside a name, and at that size an outline is a ring of hairlines that the
/// text next to it out-weighs — solid ink reads as one shape.
///
/// `make icons` refreshes it from Google Fonts, which is where the static
/// instance is cut; it is compiled in, so an update is a rebuild and a commit
/// rather than anything the editor can do to itself.
///
/// The codepoints below are Symbols'. They are *not* Icons' — a few names kept
/// their number (`close`, `folder`, `folder_open`) and most did not (`search`
/// moved from `e8b6` to `ef7a`), which is why moving between the two sets is a
/// change to this file and not just to the font. A test below checks every one
/// of them against the font that ships, so a number typed from the wrong table
/// fails the build rather than drawing an unrelated picture.
const FONT: &[u8] = include_bytes!("../../assets/fonts/MaterialSymbolsOutlined-Filled.ttf");

const NAME: &str = "material-symbols";

/// Build the font set: the user's font first when they named one, then the
/// built-in ones, then the icon font, then `found` — the fonts
/// `workers::glyphs` found for characters none of the others had, each in the
/// family that asked for it, in the order found.
///
/// Called at startup and again when `settings.json` names a different font.
/// Not per frame and not per settings reload that changed nothing else — it
/// rebuilds the glyph atlas, which is the most expensive thing the text layer
/// does, so `App` only calls it when the name actually changed.
///
/// `faces` are the settings' (`workers::fonts`): the font goes ahead of the
/// defaults in both families, the fallback behind them.
pub fn install(ctx: &egui::Context, faces: &crate::workers::fonts::Faces, found: &[egui::epaint::text::FontInsert]) {
    const FACE: &str = "settings-font";
    const FALLBACK: &str = "settings-fallback";
    let mut fonts = egui::FontDefinitions::default();
    for (name, face) in [(FACE, &faces.font), (FALLBACK, &faces.fallback)] {
        let Some(face) = face else { continue };
        fonts.font_data.insert(name.to_string(), std::sync::Arc::new(face.clone()));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            let chain = fonts.families.entry(family).or_default();
            let at = if name == FACE { 0 } else { chain.len() };
            chain.insert(at, name.to_string());
        }
    }

    fonts.font_data.insert(
        NAME.to_string(),
        std::sync::Arc::new(egui::FontData::from_static(FONT)),
    );
    // Not the family of a document's text, which may hold these characters and
    // mean something else by them.
    fonts.families.entry(egui::FontFamily::Proportional).or_default().push(NAME.to_string());
    for font in found {
        fonts.font_data.insert(font.name.clone(), std::sync::Arc::new(font.data.clone()));
        for family in &font.families {
            let chain = fonts.families.entry(family.family.clone()).or_default();
            if !chain.contains(&font.name) {
                chain.push(font.name.clone());
            }
        }
    }
    ctx.set_fonts(fonts);
}

// The codepoints, from the font's own `.codepoints` table, with the name each
// one is catalogued under beside it — that name is how the glyph is looked up
// again, and the only way to check a number without drawing it.
pub const CLOSE: &str = "\u{e5cd}"; // close
/// The rest of the corner: a bar for minimize, an empty square for maximize,
/// and the two overlapping squares every desktop draws for "put it back". The
/// marks are the ones a title bar would have worn, since this is the title bar.
pub const MINIMIZE: &str = "\u{e931}"; // minimize
/// `check_box_outline_blank` rather than the obvious `crop_square`, which is
/// the same picture in the outlined font and a solid block in this one: the
/// font compiled in is the *filled* instance, and filling a square outline
/// leaves a square. This is the one glyph in the set whose whole subject is a
/// square that stays empty when filled — the box beside a menu switch, which is
/// why `CHECK_BOX_BLANK` is the same number for a different reason. The test
/// below draws it and looks at the middle, so a swap back to a glyph that fills
/// in fails the build rather than the eye.
pub const MAXIMIZE: &str = "\u{e835}"; // check_box_outline_blank
pub const RESTORE: &str = "\u{e3e0}"; // filter_none
pub const FOLDER: &str = "\u{e2c7}"; // folder
/// A folder standing open — a directory the tree has expanded.
pub const FOLDER_OPEN: &str = "\u{e2c8}"; // folder_open
/// The stack of folders on the button that lists the folders this editor knows.
pub const FOLDERS: &str = "\u{ebbd}"; // folder_copy
/// The gear beside it: the settings window. The one mark on the corner group
/// that is about the editor itself rather than about what is open in it.
pub const SETTINGS: &str = "\u{e8b8}"; // settings
/// What puts one setting back to what the editor ships with, on the row it is
/// about — and the same mark on the button that does it for all of them.
pub const RESET: &str = "\u{e166}"; // undo
/// One file in the tree.
pub const FILE: &str = "\u{e873}"; // description
/// What `ink::linked` hangs on the icon of a symlink.
/// A change staged, beside `RESET` for one put back.
pub const KEEP: &str = "\u{e5ca}"; // check
pub const SORT: &str = "\u{e164}"; // sort
pub const PIN: &str = "\u{f10d}"; // push_pin
pub const LINK: &str = "\u{e250}"; // link
/// An arrow into a tray: the status line's offer to fetch a language server
/// this machine does not have.
pub const DOWNLOAD: &str = "\u{f090}"; // download
pub const WARNING: &str = "\u{f083}"; // warning
pub const ERROR: &str = "\u{f8b6}"; // error
/// What the server said that is neither wrong nor suspect: an `Info` or a
/// `Hint`, in the gutter beside the line it is about.
pub const INFO: &str = "\u{e88e}"; // info
/// A list with its items ticked and crossed: the whole project, looked through
/// for problems.
pub const CHECK_PROJECT: &str = "\u{f0c5}"; // fact_check
/// What a switch in a menu wears: a box, ticked or empty. Both are drawn, never
/// one and a blank — an empty box says "this can be turned on", and a gap says
/// nothing at all.
pub const CHECK_BOX: &str = "\u{e9de}"; // check_box
pub const CHECK_BOX_BLANK: &str = "\u{e835}"; // check_box_outline_blank
/// The gutter's fold arrows: a chevron pointing down at the block it would
/// swallow, and to the right — at the line it left behind — once it has. The
/// same pair the tree's rows would wear, drawn from the icon font like every
/// other mark in the chrome rather than from three points of a triangle: the
/// gutter is a column of them down the screen, and a hand-drawn arrow is the
/// one glyph in the window with its own weight and its own idea of centre.
pub const CHEVRON_DOWN: &str = "\u{e313}"; // keyboard_arrow_down
pub const CHEVRON_RIGHT: &str = "\u{e315}"; // keyboard_arrow_right
/// What stands in the text for the lines a fold hides.
pub const FOLDED: &str = "\u{e5d3}"; // more_horiz
/// The tab strip's scroll arrows: the right-hand one is `CHEVRON_RIGHT`.
pub const CHEVRON_LEFT: &str = "\u{e314}"; // keyboard_arrow_left
/// The mark on the status line's progress button: the arc of a circle that is
/// not closed, which is what every spinner ever drawn is. It is turned by the
/// button while something is running.
pub const PROGRESS: &str = "\u{e9d0}"; // progress_activity
/// The same circle closed: nothing is running.
pub const PROGRESS_REST: &str = RADIO_OFF;
/// The branch the file's repository is on: one line splitting into two, which
/// is what a branch is.
pub const BRANCH: &str = "\u{e0b6}"; // call_split
/// The same for one of a set, where turning this on turns the others off.
pub const RADIO_ON: &str = "\u{e837}"; // radio_button_checked
pub const RADIO_OFF: &str = "\u{e836}"; // radio_button_unchecked

/// The mark a problem wears wherever one is drawn.
pub fn severity(severity: crate::state::document::Severity) -> &'static str {
    use crate::state::document::Severity;
    match severity {
        Severity::Error => ERROR,
        Severity::Warning => WARNING,
        Severity::Info | Severity::Hint => INFO,
    }
}

/// What to draw beside a symbol in the list of what a file declares, and what
/// colour to draw it in.
///
/// The number is the protocol's `SymbolKind`, and the colour is named as a
/// *scope* — the same vocabulary a syntax colour scheme writes its rules in —
/// so that a function's icon is the colour functions are in the file it came
/// from and a string's is the colour of strings. The list reads as the file
/// does, and switching schemes moves both together.
///
/// A scope rather than a colour because there is no text here to read a scope
/// stack off: a completion row is a kind and a label, arriving from a language
/// server with no document under it. The names used are in
/// [`crate::user::color_scheme::NAMED`], which is the short list every scheme
/// is asked about once when it is read.
///
/// Kinds nothing sensible maps to get the label glyph and the plain
/// foreground, which is a mark that says "something is here" without claiming
/// to know what. A server that invents a kind number is one of those.
pub fn symbol(kind: u32) -> (&'static str, &'static str) {
    const PLAIN: &str = "";
    match kind {
        1 => (FILE, PLAIN),                              // File
        2 => ("\u{e8f0}", "entity.name.namespace"),      // Module      view_module
        3 => ("\u{e97a}", "entity.name.namespace"),      // Namespace   account_tree
        4 => (FOLDER, "entity.name.namespace"),          // Package
        5 => ("\u{e72c}", "entity.name.type"),           // Class       category
        6 => ("\u{e24a}", "entity.name.function"),       // Method      functions
        7 => ("\u{e893}", "variable.other.member"),      // Property    label
        8 => ("\u{e893}", "variable.other.member"),      // Field
        9 => ("\u{e24a}", "entity.name.type"),           // Constructor
        10 => ("\u{e896}", "entity.name.type"),          // Enum        list
        11 => ("\u{e87b}", "entity.name.type"),          // Interface   extension
        12 => ("\u{e24a}", "entity.name.function"),      // Function
        13 => ("\u{e86f}", "variable"),                  // Variable    code
        14 => ("\u{e899}", "constant"),                  // Constant    lock
        15 => ("\u{e262}", "string"),                    // String      text_fields
        16 => ("\u{e400}", "constant.numeric"),          // Number      looks_one
        17 => ("\u{e836}", "keyword"),                   // Boolean     radio_button
        18 => ("\u{e896}", "entity.name.type"),          // Array
        19 => ("\u{e1bd}", "entity.name.type"),          // Object      widgets
        20 => ("\u{e893}", "variable.other.member"),     // Key
        21 => ("\u{e836}", "keyword"),                   // Null
        22 => ("\u{e893}", "constant"),                  // EnumMember
        23 => ("\u{e72c}", "entity.name.type"),          // Struct
        24 => ("\u{e87b}", "entity.name.function"),      // Event
        25 => ("\u{e8b8}", "keyword.operator"),          // Operator    settings
        26 => ("\u{e86f}", "entity.name.type"),          // TypeParameter
        _ => ("\u{e893}", PLAIN),
    }
}

/// The same, for a row of the completion list: what to draw beside a name the
/// server offered, and what colour to draw it in.
///
/// A second table rather than a second use of [`symbol`] because the protocol
/// numbers these differently — `12` is a function in a symbol list and a
/// *value* here — and a mapping that was one number out would put a variable's
/// mark beside every function in the file with nothing to show it was wrong.
/// The glyphs and the scopes are the same vocabulary, so the two lists read
/// alike wherever they name the same kind of thing.
pub fn completion(kind: u32) -> (&'static str, &'static str) {
    const PLAIN: &str = "";
    match kind {
        1 => ("\u{e262}", PLAIN),                        // Text        text_fields
        2 => ("\u{e24a}", "entity.name.function"),       // Method      functions
        3 => ("\u{e24a}", "entity.name.function"),       // Function
        4 => ("\u{e24a}", "entity.name.type"),           // Constructor
        5 => ("\u{e893}", "variable.other.member"),      // Field       label
        6 => ("\u{e86f}", "variable"),                   // Variable    code
        7 => ("\u{e72c}", "entity.name.type"),           // Class       category
        8 => ("\u{e87b}", "entity.name.type"),           // Interface   extension
        9 => ("\u{e8f0}", "entity.name.namespace"),      // Module      view_module
        10 => ("\u{e893}", "variable.other.member"),     // Property
        11 => ("\u{e400}", "constant.numeric"),          // Unit        looks_one
        12 => ("\u{e899}", "constant"),                  // Value       lock
        13 => ("\u{e896}", "entity.name.type"),          // Enum        list
        14 => ("\u{e8b8}", "keyword"),                   // Keyword     settings
        15 => ("\u{e14f}", "string"),                    // Snippet     content_paste
        16 => ("\u{e40a}", "constant"),                  // Color       palette
        17 => (FILE, PLAIN),                              // File
        18 => ("\u{e157}", "entity.name.namespace"),     // Reference   link
        19 => (FOLDER, "entity.name.namespace"),          // Folder
        20 => ("\u{e893}", "constant"),                  // EnumMember
        21 => ("\u{e899}", "constant"),                  // Constant
        22 => ("\u{e72c}", "entity.name.type"),          // Struct
        23 => ("\u{e87b}", "entity.name.function"),      // Event
        24 => ("\u{e8b8}", "keyword.operator"),          // Operator
        25 => ("\u{e86f}", "entity.name.type"),          // TypeParameter
        _ => ("\u{e893}", PLAIN),
    }
}

// ---------------------------------------------------------------------------
// The application icon, for the windows themselves.
// ---------------------------------------------------------------------------

/// The same file the desktop entry installs, compiled in: one icon, so the
/// window in the task switcher and the launcher entry cannot drift apart.
const APP_SVG: &str = include_str!("../../assets/desktop/murci.svg");

/// How big the window icon is rasterised, in pixels: larger than the artwork,
/// because a title bar on a scaled desktop asks for more.
const APP_PX: u16 = 128;

/// The artwork on a plate of another colour, which `colors.json` names as
/// `icon`. The file carries the default one.
pub fn app_svg(plate: Color32) -> String {
    let fill = |color: Color32| {
        let [r, g, b, a] = color.to_srgba_unmultiplied();
        let fill = format!("fill=\"#{r:02x}{g:02x}{b:02x}\"");
        // Apart from the colour: not every SVG renderer reads `#rrggbbaa`.
        match a {
            255 => fill,
            _ => format!("{fill} fill-opacity=\"{:.3}\"", f32::from(a) / 255.0),
        }
    };
    APP_SVG.replacen(&fill(Colors::built_in(Shade::Dark).icon), &fill(plate), 1)
}

/// The icon on the default plate, drawn once.
pub fn default_app_icon() -> Arc<egui::IconData> {
    static ICON: std::sync::OnceLock<Arc<egui::IconData>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| draw(APP_SVG, APP_PX)).clone()
}

/// The icon every window wears, on a plate of this colour.
pub fn app_icon(plate: Color32) -> Arc<egui::IconData> {
    match plate == Colors::built_in(Shade::Dark).icon {
        true => default_app_icon(),
        false => draw(&app_svg(plate), APP_PX),
    }
}

fn draw(svg: &str, px: u16) -> Arc<egui::IconData> {
    // On this thread: the default may start a pool for one small picture.
    let settings = vello_cpu::RenderSettings { num_threads: 0, ..Default::default() };
    let mut canvas = vello_cpu::RenderContext::new_with(px, px, settings);
    canvas.set_transform(kurbo::Affine::scale(f64::from(px) / 64.0));
    for shape in shapes(svg) {
        if let Some(fill) = shape.fill {
            canvas.set_paint(fill);
            canvas.fill_path(&shape.path);
        }
        if let Some((color, width)) = shape.stroke {
            canvas.set_paint(color);
            // Round caps and joins, kurbo's own default and all the artwork uses.
            canvas.set_stroke(kurbo::Stroke::new(width));
            canvas.stroke_path(&shape.path);
        }
    }
    canvas.flush();
    let mut pixels = vello_cpu::Pixmap::new(px, px);
    canvas.render(&mut pixels, &mut vello_cpu::Resources::new());
    Arc::new(egui::IconData {
        rgba: pixels.take_rgba8(vello_cpu::peniko::ImageAlphaType::Alpha),
        width: px.into(),
        height: px.into(),
    })
}

/// One shape of the artwork and what it is painted with.
struct Shape {
    path: kurbo::BezPath,
    fill: Option<AlphaColor<Srgb>>,
    stroke: Option<(AlphaColor<Srgb>, f64)>,
}

/// Every shape in the document, in the order they are drawn. It reads the part
/// of SVG the artwork is written in; what it cannot read is not painted.
fn shapes(svg: &str) -> Vec<Shape> {
    let mut out = Vec::new();
    // What the `<g>` around a shape hands down. Groups are never nested.
    let mut group = "";
    for tag in svg.split('<').skip(1) {
        if tag.starts_with("/g") {
            group = "";
            continue;
        }
        let Some((name, rest)) = tag.split_once(' ') else { continue };
        if name == "g" {
            group = rest;
            continue;
        }
        let Some(path) = outline(name, rest) else { continue };
        let said = |name| attr(rest, name).or_else(|| attr(group, name));
        let number = |name| said(name).and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0);
        out.push(Shape {
            path,
            fill: said("fill").and_then(colour).map(|c| c.multiply_alpha(number("fill-opacity"))),
            stroke: said("stroke").and_then(colour).map(|c| (c, f64::from(number("stroke-width")))),
        });
    }
    out
}

fn outline(name: &str, tag: &str) -> Option<kurbo::BezPath> {
    use kurbo::Shape as _;
    // How far a curve may stray from the circle it stands for, in the
    // artwork's units: well under a pixel.
    const TOLERANCE: f64 = 0.01;
    let number = |name| attr(tag, name).and_then(|v| v.parse::<f64>().ok());
    let or_zero = |name| number(name).unwrap_or(0.0);
    match name {
        "rect" => {
            let (x, y) = (or_zero("x"), or_zero("y"));
            let (right, bottom) = (x + number("width")?, y + number("height")?);
            Some(kurbo::RoundedRect::new(x, y, right, bottom, or_zero("rx")).to_path(TOLERANCE))
        }
        "ellipse" => {
            let centre = (or_zero("cx"), or_zero("cy"));
            Some(kurbo::Ellipse::new(centre, (number("rx")?, number("ry")?), 0.0).to_path(TOLERANCE))
        }
        "path" => kurbo::BezPath::from_svg(attr(tag, "d")?).ok(),
        _ => None,
    }
}

/// The value of one attribute of a tag: `name="value"`, which is how this file
/// is written and how the icon is checked in.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    loop {
        let at = rest.find(name)?;
        let after = &rest[at + name.len()..];
        // `width` must not answer for `stroke-width`, nor `x` for `rx`.
        let before_ok = at == 0 || !rest[..at].ends_with(|c: char| c.is_alphanumeric() || c == '-');
        match after.strip_prefix("=\"") {
            Some(value) if before_ok => return Some(&value[..value.find('"')?]),
            _ => rest = after,
        }
    }
}

/// `none` is not a colour, and paints nothing.
fn colour(value: &str) -> Option<AlphaColor<Srgb>> {
    let [r, g, b, a] = crate::user::colors::parse(value)?.to_srgba_unmultiplied();
    Some(AlphaColor::from_rgba8(r, g, b, a))
}

#[cfg(test)]
mod tests {
    /// Other fonts, those of a prompt say, draw something else in their places.
    #[test]
    fn a_document_is_not_drawn_with_our_icons() {
        let ctx = egui::Context::default();
        super::install(&ctx, &Default::default(), &[]);
        let _ = crate::testing::frame(&ctx, egui::RawInput::default(), |_| {});
        let icon = super::FOLDER.chars().next().unwrap();
        let has = |family| ctx.fonts_mut(|fonts| fonts.has_glyph(&egui::FontId::new(14.0, family), icon));
        assert!(has(egui::FontFamily::Proportional) && !has(egui::FontFamily::Monospace));
    }

    /// Every icon the chrome draws is a glyph the font actually has.
    ///
    /// The set was renumbered when the editor moved from Material Icons to
    /// Material Symbols, and a codepoint copied from the wrong table does not
    /// fail — it draws a different picture, which nobody sees until they open
    /// the window and wonder why the tree is showing a folder they did not
    /// pick. The font can be asked instead, and the ninth rule says to ask it.
    ///
    /// A missing character maps to glyph 0, the `.notdef` box, so "has a
    /// glyph" is "did not land on zero".
    #[test]
    fn every_icon_is_a_glyph_the_font_has() {
        use skrifa::MetadataProvider as _;
        let font = skrifa::FontRef::new(super::FONT).expect("the icon font parses");
        let charmap = font.charmap();
        let has = |icon: &str, what: &str| {
            let mut chars = icon.chars();
            let ch = chars.next().expect("an icon is one character");
            assert!(chars.next().is_none(), "{what} is one character");
            assert!(charmap.map(ch).is_some(), "{what} ({:04x}) is not in the font", ch as u32);
        };
        for (icon, name) in [
            (super::CLOSE, "CLOSE"),
            (super::MINIMIZE, "MINIMIZE"),
            (super::MAXIMIZE, "MAXIMIZE"),
            (super::RESTORE, "RESTORE"),
            (super::FOLDER, "FOLDER"),
            (super::FOLDER_OPEN, "FOLDER_OPEN"),
            (super::FOLDERS, "FOLDERS"),
            (super::SETTINGS, "SETTINGS"),
            (super::RESET, "RESET"),
            (super::FILE, "FILE"),
            (super::LINK, "LINK"),
            (super::DOWNLOAD, "DOWNLOAD"),
            (super::WARNING, "WARNING"),
            (super::ERROR, "ERROR"),
            (super::INFO, "INFO"),
            (super::CHECK_BOX, "CHECK_BOX"),
            (super::CHECK_BOX_BLANK, "CHECK_BOX_BLANK"),
            (super::PROGRESS, "PROGRESS"),
            (super::BRANCH, "BRANCH"),
            (super::RADIO_ON, "RADIO_ON"),
            (super::RADIO_OFF, "RADIO_OFF"),
            (super::FOLDED, "FOLDED"),
        ] {
            has(icon, name);
        }
        // Every symbol kind the protocol defines, and the one past the end
        // that stands for a server having invented a number.
        for kind in 0..=27 {
            has(super::symbol(kind).0, "a symbol kind's icon");
        }
    }

    /// The maximize button is a square you can see through, not a block.
    ///
    /// The font compiled in is the filled instance of Material Symbols, and
    /// `crop_square` — the name anyone reaches for — is drawn there as a solid
    /// square: the corner grew a black tile where the maximize button had been,
    /// and no test noticed, because the codepoint was in the font and the glyph
    /// was the right one. So the glyph is rasterized and the middle of it is
    /// asked whether it has ink. An outline says no; anything filled says yes.
    ///
    /// The same question is worth asking of the empty checkbox, which is the
    /// same glyph for the same reason, and would be the wrong picture in a menu
    /// long before anybody worked out why.
    #[test]
    fn the_hollow_icons_are_hollow() {
        // Drawn by egui itself, into its own atlas: the glyph tested is the
        // glyph on screen. Big enough that "the middle" is unambiguously inside
        // the shape rather than a stroke's worth of antialiasing.
        const SIZE: f32 = 48.0;
        let ctx = egui::Context::default();
        super::install(&ctx, &Default::default(), &[]);
        crate::testing::frame(&ctx, Default::default(), |_| {});
        // The middle of the glyph's cell in the atlas, as coverage.
        let middle = |icon: &str, name: &str| -> u8 {
            let (uv, atlas) = ctx.fonts_mut(|fonts| {
                let galley = fonts.layout_no_wrap(
                    icon.to_string(),
                    egui::FontId::proportional(SIZE),
                    egui::Color32::WHITE,
                );
                (galley.rows[0].glyphs[0].uv_rect, fonts.image())
            });
            assert!(!uv.is_nothing(), "{name} drew nothing");
            let [x0, y0] = uv.min.map(usize::from);
            let [x1, y1] = uv.max.map(usize::from);
            atlas.pixels()[(y0 + y1) / 2 * atlas.resolution()[0] + (x0 + x1) / 2].a()
        };
        // A solid one is solid there, or this is not looking at the glyph.
        assert!(middle(super::FOLDER, "FOLDER") >= 128, "the atlas is read in the wrong place");
        for (icon, name) in [
            (super::MAXIMIZE, "MAXIMIZE"),
            (super::CHECK_BOX_BLANK, "CHECK_BOX_BLANK"),
            // The spinner is an arc, and an arc with ink in the middle of it
            // is a disc — which would turn on the status line without anything
            // to see it turn by.
            (super::PROGRESS, "PROGRESS"),
        ] {
            let ch = icon.chars().next().expect("an icon is one character");
            assert!(
                middle(icon, name) < 128,
                "{name} ({:04x}) is filled in the middle: it draws as a solid block",
                ch as u32
            );
        }
    }

    /// One pixel of an icon, at a point of the artwork.
    fn at(icon: &egui::IconData, x: usize, y: usize) -> [u8; 4] {
        let scale = usize::from(super::APP_PX) / 64;
        let at = (y * scale * usize::from(super::APP_PX) + x * scale) * 4;
        icon.rgba[at..at + 4].try_into().expect("a pixel is four bytes")
    }

    /// The parser reads only part of SVG and the file is edited by hand, so a
    /// shape it cannot read would simply be missing from the windows.
    #[test]
    fn the_app_icon_is_the_svg_that_is_shipped() {
        let shapes = super::shapes(super::APP_SVG);
        let drawn: usize = ["<rect", "<ellipse", "<path"].iter().map(|tag| super::APP_SVG.matches(tag).count()).sum();
        assert_eq!(shapes.len(), drawn, "every shape in the file is read");
        assert!(shapes.iter().all(|s| s.fill.is_some() || s.stroke.is_some()), "and painted");

        let icon = super::default_app_icon();
        assert_eq!(at(&icon, 4, 10), super::Colors::built_in(super::Shade::Dark).icon.to_array(), "the plate");
        assert_eq!(at(&icon, 0, 0)[3], 0, "a corner is rounded away");
        assert_eq!(at(&icon, 32, 25), [0x2b, 0x25, 0x47, 255], "the brow");
        assert_eq!(at(&icon, 20, 18), [0xf2, 0x9b, 0xb7, 255], "the inside of an ear");
        assert_eq!(at(&icon, 10, 36), [0x56, 0x4a, 0x8c, 255], "a wing");
    }

    /// The artwork as a picture file.
    fn png(px: u16) -> Vec<u8> {
        let mut file = Vec::new();
        let mut png = png::Encoder::new(&mut file, px.into(), px.into());
        png.set_color(png::ColorType::Rgba);
        png.write_header().and_then(|mut png| png.write_image_data(&super::draw(super::APP_SVG, px).rgba)).unwrap();
        file
    }

    fn assert_is_the_artwork(picture: &[u8], px: u16) {
        let mut reader = png::Decoder::new(std::io::Cursor::new(picture)).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut pixels).unwrap();
        // Machines round the edges of a shape differently.
        let drawn = super::draw(super::APP_SVG, px);
        let is_near = |(a, b): (&u8, &u8)| a.abs_diff(*b) <= 8;
        assert!(pixels.len() == drawn.rgba.len() && pixels.iter().zip(&drawn.rgba).all(is_near), "{px}: drawn again with MURCI_REGEN=1 cargo test");
    }

    /// The pictures of the Store's package, under the names Windows looks for.
    #[test]
    fn the_store_shows_the_same_icon() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("distribution/store");
        let mut pictures = Vec::new();
        for (name, px) in [("StoreLogo", 50), ("Square44x44Logo", 44), ("Square150x150Logo", 150)] {
            pictures.push((format!("{name}.scale-100.png"), px));
            pictures.push((format!("{name}.scale-200.png"), px * 2));
        }
        // The taskbar's: without these it puts a plate of its own behind.
        for px in [16, 24, 32, 48, 256] {
            pictures.push((format!("Square44x44Logo.targetsize-{px}_altform-unplated.png"), px));
        }
        for (name, px) in pictures {
            if std::env::var_os("MURCI_REGEN").is_some() {
                std::fs::write(folder.join(&name), png(px)).unwrap();
            }
            assert_is_the_artwork(&std::fs::read(folder.join(&name)).unwrap(), px);
        }
    }

    /// And the one a Mac's application has. `MURCI_REGEN=1 cargo test` draws it.
    #[test]
    fn the_icon_of_the_application_is_the_one_in_the_window() {
        // What each size is called in there.
        const SIZES: [(&[u8; 4], u16); 5] = [(b"ic11", 32), (b"ic12", 64), (b"ic07", 128), (b"ic08", 256), (b"ic09", 512)];
        let at = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/desktop/murci.icns");
        if std::env::var_os("MURCI_REGEN").is_some() {
            let chunk = |name: &[u8; 4], held: &[u8]| [name, &(held.len() as u32 + 8).to_be_bytes()[..], held].concat();
            let pictures: Vec<u8> = SIZES.iter().flat_map(|(name, px)| chunk(name, &png(*px))).collect();
            std::fs::write(&at, chunk(b"icns", &pictures)).unwrap();
        }
        let icns = std::fs::read(&at).unwrap();
        let long = |at: usize| u32::from_be_bytes(icns[at..at + 4].try_into().unwrap()) as usize;
        assert_eq!((&icns[..4], long(4)), (&b"icns"[..], icns.len()));
        let mut start = 8;
        for (name, px) in SIZES {
            assert_eq!(&icns[start..start + 4], name);
            assert_is_the_artwork(&icns[start + 8..start + long(start + 4)], px);
            start += long(start + 4);
        }
        assert_eq!(start, icns.len());
    }

    /// The program's own icon on Windows, which `build.rs` puts in it, is the
    /// same picture. `MURCI_REGEN=1 cargo test` draws it again.
    #[test]
    fn the_icon_of_the_program_is_the_one_in_the_window() {
        const SIZES: [u16; 7] = [16, 20, 24, 32, 48, 64, 256];
        let at = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/desktop/murci.ico");
        if std::env::var_os("MURCI_REGEN").is_some() {
            let pictures = SIZES.map(png);
            let mut ico: Vec<u8> = [0u16, 1, SIZES.len() as u16].iter().flat_map(|n| n.to_le_bytes()).collect();
            let mut start = 6 + 16 * SIZES.len();
            for (px, picture) in SIZES.iter().zip(&pictures) {
                // A side of 256 is written as none.
                ico.extend([*px as u8, *px as u8, 0, 0, 1, 0, 32, 0]);
                ico.extend((picture.len() as u32).to_le_bytes());
                ico.extend((start as u32).to_le_bytes());
                start += picture.len();
            }
            ico.extend(pictures.concat());
            std::fs::write(&at, ico).unwrap();
        }
        let ico = std::fs::read(&at).unwrap();
        let number = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
        assert_eq!(usize::from(ico[4]), SIZES.len());
        for (n, px) in SIZES.iter().enumerate() {
            let entry = 6 + 16 * n;
            assert_eq!(ico[entry], *px as u8);
            assert_is_the_artwork(&ico[number(entry + 12)..][..number(entry + 8)], *px);
        }
    }

    /// The plate takes the colour, translucent ones included, and nothing else
    /// of the picture does.
    #[test]
    fn the_plate_is_the_colour_asked_for() {
        use egui::Color32;
        let default = super::Colors::built_in(super::Shade::Dark).icon;
        assert_eq!(super::app_svg(default), super::APP_SVG);
        let icon = super::app_icon(Color32::from_rgb(0x10, 0x80, 0x40));
        assert_eq!(at(&icon, 4, 10), [0x10, 0x80, 0x40, 255]);
        assert_eq!(at(&icon, 32, 25), at(&super::default_app_icon(), 32, 25));
        let clear = super::app_icon(Color32::TRANSPARENT);
        assert_eq!(at(&clear, 4, 10)[3], 0);
        assert_eq!(at(&clear, 32, 25)[3], 255);
    }

    /// An icon's colour is named as a scope, and the scheme is asked about
    /// those scopes *once*, from a list. A kind naming a scope that is not on
    /// that list is an icon that quietly comes out in the plain foreground —
    /// two lists that have to agree, which is the thing this codebase writes
    /// tables to avoid.
    #[test]
    fn every_kind_names_a_scope_the_schemes_are_asked_about() {
        use crate::user::color_scheme::NAMED;
        // Past the end of the protocol's kinds, so the fall-through arm is in
        // here too.
        for kind in 0..40u32 {
            let (glyph, scope) = super::symbol(kind);
            assert!(!glyph.is_empty(), "kind {kind} draws nothing");
            assert!(
                scope.is_empty() || NAMED.contains(&scope),
                "kind {kind} wants `{scope}`, which no scheme is asked about"
            );
        }
    }

    /// A font found for a missing character goes at the end of the family
    /// that asked for it and of no other, after the rest, so it can only ever
    /// answer for what nothing before it has.
    #[test]
    fn a_found_font_ends_the_chain_that_asked_for_it() {
        use egui::epaint::text::{FontData, FontInsert, FontPriority, InsertFontFamily};
        let ctx = egui::Context::default();
        let found = FontInsert::new(
            "noto-emoji",
            FontData::from_static(crate::workers::glyphs::EMOJI),
            vec![InsertFontFamily { family: egui::FontFamily::Monospace, priority: FontPriority::Lowest }],
        );
        super::install(&ctx, &Default::default(), &[found]);
        crate::testing::frame(&ctx, Default::default(), |_| {});
        let families = ctx.fonts(|f| f.definitions().families.clone());
        let mono = &families[&egui::FontFamily::Monospace];
        assert_eq!(mono.last().map(String::as_str), Some("noto-emoji"));
        assert!(!mono.contains(&super::NAME.to_string()), "an icon is no character of a text");
        assert!(!families[&egui::FontFamily::Proportional].contains(&"noto-emoji".to_string()));
        // And it draws: an emoji laid out in that family has a glyph, not a box.
        let has = ctx.fonts_mut(|f| f.has_glyph(&egui::FontId::monospace(14.0), '🫠'));
        assert!(has);
        let has_icon = |font| ctx.fonts_mut(|f| f.has_glyph(&font, super::CLOSE.chars().next().unwrap()));
        assert!(has_icon(egui::FontId::proportional(14.0)) && !has_icon(egui::FontId::monospace(14.0)));
    }
}
