//! A scheme's `globals`: the editing area — page, caret, selection, gutter,
//! guides, brackets — under Sublime's names, with Sublime's answer for each
//! one a scheme leaves out (measured by `make oracle`, see
//! `tools/sublime-oracle/probes/scheme-answers.json`).

use std::collections::BTreeMap;

use egui::Color32;
use serde_json::Value;

use super::expr::{Eval, over};

/// How a bracket or a tag answering the caret's is marked:
/// `brackets_options` and `tags_options`.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Marks {
    pub underline: Underline,
    pub foreground: bool,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Underline {
    #[default]
    None,
    Plain,
    Stippled,
    Squiggly,
}

/// How a corner is drawn: `selection_corner_style`, `block_caret_corner_style`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Corner {
    #[default]
    Square,
    Round,
    Cut,
}

impl Corner {
    pub const NAMES: [&'static str; 3] = ["square", "round", "cut"];

    fn parse(text: &str) -> Option<Corner> {
        [Corner::Square, Corner::Round, Corner::Cut].into_iter().zip(Corner::NAMES).find(|(_, name)| *name == text).map(|(corner, _)| corner)
    }
}

/// How round one is where a scheme says only that it is.
const RADIUS: f32 = 3.0;

impl Marks {
    fn parse(text: &str) -> Result<Marks, String> {
        let mut marks = Marks::default();
        for word in text.split_whitespace() {
            match word {
                "underline" => marks.underline = Underline::Plain,
                "stippled_underline" => marks.underline = Underline::Stippled,
                "squiggly_underline" => marks.underline = Underline::Squiggly,
                "foreground" => marks.foreground = true,
                "bold" => marks.bold = true,
                "italic" => marks.italic = true,
                _ => return Err(format!("`{word}` is not a way to mark one")),
            }
        }
        Ok(marks)
    }

    fn text(&self) -> String {
        let mut words = Vec::new();
        match self.underline {
            Underline::None => {}
            Underline::Plain => words.push("underline"),
            Underline::Stippled => words.push("stippled_underline"),
            Underline::Squiggly => words.push("squiggly_underline"),
        }
        for (on, word) in [(self.foreground, "foreground"), (self.bold, "bold"), (self.italic, "italic")] {
            if on {
                words.push(word);
            }
        }
        words.join(" ")
    }
}

/// A light page shows less of a change than a dark one, and one that is black
/// can only be told from by what is lighter.
fn darker(page: Color32) -> Color32 {
    let light = egui::Rgba::from(page).intensity();
    match page.r().max(page.g()).max(page.b()) {
        0..16 => page.lerp_to_gamma(Color32::WHITE, 0.08),
        _ if light > 0.3 => page.lerp_to_gamma(Color32::BLACK, 0.06),
        _ => page.lerp_to_gamma(Color32::BLACK, 0.25),
    }
}

/// What a global is written as on the page and back to the file.
trait Written {
    fn written(&self) -> Value;
}

impl Written for Color32 {
    fn written(&self) -> Value {
        Value::String(crate::user::colors::to_hex(*self))
    }
}

impl Written for Marks {
    fn written(&self) -> Value {
        Value::String(self.text())
    }
}

impl Written for Corner {
    fn written(&self) -> Value {
        Value::String(Corner::NAMES[*self as usize].to_string())
    }
}

impl Written for f32 {
    fn written(&self) -> Value {
        serde_json::json!(*self as f64)
    }
}

macro_rules! globals {
    ($($field:ident: $ty:ty, $doc:literal;)*) => {
        /// The globals the editor draws, every one answered.
        #[derive(Clone, Debug, PartialEq)]
        pub struct Globals {
            $(pub $field: $ty,)*
        }

        impl Globals {
            /// Every global by name, in the order the page lists them.
            pub const DOCS: &'static [(&'static str, &'static str)] = &[
                $((stringify!($field), $doc),)*
            ];

            /// Each global as the file writes it.
            pub fn written(&self) -> Value {
                let mut map = serde_json::Map::new();
                $(map.insert(stringify!($field).to_string(), Written::written(&self.$field));)*
                Value::Object(map)
            }

            /// As they are in a popup, which has to be told from the page it
            /// lies on: that page, a notch darker.
            pub fn in_popup(&self) -> Globals {
                Globals { background: darker(self.background), ..self.clone() }
            }
        }
    };
}

