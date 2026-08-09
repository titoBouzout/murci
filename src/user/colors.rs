//! `theme/colors.json`: what the *editor* is drawn in — the sidebar, the tab
//! strip, the caret, the band under the line you are on, the hairlines between
//! one section and the next.
//!
//! Not the colours of the code. Those are a scheme in `syntaxes-colors/`, and
//! keeping the two apart is the whole reason this file exists: "colour scheme"
//! used to mean both, so picking one recoloured the window as a side effect of
//! asking for different strings and keywords.
//!
//! **The defaults come from the syntax colours in force.** A window nobody has
//! said anything to takes its background, its text, its caret and its
//! selection from the scheme, and shades the chrome around them — so choosing
//! Solarized Light gives a light window, and choosing Dracula gives a dark one,
//! without anybody editing this file. What is *in* the file is the window's
//! own answer, and a read of a scheme can never take that back: the eighth
//! rule, for the colours.
//!
//! It is a window's, like `theme.json` and for the same reason — but unlike
//! `theme.json` and `settings.json`, nothing in the editor ever *writes* it.
//! No chord, menu or drag changes a colour, so a window's colours are exactly
//! what its scheme and this file come to, there is no answer of a window's own
//! that a read could take back, and there is nothing to rebase. If a way to
//! pick a colour from inside the editor is ever added, that stops being true
//! and this file joins the two that are written back once a frame.

use egui::Color32;
use serde::Serialize;

use super::syntax_colors::SyntaxColors;

pub const DEFAULT_COLORS: &str = include_str!("../../assets/theme/colors.json");

/// One colour of the interface: the name it goes by in the file, the field it
/// lands in, and the line that says what it paints.
///
/// Written once, as a table, because everything about a colour has to be said
/// four times otherwise — reading it, writing it, documenting it and deriving
/// it — and three lists that must agree is two lists that will not.
macro_rules! colors {
    ($($field:ident = $name:literal, $doc:literal;)*) => {
        /// The colours of the interface. Cloned per window: a window wears its
        /// own, and the cheapest way to give it some is a copy.
        #[derive(Clone, Debug, PartialEq)]
        pub struct Colors {
            $(pub $field: Color32,)*
        }

        impl Colors {
            /// Every colour by name, in the order the file lists them, with
            /// the line each one is written under.
            pub const DOCS: &'static [(&'static str, &'static str)] = &[
                $(($name, $doc),)*
            ];

            fn field_mut(&mut self, name: &str) -> Option<&mut Color32> {
                match name {
                    $($name => Some(&mut self.$field),)*
                    _ => None,
                }
            }

            /// The inverse of `set`, and only the file writer needs it —
            /// nothing at runtime asks for a colour by name, it asks for the
            /// field.
            #[cfg(test)]
            pub fn color(&self, name: &str) -> Option<Color32> {
                match name {
                    $($name => Some(self.$field),)*
                    _ => None,
                }
            }

        }

        impl Serialize for Colors {
            /// A flat object of `name: "#rrggbb"`, in the order above. The
            /// same shape a person hand-editing the file writes.
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                use serde::ser::SerializeMap;
                let mut map = s.serialize_map(Some(Colors::DOCS.len()))?;
                $(map.serialize_entry($name, &to_hex(self.$field))?;)*
                map.end()
            }
        }
    };
}

