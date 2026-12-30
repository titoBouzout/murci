//! `theme/colors.json` and `theme/colors-light.json`: what the *editor* is drawn in — every colour of it.
//! The sidebar, the tab strip, the status line, the menus, the gutter, the
//! caret, the band under the line you are on, the hairlines between one
//! section and the next, and the page the document sits on.
//!
//! Not the colours of the code, which are a scheme in `color-schemes/`.
//! That is the whole point of the split, and it runs one way only: a scheme
//! colours the text it recognises inside a document and inside a popup showing
//! code, and it has no opinion whatsoever about the window around it. Picking
//! a different one does not move a single colour in this file.
//!
//! One file for the dark mode and one for the light: the same names, over
//! defaults of their own (`Shade`).
//!
//! The defaults are here, in the table below, and the built-in files name
//! every one of them. A colour missing from a hand-edited file falls
//! back to the table, so a file with three lines in it is a file with three
//! opinions in it.
//!
//! The editor writes it, since the settings window can pick a colour: it
//! joins `settings.json` and `theme.json` as a file written back once a frame
//! and coalesced (`AppState::sync_settings`), and what is written is marked in
//! `user_marks` so the watcher's report of our own write is dropped rather
//! than read back over the colour that caused it. Only the colours that differ
//! from the table are written.

use egui::Color32;
use serde::Serialize;

pub const DEFAULT_COLORS: &str = include_str!("../../assets/theme/colors.json");
pub const DEFAULT_COLORS_LIGHT: &str = include_str!("../../assets/theme/colors-light.json");

/// Which of the two looks: each has window colors and a color scheme of its own.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub enum Shade {
    #[default]
    Dark,
    Light,
}

impl Shade {
    pub const ALL: [Shade; 2] = [Shade::Dark, Shade::Light];

