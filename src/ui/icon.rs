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
/// `face` is the name the settings gave and the bytes somebody read for it —
/// `None` bytes for a name nothing answers to, which leaves the built-in font
/// in force rather than failing: the editor still has to be readable enough to
/// fix the typo. The read is the fs worker's (`FsRequest::ReadFont`), because
/// this runs on the frame the setting changed and the first rule has no
/// exception for a small read.
pub fn install(
    ctx: &egui::Context,
    face: Option<(&str, &std::sync::Arc<Vec<u8>>)>,
    found: &[egui::epaint::text::FontInsert],
) {
    let mut fonts = egui::FontDefinitions::default();

    // Ahead of the defaults, in both families: a font asked for by name is
    // the one to draw with, and anything it happens to be missing still falls
    // through to the fonts that ship with the editor.
    if let Some((name, bytes)) = face {
        let name = name.to_string();
        // The bytes the state holds, shared rather than copied: a large face
        // would otherwise sit in memory twice for as long as it is in use.
        let data = egui::FontData::from_blob(bytes.clone(), 0);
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
// again, and the only way to check a number without drawing it. Private-use
// area, so none of these can collide with a character a document contains.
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
/// The tab strip's scroll arrows: the right-hand one is `CHEVRON_RIGHT`.
pub const CHEVRON_LEFT: &str = "\u{e314}"; // keyboard_arrow_left
/// The mark on the status line's progress button: the arc of a circle that is
/// not closed, which is what every spinner ever drawn is. It is turned by the
/// button while something is running and left still when nothing is — the same
/// glyph either way, so there is no second icon to recognise.
pub const PROGRESS: &str = "\u{e9d0}"; // progress_activity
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
///
/// One artwork, not one per desktop theme. A mark that carries its own plate
/// is legible on a pale panel and a dark one alike, and a second file is a
/// second thing to keep in step for a difference nobody asked for — the
/// launcher's idea of light and dark is the launcher's.
const APP_SVG: &str = include_str!("../../assets/desktop/murci.svg");

/// How big the window icon is rasterised, in pixels. Twice the artwork's 64,
/// because a title bar on a scaled desktop asks for more than 64 and scaling a
/// bitmap up is what makes an icon look like a screenshot of an icon.
const APP_PX: usize = 128;

/// The icon every window wears, drawn from the SVG rather than from a bitmap
/// checked in beside it.
///
/// The artwork is rounded rectangles, ellipses and polygons — the three shapes
/// a flat mark is made of, and enough for a bat's face at the size an icon is
/// actually seen at — so this reads them out of the file and fills them in
/// order. No SVG
/// library, no build step, and no second copy of the icon to keep in step with
/// the first. Anything it cannot parse simply is not painted: a window with
/// the platform's default icon is a cosmetic loss, never a reason not to
/// start.
///
/// Rasterised once and handed out as an `Arc` after that: a second window
/// rebuilds its `ViewportBuilder` every frame, and painting the icon again for
/// each of those frames is work proportional to nothing at all.
pub fn app_icon() -> std::sync::Arc<egui::IconData> {
    static ICON: std::sync::OnceLock<std::sync::Arc<egui::IconData>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let scale = APP_PX as f32 / 64.0;
        let mut rgba = vec![0u8; APP_PX * APP_PX * 4];
        for shape in shapes(APP_SVG) {
            paint(&mut rgba, &shape, scale);
        }
        std::sync::Arc::new(egui::IconData {
            rgba,
            width: APP_PX as u32,
            height: APP_PX as u32,
        })
    })
    .clone()
}

/// One shape of the artwork and the colour it is filled with.
struct Shape {
    kind: Kind,
    fill: [u8; 3],
}