globals! {
    background: Color32, "Background of the document.";
    foreground: Color32, "Text the color scheme gives no other color.";
    caret: Color32, "Caret.";
    block_caret: Color32, "Caret when its style is a block. Falls back to `selection`, as in Sublime Text.";
    block_caret_border: Color32, "Outline of a block caret. Falls back to `caret`, half as solid.";
    block_caret_corner_style: Corner, "Corners of a block caret: `square`, `round` or `cut`.";
    block_caret_corner_radius: f32, "Size of those corners.";
    line_highlight: Color32, "Background of the line the caret is on.";
    invisibles: Color32, "Dots and arrows that stand for spaces and tabs, when shown.";
    misspelling: Color32, "Wavy line under misspelled words.";
    fold_marker: Color32, "Mark at the end of a line whose block is folded.";
    minimap_border: Color32, "Outline of what the minimap says is on screen. Transparent draws it in the interface's accent.";
    gutter: Color32, "Background of the gutter.";
    gutter_foreground: Color32, "Line numbers.";
    gutter_foreground_highlight: Color32, "Line number of the line the caret is on.";
    line_diff_added: Color32, "Mark beside lines git does not have.";
    line_diff_modified: Color32, "Mark beside lines git has otherwise.";
    line_diff_deleted: Color32, "Mark where lines git has are gone.";
    line_diff_width: f32, "Width of those marks.";
    selection: Color32, "Background of selected text.";
    selection_foreground: Color32, "Selected text. Transparent keeps its own colors.";
    selection_border: Color32, "Outline of a selection. Transparent draws none.";
    selection_border_width: f32, "Thickness of the selection's outline.";
    selection_corner_style: Corner, "Corners a selection starts and ends with: `square`, `round` or `cut`.";
    selection_corner_radius: f32, "Size of those corners.";
    inactive_selection: Color32, "Background of selected text in a view without keyboard focus.";
    inactive_selection_foreground: Color32, "Selected text in a view without keyboard focus. Transparent keeps its own colors.";
    inactive_selection_border: Color32, "Outline of a selection in a view without keyboard focus.";
    find_highlight: Color32, "Background of search matches.";
    find_highlight_foreground: Color32, "Text of search matches. Transparent keeps its own colors.";
    highlight: Color32, "Outline of search matches.";
    scroll_highlight: Color32, "Search matches on the scrollbar and the minimap.";
    scroll_selected_highlight: Color32, "Current search match on the scrollbar.";
    guide: Color32, "Indentation guides.";
    active_guide: Color32, "Guide of the block a caret is in.";
    stack_guide: Color32, "Guides of the blocks around that one. Falls back to `guide`.";
    rulers: Color32, "Rulers, at the columns set by `rulers` in editor.json.";
    brackets_options: Marks, "How matching brackets are marked: any of `underline`, `stippled_underline`, `squiggly_underline`, `foreground`, `bold`, `italic`.";
    brackets_foreground: Color32, "Color of the mark on matching brackets.";
    brackets_background: Color32, "Background of matching brackets, from a .tmTheme's `bracketsBackground`. Transparent draws none.";
    bracket_contents_options: Marks, "How the brackets around a caret that touches none are marked: any of `underline`, `stippled_underline`, `squiggly_underline`, `foreground`, `bold`, `italic`. Empty marks none.";
    bracket_contents_foreground: Color32, "Color of the mark on the brackets around a caret.";
    tags_options: Marks, "How matching tags are marked: any of `underline`, `stippled_underline`, `squiggly_underline`, `foreground`.";
    tags_foreground: Color32, "Color of the mark on matching tags.";
    shadow: Color32, "Shadow the gutter and the minimap cast on the text.";
}

/// Where the page's headings start.
pub const SECTIONS: &[(&str, &str)] = &[
    ("background", "Page"),
    ("gutter", "Gutter"),
    ("selection", "Selection"),
    ("find_highlight", "Search Matches"),
    ("guide", "Guides, Brackets and Tags"),
];