colors! {
    bg = "bg", "Behind the text of a document.";
    chrome = "chrome", "Behind the shell: menus, dialogs, the status line.";
    chrome_active = "chrome_active", "The same, for the piece of chrome under the pointer or in force.";
    sidebar = "sidebar", "Behind the sidebar: darker than the document, so the panel beside the text reads as being behind it rather than as more of it.";
    tabbar = "tabbar", "Behind the tab strip, and behind the strip in the sidebar that holds the window's buttons: darker than the document, so the tab in force reads as sitting on the bar rather than in it.";
    tooltip = "tooltip", "Behind a tooltip: the chrome, a shade lighter, so it reads as being above the window.";
    border = "border", "The hairline between one section and the next.";
    text = "text", "Ordinary text, in the document and in the chrome.";
    text_dim = "text_dim", "Text that is there for reference rather than to be read.";
    accent = "accent", "What marks the thing in force: the active tab, the picked row.";
    gutter = "gutter", "Behind the line numbers.";
    gutter_text = "gutter_text", "A line number.";
    gutter_text_active = "gutter_text_active", "The line number of a line a caret is on.";
    current_line = "current_line", "The band across the line a caret is on.";
    selection = "selection", "Behind selected text.";
    cursor = "cursor", "The caret itself.";
    bracket_match = "bracket_match", "Behind the bracket the caret is touching, and behind the one that closes it.";
    error = "error", "An error, wherever one is shown.";
    warning = "warning", "A warning.";
    info = "info", "An informational diagnostic.";
    hint = "hint", "A hint — the quietest of the four.";
    indent_guide = "indent_guide", "The hairline down each level of indentation.";
    whitespace = "whitespace", "The dot standing in for a space and the arrow for a tab, while those are shown.";
    invisible = "invisible", "The name a character with no glyph of its own is drawn under, like a zero-width space.";
    spelling = "spelling", "The dotted mark under a word the prose checker cannot spell.";
    grammar = "grammar", "The same, for a matter of grammar, style or punctuation rather than spelling.";
    occurrence = "occurrence", "The line under the other places the name the caret is in is used.";
    tag_match = "tag_match", "The line under the tag name the caret is in and under the name of the tag that answers it.";
}

impl Default for Colors {
    /// The colours of the default syntax scheme, shaded. There is no palette
    /// written down here at all: every colour in the interface is either the
    /// scheme's own or a shade of it, so the two halves of the screen cannot
    /// end up from different centuries.
    fn default() -> Colors {
        Colors::from_syntax(&SyntaxColors::default())
    }
}

impl Colors {
    /// What a window wears when nobody has said otherwise: the scheme's
    /// background, foreground, caret and selection, and the chrome shaded off
    /// them.
    ///
    /// "Shaded off them" rather than "a palette of our own" is what makes
    /// thirty-odd schemes usable without thirty-odd interface palettes to go
    /// with them: `away` moves towards black on a dark scheme and towards
    /// white on a light one, so the sidebar is behind the document either way
    /// and the same numbers work for both.
    pub fn from_syntax(syntax: &SyntaxColors) -> Colors {
        let bg = syntax.background;
        let fg = syntax.foreground;
        // What the scheme says about the view, where it says anything. Most
        // schemes name a caret, a selection and a banded line; about half name
        // a line-number colour; a handful name an accent, a misspelling or an
        // indent guide. Everything unnamed is a shade of the two above, which
        // is what makes thirty-odd schemes usable without thirty-odd interface
        // palettes to go with them.
        let gutter_text = syntax.gutter_foreground.unwrap_or(toward(bg, fg, 0.32));
        Colors {
            bg,
            chrome: toward(bg, fg, 0.06),
            chrome_active: toward(bg, fg, 0.13),
            sidebar: away(bg, 0.08),
            tabbar: away(bg, 0.14),
            tooltip: toward(bg, fg, 0.22),
            border: away(bg, 0.28),
            text: fg,
            text_dim: toward(bg, fg, 0.55),
            // The scheme's own, or the colour it draws function names in:
            // every scheme has one, it is never the foreground, and it is what
            // the eye already reads as "a name that matters" in that palette.
            accent: syntax
                .accent
                .unwrap_or_else(|| syntax.of_named("entity.name.function")),
            // The page, not the scheme's `gutter`. The strip of line numbers
            // here is part of the document — it casts a shadow onto the text
            // rather than being ruled off from it — so a second background
            // colour behind it would be a grey column down the window. Half
            // the schemes name one anyway, and several name a grey that has
            // nothing to do with their own background.
            gutter: bg,
            gutter_text,
            gutter_text_active: mix(gutter_text, fg, 0.75),
            current_line: syntax.line_highlight.unwrap_or(toward(bg, fg, 0.05)),
            selection: syntax.selection.unwrap_or(toward(bg, fg, 0.20)),
            cursor: syntax.caret.unwrap_or(fg),
            bracket_match: mix(syntax.selection.unwrap_or(toward(bg, fg, 0.20)), fg, 0.25),
            // The four severities are not the scheme's to say — a diagnostic
            // means the same thing in every palette, and the colours that say
            // it are the ones everything else on the desktop uses. They are
            // pulled towards the background so they sit in the picture.
            error: settle(bg, Color32::from_rgb(0xe0, 0x6c, 0x75)),
            warning: settle(bg, Color32::from_rgb(0xe5, 0xc0, 0x7b)),
            info: settle(bg, Color32::from_rgb(0x61, 0xaf, 0xef)),
            hint: toward(bg, fg, 0.55),
            indent_guide: syntax.guide.unwrap_or(toward(bg, fg, 0.22)),
            whitespace: toward(bg, fg, 0.35),
            invisible: settle(bg, Color32::from_rgb(0xb9, 0x7d, 0x4a)),
            // What Sublime marks a misspelled word with is what the prose
            // checker underlines here: the same mark, under the same word.
            spelling: syntax
                .misspelling
                .unwrap_or_else(|| settle(bg, Color32::from_rgb(0xb0, 0x7c, 0xd8))),
            grammar: settle(bg, Color32::from_rgb(0x5c, 0xa8, 0x9e)),
            occurrence: settle(bg, Color32::from_rgb(0xa6, 0xe2, 0x2e)),
            tag_match: syntax
                .tags
                .unwrap_or_else(|| settle(bg, Color32::from_rgb(0x6f, 0xc3, 0xdf))),
        }
    }