/// What the drawing is made of. Each answers two questions and nothing else:
/// which pixels it can possibly reach, and whether a point is inside it —
/// which is all filling one needs.
enum Kind {
    /// `x`, `y`, `w`, `h` and the corner radius.
    Rect(f32, f32, f32, f32, f32),
    /// Centre, then the two radii.
    Ellipse(f32, f32, f32, f32),
    /// The points, in order, closed by the last returning to the first.
    Poly(Vec<(f32, f32)>),
}

impl Kind {
    /// The box outside which nothing of this shape is drawn — so painting
    /// never walks the whole square for a mark a few points across.
    fn bounds(&self) -> (f32, f32, f32, f32) {
        match self {
            Kind::Rect(x, y, w, h, _) => (*x, *y, x + w, y + h),
            Kind::Ellipse(cx, cy, rx, ry) => (cx - rx, cy - ry, cx + rx, cy + ry),
            Kind::Poly(points) => points.iter().fold(
                (f32::MAX, f32::MAX, f32::MIN, f32::MIN),
                |(x0, y0, x1, y1), (x, y)| (x0.min(*x), y0.min(*y), x1.max(*x), y1.max(*y)),
            ),
        }
    }

    fn contains(&self, px: f32, py: f32) -> bool {
        match self {
            Kind::Rect(x, y, w, h, r) => inside(px, py, *x, *y, x + w, y + h, *r),
            Kind::Ellipse(cx, cy, rx, ry) => {
                if *rx <= 0.0 || *ry <= 0.0 {
                    return false;
                }
                let (dx, dy) = ((px - cx) / rx, (py - cy) / ry);
                dx * dx + dy * dy <= 1.0
            }
            // Even-odd: a ray to the right, counting the edges it crosses. It
            // is what makes a wing with a scalloped trailing edge one shape
            // rather than several.
            Kind::Poly(points) => {
                let mut inside = false;
                let mut j = points.len().wrapping_sub(1);
                for i in 0..points.len() {
                    let (xi, yi) = points[i];
                    let (xj, yj) = points[j];
                    if (yi > py) != (yj > py)
                        && px < (xj - xi) * (py - yi) / (yj - yi) + xi
                    {
                        inside = !inside;
                    }
                    j = i;
                }
                inside
            }
        }
    }
}

/// Every shape in the document, in the order they are drawn, each carrying the
/// fill it was given or the one its `<g>` hands down.
fn shapes(svg: &str) -> Vec<Shape> {
    let mut out = Vec::new();
    // The only inheritance this artwork uses: a group that names a colour for
    // the shapes inside it. It ends at `</g>`, which is the whole of the model.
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
        let Some((name, rest)) = tag.split_once(' ') else { continue };
        let Some(fill) = attr(rest, "fill").and_then(colour).or(group) else {
            continue;
        };
        let number = |name| attr(rest, name).and_then(|v| v.parse::<f32>().ok());
        let kind = match name {
            "rect" => {
                let (Some(w), Some(h)) = (number("width"), number("height")) else {
                    continue;
                };
                Kind::Rect(
                    number("x").unwrap_or(0.0),
                    number("y").unwrap_or(0.0),
                    w,
                    h,
                    number("rx").unwrap_or(0.0),
                )
            }
            "ellipse" => {
                let (Some(rx), Some(ry)) = (number("rx"), number("ry")) else {
                    continue;
                };
                Kind::Ellipse(
                    number("cx").unwrap_or(0.0),
                    number("cy").unwrap_or(0.0),
                    rx,
                    ry,
                )
            }
            "polygon" => {
                let Some(points) = attr(rest, "points") else { continue };
                let points: Vec<(f32, f32)> = points
                    .split_whitespace()
                    .filter_map(|pair| pair.split_once(','))
                    .filter_map(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)))
                    .collect();
                if points.len() < 3 {
                    continue;
                }
                Kind::Poly(points)
            }
            _ => continue,
        };
        out.push(Shape { kind, fill });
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

