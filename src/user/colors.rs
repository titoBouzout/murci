//! `theme/colors.json`: what the *editor* is drawn in — every colour of it.
//! The sidebar, the tab strip, the status line, the menus, the gutter, the
//! caret, the band under the line you are on, the hairlines between one
//! section and the next, and the page the document sits on.
//!
//! Not the colours of the code, which are a scheme in `syntaxes-colors/`.
//! That is the whole point of the split, and it runs one way only: a scheme
//! colours the text it recognises inside a document and inside a popup showing
//! code, and it has no opinion whatsoever about the window around it. Picking
//! a different one does not move a single colour in this file.
//!
//! The defaults are here, in the table below, and the file the user is handed
//! names every one of them. A colour missing from a hand-edited file falls
//! back to the table, so a file with three lines in it is a file with three
//! opinions in it.
//!
//! The editor writes it, since the settings window can pick a colour: it
//! joins `settings.json` and `theme.json` as a file written back once a frame
//! and coalesced (`AppState::sync_settings`), and what is written is marked in
//! `self_writes` so the watcher's report of our own write is dropped rather
//! than read back over the colour that caused it. Every colour is written,
//! which is what the template hands the user in the first place — there is no
//! sparse form of this file to preserve.

use egui::Color32;
use serde::Serialize;

pub const DEFAULT_COLORS: &str = include_str!("../../assets/theme/colors.json");