    /// Set one colour by name. `false` for a name nothing answers to, which
    /// the loader reports rather than obeys.
    pub fn set(&mut self, name: &str, color: Color32) -> bool {
        match self.field_mut(name) {
            Some(field) => {
                *field = color;
                true
            }
            None => false,
        }
    }

    /// The defaults for these syntax colours, with the user's file on top.
    /// The rules of the file, over what is here. Split from reading it because
    /// every window is dressed from the same file, and a complaint about it is
    /// worth making once rather than once per window.
    pub fn with(&mut self, rules: &[(String, Color32)]) {
        for (name, color) in rules {
            self.set(name, *color);
        }
    }

    /// Every colour under the line that says what it paints — but only the
    /// ones this window disagrees with `base` about are *set*. The rest are
    /// written commented out, at the value they currently have.
    ///
    /// That is what keeps the file sparse without keeping it secret. A file
    /// naming all twenty-eight colours would answer for all of them, and
    /// picking a light scheme would leave the sidebar dark — the derivation in
    /// `from_syntax` only reaches the colours nobody has spoken about. So the
    /// file says what you said, and shows you what you did not, ready to
    /// uncomment.
    #[cfg(test)]
    pub fn to_jsonc(&self, base: &Colors) -> String {
        let mut out = String::from(HEADER);
        out.push_str("{\n");
        for (index, (name, doc)) in Colors::DOCS.iter().enumerate() {
            let mine = self.color(name).unwrap_or(Color32::BLACK);
            let theirs = base.color(name).unwrap_or(Color32::BLACK);
            out.push_str(&format!("  // {doc}\n"));
            let entry = format!("  {name:?}: {:?},", to_hex(mine));
            match mine == theirs {
                true => out.push_str(&format!("  //{}\n", entry.trim_end_matches(',').trim_start())),
                false => out.push_str(&format!("{entry}\n")),
            }
            if index + 1 < Colors::DOCS.len() {
                out.push('\n');
            }
        }
        out.push_str("}\n");
        out
    }
}