/// One shape, blended over what is already there.
///
/// Coverage is sampled on a 4×4 grid inside each pixel rather than computed
/// exactly: it is what gives the corners and the edges their smoothness, and at
/// sixteen points per pixel of a 128-pixel square it is a few hundred thousand
/// tests, once, at startup.
fn paint(rgba: &mut [u8], shape: &Shape, scale: f32) {
    let (x0, y0, x1, y1) = shape.kind.bounds();
    let (x0, y0, x1, y1) = (x0 * scale, y0 * scale, x1 * scale, y1 * scale);
    // Only the pixels the shape can reach, never the whole square.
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
                    if shape.kind.contains(px / scale, py / scale) {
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
                rgba[at + channel] = (under + (shape.fill[channel] as f32 - under) * a) as u8;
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
        super::install(&ctx, None, &[]);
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

    /// The icon the windows wear is the icon on disk: every shape in the file
    /// is read, and the artwork actually lands in the pixels.
    ///
    /// The parser here is three shapes wide on purpose and the SVG is edited by
    /// hand, so an element it cannot read is never an error — the shape is
    /// simply not painted, and the only place that shows is a window on
    /// somebody's desktop, which the ninth rule says not to go looking at.
    #[test]
    fn the_app_icon_is_the_svg_that_is_shipped() {
        let shapes = super::shapes(super::APP_SVG);
        let drawn = ["<rect", "<ellipse", "<polygon"]
            .iter()
            .map(|tag| super::APP_SVG.matches(tag).count())
            .sum::<usize>();
        assert_eq!(shapes.len(), drawn, "every shape in the file is painted");
        // The head is what the icon is: two ear polygons and the ellipse
        // between them, all in the one dark colour, and the rest is the plate
        // and the face drawn on it.
        let bat = super::colour("#1c2044").unwrap();
        assert_eq!(shapes.iter().filter(|s| s.fill == bat).count(), 3);

        let icon = super::app_icon();
        let at = |x: usize, y: usize| {
            let at = (y * super::APP_PX + x) * 4;
            &icon.rgba[at..at + 4]
        };
        // The plate, at the very edge of the square.
        assert_eq!(at(8, super::APP_PX / 2), [84, 96, 230, 255]);
        // A corner is rounded away, so nothing was painted there at all.
        assert_eq!(at(0, 0)[3], 0);
        // The brow, an ear and the inside of that ear, at twice the artwork's
        // coordinates: the ellipse, the polygon under it and the polygon over
        // it are each painted, and in that order.
        assert_eq!(at(64, 58)[..3], bat);
        assert_eq!(at(30, 50)[..3], bat);
        assert_eq!(at(36, 40)[..3], super::colour("#3b43a8").unwrap());
        // The muzzle sits on the face, and a fang on the muzzle — which is
        // two artwork points wide, so it is asked to be lighter rather than to
        // be exactly white.
        assert_eq!(at(64, 91)[..3], super::colour("#2b3168").unwrap());
        assert!(at(60, 104)[0] > at(64, 91)[0], "the fangs are on the muzzle");
        // And an eye is the one warm colour in the artwork.
        assert_eq!(at(48, 74)[..3], super::colour("#ffd166").unwrap());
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
    /// that asked for it and of no other, after the icons, so it can only ever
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
        super::install(&ctx, None, &[found]);
        crate::testing::frame(&ctx, Default::default(), |_| {});
        let families = ctx.fonts(|f| f.definitions().families.clone());
        let mono = &families[&egui::FontFamily::Monospace];
        assert_eq!(mono[mono.len() - 2..], [super::NAME.to_string(), "noto-emoji".to_string()]);
        assert!(!families[&egui::FontFamily::Proportional].contains(&"noto-emoji".to_string()));
        // And it draws: an emoji laid out in that family has a glyph, not a box.
        let has = ctx.fonts_mut(|f| f.has_glyph(&egui::FontId::monospace(14.0), '🫠'));
        assert!(has);
    }
}
