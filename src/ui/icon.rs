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
///
/// `make icons` refreshes it from the set it came from
/// (`google/material-design-icons`) and says whether anything moved; it is
/// compiled in, so an update is a rebuild and a commit rather than anything
/// the editor can do to itself. The codepoints below are that set's, and the
/// actively developed set — Material Symbols — renumbers all of them, so
/// moving to it would be a change to this file and not just to the font.
const FONT: &[u8] = include_bytes!("../../assets/fonts/MaterialIcons-Regular.ttf");

const NAME: &str = "material-icons";

/// Build the font set: the user's font first when they named one, then the
/// built-in ones, then the icon font as the last place either family looks.
///
/// Called at startup and again when `settings.json` names a different font.
/// Not per frame and not per settings reload that changed nothing else — it
/// rebuilds the glyph atlas, which is the most expensive thing the text layer
/// does, so `App` only calls it when the name actually changed.
///
/// `font` is a file in `<install>/user/fonts/`, or a path to one anywhere. A
/// name nothing answers to leaves the built-in font in force rather than
/// failing: the editor still has to be readable enough to fix the typo.
pub fn install(ctx: &egui::Context, font: &str) {
    let mut fonts = egui::FontDefinitions::default();

    // Ahead of the defaults, in both families: a font asked for by name is
    // the one to draw with, and anything it happens to be missing still falls
    // through to the fonts that ship with the editor.
    if let Some((name, data)) = load(font) {
        fonts
            .font_data
            .insert(name.clone(), std::sync::Arc::new(data));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, name.clone());
        }
    }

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

/// The named font's bytes: a file in the user's `fonts/` folder, else a path
/// taken as written. `None` for an empty name — the ordinary case of nobody
/// having asked for anything — and for a name that is not there, which is the
/// same thing as far as the screen is concerned.
fn load(font: &str) -> Option<(String, egui::FontData)> {
    let font = font.trim();
    if font.is_empty() {
        return None;
    }
    let in_folder = crate::user::fonts_dir().map(|d| d.join(font));
    let path = in_folder
        .filter(|p| p.is_file())
        .unwrap_or_else(|| std::path::PathBuf::from(font));
    let bytes = std::fs::read(&path).ok()?;
    Some((font.to_string(), egui::FontData::from_owned(bytes)))
}

// The codepoints, from the font's own `.codepoints` table. Private-use area,
// so none of these can collide with a character a document contains.
pub const CLOSE: &str = "\u{e5cd}";
/// The rest of the corner: a bar for minimize, an empty square for maximize,
/// and the two overlapping squares every desktop draws for "put it back". The
/// marks are the ones a title bar would have worn, since this is the title bar.
pub const MINIMIZE: &str = "\u{e931}";
pub const MAXIMIZE: &str = "\u{e3c6}";
pub const RESTORE: &str = "\u{e3e0}";
pub const ADD: &str = "\u{e145}";
pub const FOLDER: &str = "\u{e2c7}";
/// A folder standing open — a directory the tree has expanded.
pub const FOLDER_OPEN: &str = "\u{e2c8}";
/// A folder that is a symlink: marked on the folder itself, so a link needs no
/// second mark beside its name.
pub const FOLDER_LINK: &str = "\u{e617}";
/// The stack of folders on the button that lists the folders this editor knows.
pub const FOLDERS: &str = "\u{ebbd}";
/// One file in the tree, and one that is a symlink.
pub const FILE: &str = "\u{e873}";
pub const LINK: &str = "\u{e157}";
/// The handle you drag something by — the tab bar's grip.
pub const DRAG: &str = "\u{e945}";
pub const SEARCH: &str = "\u{e8b6}";
/// An arrow into a tray: the status line's offer to fetch a language server
/// this machine does not have.
pub const DOWNLOAD: &str = "\u{e2c4}";
pub const WARNING: &str = "\u{e002}";
pub const ERROR: &str = "\u{e000}";
/// What a switch in a menu wears: a box, ticked or empty. Both are drawn, never
/// one and a blank — an empty box says "this can be turned on", and a gap says
/// nothing at all.
pub const CHECK_BOX: &str = "\u{e834}";
pub const CHECK_BOX_BLANK: &str = "\u{e835}";
/// The branch the file's repository is on: one line splitting into two, which
/// is what a branch is.
pub const BRANCH: &str = "\u{e0b6}";
/// The same for one of a set, where turning this on turns the others off.
pub const RADIO_ON: &str = "\u{e837}";
pub const RADIO_OFF: &str = "\u{e836}";