/// What the file says about itself before it says anything else.
#[cfg(test)]
const HEADER: &str = "\
// The colours of the editor — the sidebar, the tab strip, the caret, the band
// under the line you are on. The colours of the *code* are a scheme in
// `syntaxes-colors/`, picked with `syntax_colors` in `settings/editor.json`.
//
// Everything here is commented out, and everything commented out is taken
// from that scheme instead: a light scheme gives a light window and a dark one
// a dark window, with nothing to keep in step by hand. Uncomment a line to
// pin that one colour whatever the scheme says. The values shown are the ones
// in force.
";


/// What `colors.json` says, and what is wrong with it.
///
/// What went wrong is reported rather than swallowed: a file that will not
/// parse, a name nothing answers to, a value that is not a colour. Serde
/// would drop an unknown key in silence, which is the worst possible answer
/// to a typo — you change `sidbar` and nothing moves and nothing is said.
pub fn read() -> (Vec<(String, Color32)>, Vec<String>) {
    let Some(path) = super::colors_path() else {
        return (Vec::new(), Vec::new());
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return (Vec::new(), Vec::new());
    };
    rules(&text)
}

/// The same, out of text already in hand.
pub fn rules(text: &str) -> (Vec<(String, Color32)>, Vec<String>) {
    let mut out = Vec::new();
    let mut errors = Vec::new();
    let map: std::collections::BTreeMap<String, String> = match super::jsonc::from_str(text) {
        Ok(map) => map,
        Err(err) => {
            errors.push(format!("colors.json: {err}"));
            return (out, errors);
        }
    };
    for (key, value) in map {
        let Some(color) = parse(&value) else {
            errors.push(format!("colors.json: `{key}` is not a colour: {value}"));
            continue;
        };
        if !Colors::DOCS.iter().any(|(name, _)| *name == key) {
            errors.push(format!("colors.json: nothing is called `{key}`"));
            continue;
        }
        out.push((key, color));
    }
    (out, errors)
}

/// A step from `base` towards `other`.
fn mix(base: Color32, other: Color32, t: f32) -> Color32 {
    let lerp = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(
        lerp(base.r(), other.r()),
        lerp(base.g(), other.g()),
        lerp(base.b(), other.b()),
    )
}

/// A step from the background towards the text: lighter on a dark scheme,
/// darker on a light one, without either having to be asked which it is.
fn toward(bg: Color32, fg: Color32, t: f32) -> Color32 {
    mix(bg, fg, t)
}

/// A step into the shade — darker than the background whichever way round the
/// scheme is, which is what puts the sidebar and the tab strip *behind* the
/// document. A light editor shades its panels down too: every window on every
/// desktop does, because "behind" is what less light means to an eye.
///
/// The step has a floor, and it is the floor that matters. A *fraction* of the
/// background is a fine step on a page that has some light in it and no step
/// at all on one that has not: a tenth off `#191919` is two points, which
/// nobody can see, and off `#000000` it is nothing whatsoever — the sidebar,
/// the tab strip and every hairline in the window would be exactly the page.
/// Two of the schemes compiled in are that dark. So the step is at least a
/// fixed number of points, and where there is not that much light to take it
/// is added instead: what matters is that the panel is not the page, not which
/// side of it it is on.
fn away(bg: Color32, t: f32) -> Color32 {
    let lowest = bg.r().min(bg.g()).min(bg.b()) as f32;
    let step = (lowest * t).max(t * 64.0).round();
    let shift = |c: u8| match lowest >= step {
        true => (c as f32 - step).max(0.0) as u8,
        false => (c as f32 + step).min(255.0) as u8,
    };
    Color32::from_rgb(shift(bg.r()), shift(bg.g()), shift(bg.b()))
}