    /// The file its window colors are in.
    pub fn file(self) -> &'static str {
        match self {
            Shade::Dark => super::COLORS,
            Shade::Light => super::COLORS_LIGHT,
        }
    }
}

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
    ($($field:ident = $name:literal, $doc:literal, $r:literal $g:literal $b:literal $($a:literal)?, $lr:literal $lg:literal $lb:literal $($la:literal)?;)*) => {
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

            /// The editor's own palettes. Written down here rather than worked
            /// out from anything: the window is not a function of what the
            /// code is coloured with.
            pub fn built_in(shade: Shade) -> Colors {
                match shade {
                    Shade::Dark => Colors { $($field: colors!(@color $r $g $b $($a)?),)* },
                    Shade::Light => Colors { $($field: colors!(@color $lr $lg $lb $($la)?),)* },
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
    bg = "bg", "Background of the settings page, and of text fields in dialogs and the palette. A document's background is the color scheme's `background`.", 0x1e 0x20 0x24, 0xfc 0xfc 0xfd;
    chrome = "chrome", "Background of menus, dialogs, the status line and the fields of the settings page.", 0x25 0x28 0x2d, 0xf3 0xf4 0xf6;
    chrome_active = "chrome_active", "Background of buttons, and of items under the pointer.", 0x2e 0x32 0x38, 0xe2 0xe5 0xea;
    sidebar = "sidebar", "Background of the sidebar.", 0x1a 0x1c 0x20, 0xec 0xee 0xf1;
    tabbar = "tabbar", "Background of the tab bar.", 0x18 0x1a 0x1e, 0xe4 0xe7 0xeb;
    tooltip = "tooltip", "Background of tooltips.", 0x36 0x3b 0x42, 0xff 0xff 0xff;
    border = "border", "Lines between parts of the window.", 0x14 0x16 0x19, 0xc3 0xc8 0xd1;
    text = "text", "Interface text. Text in a document is the color scheme's `foreground`.", 0xc8 0xcc 0xd4, 0x2b 0x2f 0x36;
    text_dim = "text_dim", "Secondary interface text, and the outline of fields on the settings page.", 0x7d 0x84 0x90, 0x56 0x5e 0x6a;
    accent = "accent", "What is active: the current tab, the focused field, the visible part of the minimap.", 0x56 0x9c 0xd6, 0x1a 0x62 0xb3;
    selection = "selection", "Background of the selected row in a list and of selected text in a field. Selected text in a document is the color scheme's `selection`.", 0x2f 0x4c 0x6d, 0xae 0xcd 0xf0;
    error = "error", "Errors. In code, the color scheme's `region.redish` is used first; likewise `region.yellowish` for warnings and `region.bluish` for information.", 0xe0 0x6c 0x75, 0xb8 0x26 0x32;
    warning = "warning", "Warnings.", 0xe5 0xc0 0x7b, 0x80 0x56 0x00;
    info = "info", "Informational messages from a language server.", 0x61 0xaf 0xef, 0x14 0x5c 0xa3;
    hint = "hint", "Hints from a language server.", 0x7d 0x84 0x90, 0x56 0x5e 0x6a;
    invisible = "invisible", "Labels for characters that have no shape of their own, such as a zero-width space.", 0xb9 0x7d 0x4a, 0x8a 0x4d 0x15;
    grammar = "grammar", "Dotted line under grammar, style and punctuation problems. Misspellings use the color scheme's `misspelling`.", 0x5c 0xa8 0x9e, 0x1f 0x6d 0x63;
    occurrence = "occurrence", "Line under other uses of the name at the caret.", 0xa6 0xe2 0x2e, 0x4c 0x76 0x00;
    icon = "icon", "Background of the application's icon, in the task bar and the applications menu. The desktop may take a while to show a change.", 0x54 0x60 0xe6, 0x54 0x60 0xe6;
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


    /// The defaults, then the user's file over them. One that will not parse
    /// leaves `last` standing.
    pub fn load(shade: Shade, last: &Colors) -> (Colors, Vec<String>) {
        let mut colors = Colors::built_in(shade);
        let text = match super::path_for(shade.file()).map(std::fs::read_to_string) {
            Some(Ok(text)) => text,
            Some(Err(err)) if err.kind() != std::io::ErrorKind::NotFound => return (last.clone(), vec![format!("{}: {err}", shade.file())]),
            _ => return (colors, Vec::new()),
        };
        match rules(shade, &text) {
            Ok((named, errors)) => {
                colors.with(&named);
                (colors, errors)
            }
            Err(err) => (last.clone(), vec![err]),
        }
    }

    /// Write it back, and hand back what was written so the caller can record
    /// it: the watcher is about to report this write, and recognising it by
    /// its contents is what keeps the editor from reading its own answer back
    /// over the colour the user just picked.
    pub fn save(&self, shade: Shade) -> Result<(std::path::PathBuf, String), String> {
        let path = super::path_for(shade.file()).ok_or("no config directory")?;
        let defaults = Colors::built_in(shade);
        let text = super::save_answers(shade.file(), Some(path.clone()), self, &defaults, Colors::DOCS, |text| {
            let mut held = Colors::built_in(shade);
            if let Ok((named, _)) = rules(shade, text) {
                held.with(&named);
            }
            held
        })?;
        Ok((path, text))
    }
}

/// The colours a text names, and what is wrong with the rest of it. `Err` when
/// it cannot be read as a whole.
#[expect(clippy::type_complexity, reason = "what it found and what is wrong, for one caller")]
fn rules(shade: Shade, text: &str) -> Result<(Vec<(String, Color32)>, Vec<String>), String> {
    let mut out = Vec::new();
    let mut errors = Vec::new();
    let map: std::collections::BTreeMap<String, String> = super::jsonc::from_str(text).map_err(|err| format!("{}: {err}", shade.file()))?;
    for (key, value) in map {
        // The name first: a typo in it is the more useful complaint, and a
        // line with two things wrong is worth one answer, not the second one.
        if !Colors::DOCS.iter().any(|(name, _)| *name == key) {
            errors.push(format!("{}: nothing is called `{key}`", shade.file()));
            continue;
        }
        let Some(color) = parse(&value) else {
            errors.push(format!("{}: `{key}` is not a colour: {value}", shade.file()));
            continue;
        };
        out.push((key, color));
    }
    Ok((out, errors))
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
    ("bg", "Backgrounds"),
    ("text", "Text"),
    ("selection", "Lists and Fields"),
    ("error", "Diagnostics"),
    ("invisible", "Text Marks"),
    ("icon", "Application Icon"),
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
        super::super::assert_documented(&Colors::built_in(Shade::Dark), Colors::DOCS);
    }

    /// The template *is* the defaults, written by the same function that
    /// documents them — so the file the user is handed cannot drift from what
    /// the editor draws with.
    #[test]
    fn the_template_is_the_defaults() {
        for (shade, text) in [(Shade::Dark, DEFAULT_COLORS), (Shade::Light, DEFAULT_COLORS_LIGHT)] {
            super::super::expect_asset(
                &format!("assets/{}", shade.file()),
                text,
                &crate::user::documented(&Colors::built_in(shade), Colors::DOCS).unwrap(),
            );
            let (named, errors) = rules(shade, text).unwrap();
            assert!(errors.is_empty(), "{errors:?}");
            // Over the other one's, so a colour the file leaves out shows.
            let mut colors = Colors::built_in(Shade::ALL[1 - shade as usize]);
            colors.with(&named);
            assert_eq!(colors, Colors::built_in(shade), "the template is not the table");
        }
    }

    /// In both looks, text can be read on everything it is written on.
    #[test]
    fn text_stands_out_from_what_is_behind_it() {
        fn luminance(color: Color32) -> f32 {
            let [r, g, b] = [color.r(), color.g(), color.b()].map(egui::ecolor::linear_f32_from_gamma_u8);
            0.2126 * r + 0.7152 * g + 0.0722 * b
        }
        let contrast = |a: Color32, b: Color32| {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        for shade in Shade::ALL {
            let colors = Colors::built_in(shade);
            for (name, behind) in [
                ("bg", colors.bg),
                ("chrome", colors.chrome),
                ("chrome_active", colors.chrome_active),
                ("sidebar", colors.sidebar),
                ("tabbar", colors.tabbar),
                ("tooltip", colors.tooltip),
                ("selection", colors.selection),
            ] {
                assert!(contrast(colors.text, behind) >= 4.5, "{shade:?} text on {name}");
            }
            for (name, written) in [("text_dim", colors.text_dim), ("error", colors.error), ("warning", colors.warning), ("info", colors.info)] {
                assert!(contrast(written, colors.chrome) >= 3.0, "{shade:?} {name}");
            }
        }
    }

    /// A file with three lines in it is a file with three opinions in it:
    /// what it does not name is the table, not black.
    #[test]
    fn a_file_says_only_what_it_names() {
        let (named, errors) = rules(Shade::Dark, "{ \"sidebar\": \"#101010\" }").unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        let mut colors = Colors::built_in(Shade::Dark);
        colors.with(&named);
        assert_eq!(colors.sidebar, Color32::from_rgb(0x10, 0x10, 0x10));
        assert_eq!(colors.bg, Colors::built_in(Shade::Dark).bg);
        assert_eq!(colors.text, Colors::built_in(Shade::Dark).text);
    }

    /// A hand-edited file says what it says, and a typo in it is reported
    /// rather than dropped.
    #[test]
    fn a_file_names_colours_and_a_typo_is_reported() {
        let (named, errors) = rules(
            Shade::Dark,
            "{ \"bg\": \"#102030\", \"sidbar\": \"#000\", \"border\": \"nope\" }",
        )
        .expect("the file is whole");
        let mut colors = Colors::built_in(Shade::Dark);
        colors.with(&named);
        assert_eq!(colors.bg, Color32::from_rgb(0x10, 0x20, 0x30));
        assert_eq!(errors.len(), 2, "{errors:?}");
    }
}


