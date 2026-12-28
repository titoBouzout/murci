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
        }
    };
}

globals! {
    background: Color32, "Background of the document.";
    foreground: Color32, "Text the color scheme gives no other color.";
    caret: Color32, "Caret.";
    block_caret: Color32, "Caret when its style is a block. Falls back to `selection`, as in Sublime Text.";
    line_highlight: Color32, "Background of the line the caret is on.";
    invisibles: Color32, "Dots and arrows that stand for spaces and tabs, when shown.";
    misspelling: Color32, "Wavy line under misspelled words.";
    fold_marker: Color32, "Mark at the end of a line whose block is folded.";
    minimap_border: Color32, "Outline of what the minimap says is on screen. Transparent draws it in the interface's accent.";
    gutter: Color32, "Background of the gutter.";
    gutter_foreground: Color32, "Line numbers.";
    gutter_foreground_highlight: Color32, "Line number of the line the caret is on.";
    selection: Color32, "Background of selected text.";
    selection_foreground: Color32, "Selected text. Transparent keeps its own colors.";
    selection_border: Color32, "Outline of a selection. Transparent draws none.";
    selection_border_width: f32, "Thickness of the selection's outline.";
    inactive_selection: Color32, "Background of selected text in a view without keyboard focus.";
    inactive_selection_foreground: Color32, "Selected text in a view without keyboard focus. Transparent keeps its own colors.";
    inactive_selection_border: Color32, "Outline of a selection in a view without keyboard focus.";
    find_highlight: Color32, "Background of search matches.";
    find_highlight_foreground: Color32, "Text of search matches. Transparent keeps its own colors.";
    highlight: Color32, "Outline of search matches.";
    scroll_highlight: Color32, "Search matches on the scrollbar and the minimap.";
    scroll_selected_highlight: Color32, "Current search match on the scrollbar.";
    guide: Color32, "Indentation guides.";
    rulers: Color32, "Rulers, at the columns set by `rulers` in editor.json.";
    brackets_options: Marks, "How matching brackets are marked: any of `underline`, `stippled_underline`, `squiggly_underline`, `foreground`, `bold`, `italic`.";
    brackets_foreground: Color32, "Color of the mark on matching brackets.";
    brackets_background: Color32, "Background of matching brackets, from a .tmTheme's `bracketsBackground`. Transparent draws none.";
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
        let mut globals = Globals {
            background,
            foreground,
            caret,
            block_caret: said("block_caret").unwrap_or(selection),
            line_highlight: said("line_highlight").unwrap_or(Color32::from_gray(0xe5)),
            invisibles: said("invisibles").map(flat).unwrap_or_else(|| mix(foreground, background, 0.35)),
            misspelling: said("misspelling").unwrap_or(Color32::from_rgb(0xff, 0, 0)),
            // Solid: text scrolled sideways passes under it.
            gutter: said("gutter").map(|c| color(over(rgba(c), bg))).unwrap_or(background),
            gutter_foreground: said("gutter_foreground")
                .map(flat)
                .unwrap_or_else(|| mix(foreground, background, 0.5)),
            gutter_foreground_highlight,
            fold_marker: said("fold_marker").map(flat).unwrap_or(gutter_foreground_highlight),
            minimap_border: said("minimap_border").map(flat).unwrap_or(Color32::TRANSPARENT),
            selection,
            selection_foreground,
            selection_border,
            inactive_selection_border: said("inactive_selection_border").unwrap_or(selection_border),
            selection_border_width: 1.0,
            inactive_selection: said("inactive_selection").unwrap_or(selection),
            inactive_selection_foreground: said("inactive_selection_foreground")
                .map(flat)
                .unwrap_or(selection_foreground),
            find_highlight,
            find_highlight_foreground: said("find_highlight_foreground").map(flat).unwrap_or(Color32::BLACK),
            highlight: said("highlight").unwrap_or_else(|| mix(caret, background, 0.75)),
            scroll_highlight: said("scroll_highlight").unwrap_or_else(|| mix(caret, background, 0.75)),
            scroll_selected_highlight: said("scroll_selected_highlight").unwrap_or(find_highlight),
            guide: said("guide").map(flat).unwrap_or_else(|| mix(foreground, background, 0.15)),
            rulers: said("rulers").map(flat).unwrap_or_else(|| mix(foreground, background, 0.25)),
            brackets_options: Marks { underline: Underline::Plain, ..Marks::default() },
            brackets_foreground: said("brackets_foreground").map(flat).unwrap_or(foreground),
            brackets_background: said("brackets_background").unwrap_or(Color32::TRANSPARENT),
            tags_options: Marks { underline: Underline::Plain, ..Marks::default() },
            tags_foreground: said("tags_foreground").map(flat).unwrap_or(foreground),
            shadow: said("shadow").unwrap_or_else(|| mix(Color32::BLACK, background, 0.5)),
        };
        for (name, field) in [
            ("brackets_options", &mut globals.brackets_options),
            ("tags_options", &mut globals.tags_options),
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
        // Sublime writes a width as a string as often as a number.
        match stated.get("selection_border_width") {
            None => {}
            Some(value) => match value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()) {
                Some(width) => globals.selection_border_width = (width as f32).clamp(0.0, 4.0),
                None => errors.push(format!("`selection_border_width` is not a number: {value}")),
            },
        }
        globals
    }
}