fn rgba(color: Color32) -> [u8; 4] {
    color.to_srgba_unmultiplied()
}

fn color(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

/// `a` over `b` at `t`, truncated, as Sublime derives the ones it fills in.
fn mix(a: Color32, b: Color32, t: f64) -> Color32 {
    let (a, b) = (rgba(a), rgba(b));
    let m = |x: u8, y: u8| (x as f64 * t + y as f64 * (1.0 - t) + 1e-9).floor() as u8;
    Color32::from_rgb(m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2]))
}

impl Globals {
    /// What a scheme's `globals` come to, and what in them could not be read.
    pub fn resolve(stated: &BTreeMap<String, Value>, eval: &Eval, errors: &mut Vec<String>) -> Globals {
        let mut said = |name: &str| -> Option<Color32> {
            let text = match stated.get(name)? {
                Value::String(text) => text,
                other => {
                    errors.push(format!("`{name}` is not a colour: {other}"));
                    return None;
                }
            };
            match eval.color(text) {
                Ok(c) => Some(color(c.clamp().to_rgba8())),
                Err(err) => {
                    errors.push(format!("`{name}`: {err}"));
                    None
                }
            }
        };
        // The page is opaque: everything else is flattened onto it, and the
        // window behind it is not part of the scheme.
        let background = said("background")
            .map(|c| {
                let [r, g, b, _] = rgba(c);
                Color32::from_rgb(r, g, b)
            })
            .unwrap_or(Color32::WHITE);
        let bg = rgba(background);
        // Text and lines drawn over the page are flattened onto it, as Sublime
        // reports them; fills keep their alpha and are drawn over.
        // Fully transparent stays so: it is how a scheme says "none" for the
        // foregrounds that only override.
        let flat = |c: Color32| match c.a() {
            0 => Color32::TRANSPARENT,
            _ => color(over(rgba(c), bg)),
        };
        let foreground = said("foreground").map(flat).unwrap_or(Color32::BLACK);
        let caret = said("caret").unwrap_or(Color32::BLACK);
        let selection = said("selection").unwrap_or(Color32::from_rgb(0, 0, 0xff));
        let find_highlight = said("find_highlight").unwrap_or(Color32::from_rgb(0xff, 0xe7, 0x92));
        let selection_border = said("selection_border").unwrap_or(Color32::TRANSPARENT);
        let gutter_foreground_highlight =
            said("gutter_foreground_highlight").map(flat).unwrap_or_else(|| mix(foreground, background, 0.85));
        let selection_foreground = said("selection_foreground").map(flat).unwrap_or(Color32::TRANSPARENT);
        let guide = said("guide").map(flat).unwrap_or_else(|| mix(foreground, background, 0.15));
        let half = |c: Color32| {
            let [r, g, b, a] = rgba(c);
            Color32::from_rgba_unmultiplied(r, g, b, a / 2)
        };
        let mut globals = Globals {
            background,
            foreground,
            caret,
            block_caret: said("block_caret").unwrap_or(selection),
            block_caret_border: said("block_caret_border").unwrap_or_else(|| half(caret)),
            block_caret_corner_style: Corner::Square,
            block_caret_corner_radius: RADIUS,
            line_highlight: said("line_highlight").unwrap_or(Color32::from_gray(0xe5)),
            invisibles: said("invisibles").map(flat).unwrap_or_else(|| mix(foreground, background, 0.35)),
            misspelling: said("misspelling").unwrap_or(Color32::from_rgb(0xff, 0, 0)),
            // Solid: text scrolled sideways passes under it.
            gutter: said("gutter").map(|c| color(over(rgba(c), bg))).unwrap_or(background),
            gutter_foreground: said("gutter_foreground")
                .map(flat)
                .unwrap_or_else(|| mix(foreground, background, 0.5)),
            gutter_foreground_highlight,
            line_diff_added: said("line_diff_added").map(flat).unwrap_or(Color32::from_rgb(0x4c, 0x9a, 0x52)),
            line_diff_modified: said("line_diff_modified").map(flat).unwrap_or(Color32::from_rgb(0xc8, 0x8a, 0x22)),
            line_diff_deleted: said("line_diff_deleted").map(flat).unwrap_or(Color32::from_rgb(0xd0, 0x4f, 0x4f)),
            line_diff_width: 2.0,
            fold_marker: said("fold_marker").map(flat).unwrap_or(gutter_foreground_highlight),
            minimap_border: said("minimap_border").map(flat).unwrap_or(Color32::TRANSPARENT),
            selection,
            selection_foreground,
            selection_border,
            inactive_selection_border: said("inactive_selection_border").unwrap_or(selection_border),
            selection_border_width: 1.0,
            selection_corner_style: Corner::Square,
            selection_corner_radius: RADIUS,
            inactive_selection: said("inactive_selection").unwrap_or(selection),
            inactive_selection_foreground: said("inactive_selection_foreground")
                .map(flat)
                .unwrap_or(selection_foreground),
            find_highlight,
            find_highlight_foreground: said("find_highlight_foreground").map(flat).unwrap_or(Color32::BLACK),
            highlight: said("highlight").unwrap_or_else(|| mix(caret, background, 0.75)),
            scroll_highlight: said("scroll_highlight").unwrap_or_else(|| mix(caret, background, 0.75)),
            scroll_selected_highlight: said("scroll_selected_highlight").unwrap_or(find_highlight),
            guide,
            active_guide: said("active_guide").map(flat).unwrap_or_else(|| mix(foreground, background, 0.35)),
            stack_guide: said("stack_guide").map(flat).unwrap_or(guide),
            rulers: said("rulers").map(flat).unwrap_or_else(|| mix(foreground, background, 0.25)),
            brackets_options: Marks { underline: Underline::Plain, ..Marks::default() },
            brackets_foreground: said("brackets_foreground").map(flat).unwrap_or(foreground),
            brackets_background: said("brackets_background").unwrap_or(Color32::TRANSPARENT),
            bracket_contents_options: Marks::default(),
            bracket_contents_foreground: said("bracket_contents_foreground").map(flat).unwrap_or(foreground),
            tags_options: Marks { underline: Underline::Plain, ..Marks::default() },
            tags_foreground: said("tags_foreground").map(flat).unwrap_or(foreground),
            shadow: said("shadow").unwrap_or_else(|| mix(Color32::BLACK, background, 0.5)),
        };
        for (name, field) in [
            ("brackets_options", &mut globals.brackets_options),
            ("tags_options", &mut globals.tags_options),
            ("bracket_contents_options", &mut globals.bracket_contents_options),
        ] {
            match stated.get(name) {
                None => {}
                Some(Value::String(text)) => match Marks::parse(text) {
                    Ok(marks) => *field = marks,
                    Err(err) => errors.push(format!("`{name}`: {err}")),
                },
                Some(other) => errors.push(format!("`{name}` is not a list of words: {other}")),
            }
        }
        for (name, field) in [
            ("selection_corner_style", &mut globals.selection_corner_style),
            ("block_caret_corner_style", &mut globals.block_caret_corner_style),
        ] {
            if let Some(value) = stated.get(name) {
                match value.as_str().and_then(Corner::parse) {
                    Some(corner) => *field = corner,
                    None => errors.push(format!("`{name}` is not one of {}: {value}", Corner::NAMES.join(", "))),
                }
            }
        }
        // Sublime writes a width as a string as often as a number.
        for (name, field) in [
            ("selection_border_width", &mut globals.selection_border_width),
            ("selection_corner_radius", &mut globals.selection_corner_radius),
            ("block_caret_corner_radius", &mut globals.block_caret_corner_radius),
            ("line_diff_width", &mut globals.line_diff_width),
        ] {
            if let Some(value) = stated.get(name) {
                let (least, most) = width_range(name);
                match value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()) {
                    Some(width) => *field = width.clamp(least, most) as f32,
                    None => errors.push(format!("`{name}` is not a number: {value}")),
                }
            }
        }
        globals
    }
}

/// What each width may be.
pub fn width_range(name: &str) -> (f64, f64) {
    match name {
        "line_diff_width" => (1.0, 8.0),
        "selection_border_width" => (0.0, 4.0),
        _ => (0.0, 10.0),
    }
}