/// What to draw beside a symbol in the list of what a file declares, and what
/// colour to draw it in.
///
/// The number is the protocol's `SymbolKind`, and the colour is the one the
/// *text* of that kind is drawn in — a function's icon is the colour functions
/// are in the file it came from, a string's the colour of strings. So the list
/// reads as the file does, and switching colour scheme moves both together
/// rather than leaving a palette of colours from the scheme before last.
///
/// Kinds nothing sensible maps to get the label glyph and the default colour,
/// which is a mark that says "something is here" without claiming to know
/// what. A server that invents a kind number is one of those.
pub fn symbol(kind: u32) -> (&'static str, crate::syntax::Style) {
    use crate::syntax::Style;
    match kind {
        1 => (FILE, Style::Default),                    // File
        2 => ("\u{e8f0}", Style::Namespace),            // Module      view_module
        3 => ("\u{e97a}", Style::Namespace),            // Namespace   account_tree
        4 => (FOLDER, Style::Namespace),                // Package
        5 => ("\u{e574}", Style::Type),                 // Class       category
        6 => ("\u{e24e}", Style::Function),             // Method      functions
        7 => ("\u{e892}", Style::Property),             // Property    label
        8 => ("\u{e892}", Style::Property),             // Field
        9 => ("\u{e24e}", Style::Constructor),          // Constructor
        10 => ("\u{e896}", Style::Type),                // Enum        list
        11 => ("\u{e87b}", Style::Type),                // Interface   extension
        12 => ("\u{e24e}", Style::Function),            // Function
        13 => ("\u{e86f}", Style::Variable),            // Variable    code
        14 => ("\u{e897}", Style::Constant),            // Constant    lock
        15 => ("\u{e262}", Style::String),              // String      text_fields
        16 => ("\u{e3fc}", Style::Number),              // Number      looks_one
        17 => ("\u{e836}", Style::Keyword),             // Boolean     radio_button
        18 => ("\u{e896}", Style::Type),                // Array
        19 => ("\u{e1bd}", Style::Type),                // Object      widgets
        20 => ("\u{e892}", Style::Property),            // Key
        21 => ("\u{e836}", Style::Keyword),             // Null
        22 => ("\u{e892}", Style::Constant),            // EnumMember
        23 => ("\u{e574}", Style::Type),                // Struct
        24 => ("\u{e87b}", Style::Function),            // Event
        25 => ("\u{e8b8}", Style::Operator),            // Operator    settings
        26 => ("\u{e86f}", Style::Type),                // TypeParameter
        _ => ("\u{e892}", Style::Default),
    }
}

// ---------------------------------------------------------------------------
// The application icon, for the windows themselves.
// ---------------------------------------------------------------------------

/// The same file the desktop entry installs, compiled in: one icon, so the
/// window in the task switcher and the launcher entry cannot drift apart.
///
/// It is the light artwork, because that is what an icon is seen against: a
/// task bar, a launcher grid and a title bar are pale on most desktops, and a
/// near-black plate there reads as a hole rather than as a mark. The dark
/// plate is still shipped, as `text-editor-dark.svg` beside it, for a desktop
/// whose panels are dark — it is a `.desktop` entry pointing at the other
/// file, not a setting here, since the launcher's icon is the launcher's.
const APP_SVG: &str = include_str!("../../assets/desktop/text-editor.svg");

/// How big the window icon is rasterised, in pixels. Twice the artwork's 64,
/// because a title bar on a scaled desktop asks for more than 64 and scaling a
/// bitmap up is what makes an icon look like a screenshot of an icon.
const APP_PX: usize = 128;

/// The icon every window wears, drawn from the SVG rather than from a bitmap
/// checked in beside it.
///
/// The artwork is rounded rectangles and nothing else, so this reads the rects
/// out of it and paints them in order — no SVG library, no build step, and no
/// second copy of the icon to keep in step with the first. Anything it cannot
/// parse simply is not painted: a window with the platform's default icon is a
/// cosmetic loss, never a reason not to start.
/// Rasterised once and handed out as an `Arc` after that: a second window
/// rebuilds its `ViewportBuilder` every frame, and painting the icon again for
/// each of those frames is work proportional to nothing at all.
pub fn app_icon() -> std::sync::Arc<egui::IconData> {
    static ICON: std::sync::OnceLock<std::sync::Arc<egui::IconData>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let scale = APP_PX as f32 / 64.0;
        let mut rgba = vec![0u8; APP_PX * APP_PX * 4];
        for rect in rects(APP_SVG) {
            paint(&mut rgba, &rect, scale);
        }
        std::sync::Arc::new(egui::IconData {
            rgba,
            width: APP_PX as u32,
            height: APP_PX as u32,
        })
    })
    .clone()
}

struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    fill: [u8; 3],
}