/// A fixed colour, pulled far enough towards the background to belong to this
/// scheme rather than to sit on top of it.
fn settle(bg: Color32, color: Color32) -> Color32 {
    match luminance(bg) > 0.5 {
        // On a light scheme the mid-tones are too pale to read, so they are
        // darkened instead of lightened.
        true => mix(color, Color32::BLACK, 0.28),
        false => color,
    }
}

fn luminance(c: Color32) -> f32 {
    (0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32) / 255.0
}

/// `#rgb`, `#rrggbb` or `#rrggbbaa`. The leading `#` is optional, because half
/// the palettes on the internet are written without it.
pub fn parse(text: &str) -> Option<Color32> {
    let hex = text.trim().trim_start_matches('#');
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    let short = |at: usize| u8::from_str_radix(&hex[at..at + 1], 16).ok().map(|v| v * 17);
    match hex.len() {
        3 => Some(Color32::from_rgb(short(0)?, short(1)?, short(2)?)),
        6 => Some(Color32::from_rgb(byte(0)?, byte(2)?, byte(4)?)),
        8 => Some(Color32::from_rgba_unmultiplied(
            byte(0)?,
            byte(2)?,
            byte(4)?,
            byte(6)?,
        )),
        _ => None,
    }
}

pub fn to_hex(color: Color32) -> String {
    let [r, g, b, a] = color.to_array();
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_parse_in_every_spelling() {
        assert_eq!(parse("#1e2024"), Some(Color32::from_rgb(30, 32, 36)));
        assert_eq!(parse("1e2024"), Some(Color32::from_rgb(30, 32, 36)));
        assert_eq!(parse("#fff"), Some(Color32::from_rgb(255, 255, 255)));
        assert_eq!(
            parse("#00000080"),
            Some(Color32::from_rgba_unmultiplied(0, 0, 0, 128))
        );
        assert_eq!(parse("nope"), None);
        assert_eq!(parse("#12345"), None);
    }

    /// Every colour is described, nothing twice, nothing that does not exist.
    #[test]
    fn every_color_is_documented() {
        super::super::assert_documented(&Colors::default(), Colors::DOCS);
    }

    /// The template *is* what a window with nothing to say would write, from
    /// the same function — so the file the user is handed cannot drift from
    /// what the editor does.
    #[test]
    fn the_template_is_what_we_would_write() {
        let base = Colors::default();
        super::super::expect_asset(
            "assets/theme/colors.json",
            DEFAULT_COLORS,
            &base.to_jsonc(&base),
        );
    }

    /// And it says nothing, so a fresh install follows the scheme.
    #[test]
    fn the_template_pins_nothing() {
        let mut colors = Colors::from_syntax(&SyntaxColors::load("Solarized (light)", 0).0);
        let light = colors.clone();
        let (named, errors) = rules(DEFAULT_COLORS);
        assert!(errors.is_empty(), "{errors:?}");
        colors.with(&named);
        assert_eq!(colors, light, "the template overrode the scheme");
    }

    /// A light scheme has to bring a light window with it, or picking one
    /// leaves white code on a black sidebar.
    #[test]
    fn the_chrome_follows_the_scheme_into_the_light() {
        let (light, _) = SyntaxColors::load("Solarized (light)", 0);
        let light = Colors::from_syntax(&light);
        assert!(luminance(light.bg) > 0.5, "a light scheme is a light window");
        assert!(
            luminance(light.text) < luminance(light.bg),
            "the text has to be darker than the page"
        );
        // The sidebar sits behind the document either way round.
        assert!(luminance(light.sidebar) < luminance(light.bg));

        let (dark, _) = SyntaxColors::load("Dracula", 0);
        let dark = Colors::from_syntax(&dark);
        assert!(luminance(dark.bg) < 0.5);
        assert!(luminance(dark.text) > luminance(dark.bg));
        assert!(luminance(dark.sidebar) < luminance(dark.bg));
    }

    /// What a scheme says about the view is used, not approximated: the caret
    /// it names is the caret, the band it names is the band.
    #[test]
    fn what_the_scheme_says_about_the_view_is_what_is_drawn() {
        let (two_dark, _) = SyntaxColors::load("TwoDark", 0);
        let colors = Colors::from_syntax(&two_dark);
        assert_eq!(colors.cursor, two_dark.caret.expect("a caret"));
        assert_eq!(colors.selection, two_dark.selection.expect("a selection"));
        assert_eq!(
            colors.current_line,
            two_dark.line_highlight.expect("a banded line")
        );
        assert_eq!(
            colors.gutter_text,
            two_dark.gutter_foreground.expect("a line-number colour")
        );
        // The one it does *not* say: the strip of line numbers is part of the
        // page here, whatever a scheme's own `gutter` is.
        assert_eq!(colors.gutter, colors.bg);
    }

    /// And where it says nothing, the answer is a shade of what it does say —
    /// never a colour out of a palette of ours, which would belong to a
    /// different scheme.
    #[test]
    fn what_a_scheme_leaves_out_is_shaded_from_what_it_says() {
        // Around half the schemes name no line-number colour; the derived one
        // has to be legible on that scheme's page and dimmer than its text.
        let quiet = super::super::syntax_colors::list()
            .into_iter()
            .map(|entry| SyntaxColors::load(&entry.name, 0).0)
            .find(|scheme| scheme.gutter_foreground.is_none())
            .expect("a scheme that says nothing about line numbers");
        let colors = Colors::from_syntax(&quiet);
        let (bg, fg, gutter) = (
            luminance(colors.bg),
            luminance(colors.text),
            luminance(colors.gutter_text),
        );
        let between = (gutter - bg).abs() > 0.02 && (gutter - fg).abs() > 0.02;
        assert!(
            between && (gutter - bg).abs() < (fg - bg).abs(),
            "{}: a line number at {gutter} between page {bg} and text {fg}",
            quiet.name
        );
    }

    /// A window has to have a shape in every scheme there is: the sidebar
    /// behind the document, the tab strip behind that, and a hairline you can
    /// see between them. Two of the schemes compiled in are on all but pure
    /// black, where a step *down* is not available — and a flat black window
    /// with no sidebar and no borders is what this catches.
    #[test]
    fn every_scheme_leaves_a_window_with_a_shape_in_it() {
        let apart = |a: Color32, b: Color32| {
            let d = |x: u8, y: u8| (x as i32 - y as i32).abs();
            d(a.r(), b.r()).max(d(a.g(), b.g())).max(d(a.b(), b.b()))
        };
        for entry in crate::user::syntax_colors::list() {
            let (syntax, _) = SyntaxColors::load(&entry.name, 0);
            let c = Colors::from_syntax(&syntax);
            for (what, color, from, wanted) in [
                ("sidebar", c.sidebar, c.bg, 4),
                ("tabbar", c.tabbar, c.bg, 7),
                ("border", c.border, c.bg, 14),
                ("chrome", c.chrome, c.bg, 3),
                ("the tab strip from the sidebar", c.tabbar, c.sidebar, 3),
                ("the text", c.text, c.bg, 40),
                ("a line number", c.gutter_text, c.bg, 20),
            ] {
                assert!(
                    apart(color, from) >= wanted,
                    "{}: {what} is {} against {}",
                    entry.name,
                    to_hex(color),
                    to_hex(from)
                );
            }
        }
    }

    /// A hand-edited file says what it says, and a typo in it is reported
    /// rather than dropped.
    #[test]
    fn a_file_names_colours_and_a_typo_is_reported() {
        let (named, errors) = rules(
            "{ \"bg\": \"#102030\", \"sidbar\": \"#000\", \"border\": \"nope\" }",
        );
        let mut colors = Colors::default();
        colors.with(&named);
        assert_eq!(colors.bg, Color32::from_rgb(0x10, 0x20, 0x30));
        assert_eq!(errors.len(), 2, "{errors:?}");
    }
}