/// One colour of the interface: the name it goes by in the file, the field it
/// lands in, and the line that says what it paints.
///
/// Written once, as a table, because everything about a colour has to be said
/// four times otherwise — reading it, writing it, documenting it and deriving
/// it — and three lists that must agree is two lists that will not.
macro_rules! colors {
    // A colour is three bytes, or four when it is drawn over something and has
    // to let it through. The alpha is part of the default the same way it is
    // part of a `#rrggbbaa` in the file, so there is one place a colour is
    // said.
    ($($field:ident = $name:literal, $doc:literal, $r:literal $g:literal $b:literal $($a:literal)?;)*) => {
        /// The colours of the interface. One set for the editor, held on the
        /// `Theme` and cheap to clone — a list of `Color32`s.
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

        impl Default for Colors {
            /// The editor's own palette. Written down here rather than worked
            /// out from anything: the window is not a function of what the
            /// code is coloured with.
            fn default() -> Colors {
                Colors {
                    $($field: colors!(@color $r $g $b $($a)?),)*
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
    (@color $r:literal $g:literal $b:literal) => { Color32::from_rgb($r, $g, $b) };
    (@color $r:literal $g:literal $b:literal $a:literal) => {
        Color32::from_rgba_unmultiplied($r, $g, $b, $a)
    };
}

colors! {
    bg = "bg", "Behind the text of a document.", 0x1e 0x20 0x24;
    chrome = "chrome", "Behind the shell: menus, dialogs, the status line.", 0x25 0x28 0x2d;
    chrome_active = "chrome_active", "The same, for the piece of chrome under the pointer or in force.", 0x2e 0x32 0x38;
    sidebar = "sidebar", "Behind the sidebar: darker than the document, so the panel beside the text reads as being behind it rather than as more of it.", 0x1a 0x1c 0x20;
    tabbar = "tabbar", "Behind the tab strip, and behind the strip in the sidebar that holds the window's buttons: darker than the document, so the tab in force reads as sitting on the bar rather than in it.", 0x18 0x1a 0x1e;
    tooltip = "tooltip", "Behind a tooltip: the chrome, a shade lighter, so it reads as being above the window.", 0x36 0x3b 0x42;
    border = "border", "The hairline between one section and the next.", 0x14 0x16 0x19;
    text = "text", "Ordinary text, in the document and in the chrome.", 0xc8 0xcc 0xd4;
    text_dim = "text_dim", "Text that is there for reference rather than to be read.", 0x7d 0x84 0x90;
    accent = "accent", "What marks the thing in force: the active tab, the picked row, the pane over the minimap. Anything drawn in a shade of it moves with it.", 0x56 0x9c 0xd6;
    gutter = "gutter", "Behind the line numbers. A notch under `bg`, so the strip reads as a column beside the text rather than the first few characters of it.", 0x1b 0x1d 0x21;
    gutter_text = "gutter_text", "A line number.", 0x4b 0x51 0x5b;
    gutter_text_active = "gutter_text_active", "The line number of a line a caret is on.", 0xa9 0xb1 0xbd;
    current_line = "current_line", "The band across the line a caret is on.", 0x26 0x29 0x2f;
    selection = "selection", "Behind selected text.", 0x2f 0x4c 0x6d;
    cursor = "cursor", "The caret itself.", 0xd8 0xdd 0xe4;
    bracket_match = "bracket_match", "Behind the bracket the caret is touching, and behind the one that closes it.", 0x40 0x50 0x60;
    error = "error", "An error, wherever one is shown.", 0xe0 0x6c 0x75;
    warning = "warning", "A warning.", 0xe5 0xc0 0x7b;
    info = "info", "An informational diagnostic.", 0x61 0xaf 0xef;
    hint = "hint", "A hint — the quietest of the four.", 0x7d 0x84 0x90;
    indent_guide = "indent_guide", "The hairline down each level of indentation.", 0x33 0x37 0x3e;
    whitespace = "whitespace", "The dot standing in for a space and the arrow for a tab, while those are shown.", 0x45 0x4a 0x54;
    invisible = "invisible", "The name a character with no glyph of its own is drawn under, like a zero-width space.", 0xb9 0x7d 0x4a;
    spelling = "spelling", "The dotted mark under a word the prose checker cannot spell.", 0xb0 0x7c 0xd8;
    grammar = "grammar", "The same, for a matter of grammar, style or punctuation rather than spelling.", 0x5c 0xa8 0x9e;
    occurrence = "occurrence", "The line under the other places the name the caret is in is used.", 0xa6 0xe2 0x2e;
    tag_match = "tag_match", "The line under the tag name the caret is in and under the name of the tag that answers it.", 0x6f 0xc3 0xdf;
}

impl Colors {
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

    /// The rules of the file, over what is here. Split from reading it so the
    /// file is read once and a complaint about it made once.
    pub fn with(&mut self, rules: &[(String, Color32)]) {
        for (name, color) in rules {
            self.set(name, *color);
        }
    }

    /// The file as the user reads it: every colour under the line that says
    /// what it paints, the same function that produces the template — so the
    /// documentation cannot be lost and cannot drift.
    pub fn to_jsonc(&self) -> Result<String, String> {
        super::documented(self, Colors::DOCS)
    }

    /// Write it back, and hand back what was written so the caller can record
    /// it: the watcher is about to report this write, and recognising it by
    /// its contents is what keeps the editor from reading its own answer back
    /// over the colour the user just picked.
    pub fn save(&self) -> Result<(std::path::PathBuf, String), String> {
        let path = super::colors_path().ok_or("no config directory")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let text = self.to_jsonc()?;
        std::fs::write(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok((path, text))
    }
}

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
        // The name first: a typo in it is the more useful complaint, and a
        // line with two things wrong is worth one answer, not the second one.
        if !Colors::DOCS.iter().any(|(name, _)| *name == key) {
            errors.push(format!("colors.json: nothing is called `{key}`"));
            continue;
        }
        let Some(color) = parse(&value) else {
            errors.push(format!("colors.json: `{key}` is not a colour: {value}"));
            continue;
        };
        out.push((key, color));
    }
    (out, errors)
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
    // Un-premultiplied, which is what `parse` reads and what anybody writing a
    // colour by hand means: `Color32` keeps its channels multiplied by the
    // alpha, so a translucent colour written straight out would come back a
    // darker one every time the file was rewritten.
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

/// Where a heading starts in the settings window's page of this file. See
/// `settings::APP_SECTIONS`: a field name and the heading that begins at it.
pub const SECTIONS: &[(&str, &str)] = &[
    ("bg", "Surfaces"),
    ("text", "Text"),
    ("gutter", "The gutter"),
    ("selection", "The text"),
    ("error", "What the server said"),
    ("indent_guide", "Marks in the text"),
];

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

    #[test]
    fn every_section_starts_at_a_color() {
        super::super::assert_sections(Colors::DOCS, SECTIONS);
    }

    /// Every colour is described, nothing twice, nothing that does not exist.
    #[test]
    fn every_color_is_documented() {
        super::super::assert_documented(&Colors::default(), Colors::DOCS);
    }

    /// The template *is* the defaults, written by the same function that
    /// documents them — so the file the user is handed cannot drift from what
    /// the editor draws with.
    #[test]
    fn the_template_is_the_defaults() {
        super::super::expect_asset(
            "assets/theme/colors.json",
            DEFAULT_COLORS,
            &Colors::default().to_jsonc().unwrap(),
        );
        let (named, errors) = rules(DEFAULT_COLORS);
        assert!(errors.is_empty(), "{errors:?}");
        let mut colors = Colors::default();
        colors.with(&named);
        assert_eq!(colors, Colors::default(), "the template is not the table");
    }

    /// A file with three lines in it is a file with three opinions in it:
    /// what it does not name is the table, not black.
    #[test]
    fn a_file_says_only_what_it_names() {
        let (named, errors) = rules("{ \"sidebar\": \"#101010\" }");
        assert!(errors.is_empty(), "{errors:?}");
        let mut colors = Colors::default();
        colors.with(&named);
        assert_eq!(colors.sidebar, Color32::from_rgb(0x10, 0x10, 0x10));
        assert_eq!(colors.bg, Colors::default().bg);
        assert_eq!(colors.text, Colors::default().text);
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