/// Every `<rect>` in the document, in the order they are drawn, each carrying
/// the fill it was given or the one its `<g>` hands down.
fn rects(svg: &str) -> Vec<Rect> {
    let mut out = Vec::new();
    // The only inheritance this artwork uses: a group that names a colour for
    // the rects inside it. It ends at `</g>`, which is the whole of the model.
    let mut group: Option<[u8; 3]> = None;
    for tag in svg.split('<').skip(1) {
        if let Some(rest) = tag.strip_prefix("g ") {
            group = attr(rest, "fill").and_then(colour);
            continue;
        }
        if tag.starts_with("/g") {
            group = None;
            continue;
        }
        let Some(rest) = tag.strip_prefix("rect ") else { continue };
        let Some(fill) = attr(rest, "fill").and_then(colour).or(group) else {
            continue;
        };
        let number = |name| attr(rest, name).and_then(|v| v.parse::<f32>().ok());
        let (Some(w), Some(h)) = (number("width"), number("height")) else {
            continue;
        };
        out.push(Rect {
            x: number("x").unwrap_or(0.0),
            y: number("y").unwrap_or(0.0),
            w,
            h,
            r: number("rx").unwrap_or(0.0),
            fill,
        });
    }
    out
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

fn colour(value: &str) -> Option<[u8; 3]> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// One rounded rectangle, blended over what is already there.
///
/// Coverage is sampled on a 4×4 grid inside each pixel rather than computed
/// exactly: it is what gives the corners and the edges their smoothness, and at
/// sixteen points per pixel of a 128-pixel square it is a few hundred thousand
/// tests, once, at startup.
fn paint(rgba: &mut [u8], rect: &Rect, scale: f32) {
    let (x0, y0) = (rect.x * scale, rect.y * scale);
    let (x1, y1) = (x0 + rect.w * scale, y0 + rect.h * scale);
    let r = rect.r * scale;
    // Only the pixels the rectangle can reach, never the whole square.
    let first_col = (x0.floor().max(0.0)) as usize;
    let last_col = (x1.ceil().min(APP_PX as f32)) as usize;
    let first_row = (y0.floor().max(0.0)) as usize;
    let last_row = (y1.ceil().min(APP_PX as f32)) as usize;
    const N: usize = 4;
    for row in first_row..last_row {
        for col in first_col..last_col {
            let mut hits = 0;
            for sy in 0..N {
                for sx in 0..N {
                    let px = col as f32 + (sx as f32 + 0.5) / N as f32;
                    let py = row as f32 + (sy as f32 + 0.5) / N as f32;
                    if inside(px, py, x0, y0, x1, y1, r) {
                        hits += 1;
                    }
                }
            }
            if hits == 0 {
                continue;
            }
            let a = hits as f32 / (N * N) as f32;
            let at = (row * APP_PX + col) * 4;
            for channel in 0..3 {
                let under = rgba[at + channel] as f32;
                rgba[at + channel] = (under + (rect.fill[channel] as f32 - under) * a) as u8;
            }
            let under = rgba[at + 3] as f32;
            rgba[at + 3] = (under + (255.0 - under) * a) as u8;
        }
    }
}

fn inside(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> bool {
    if px < x0 || px > x1 || py < y0 || py > y1 {
        return false;
    }
    // Outside the corner boxes there is nothing to round.
    let dx = (x0 + r - px).max(px - (x1 - r)).max(0.0);
    let dy = (y0 + r - py).max(py - (y1 - r)).max(0.0);
    dx * dx + dy * dy <= r * r
}

#[cfg(test)]
mod tests {
    /// The icon the windows wear is the icon on disk: every rectangle in the
    /// file is read, and the artwork actually lands in the pixels.
    #[test]
    fn the_app_icon_is_the_svg_that_is_shipped() {
        let rects = super::rects(super::APP_SVG);
        assert_eq!(
            rects.len(),
            super::APP_SVG.matches("<rect").count(),
            "every rect in the file is painted"
        );
        // The three inside the `<g>` are the ones with no fill of their own.
        assert!(rects.iter().all(|r| r.fill != [0, 0, 0] || r.w == 0.0));

        let icon = super::app_icon();
        let at = |x: usize, y: usize| {
            let at = (y * super::APP_PX + x) * 4;
            &icon.rgba[at..at + 4]
        };
        // The middle of the plate is the plate's colour, opaque.
        assert_eq!(at(super::APP_PX / 2, super::APP_PX - 12), [251, 251, 252, 255]);
        // A corner is rounded away, so nothing was painted there at all.
        assert_eq!(at(0, 0)[3], 0);
        // And the top line of "code" is the colour the file gives it.
        assert_eq!(at(70, 31)[..3], [166, 38, 164]);
    }
}
