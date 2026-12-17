// Code based on https://github.com/defuz/sublimate/blob/master/src/core/syntax/theme.rs
// released under the MIT license by @defuz

use std::str::FromStr;

use super::selector::*;
use super::settings::{ParseSettings, Settings};
use super::style::*;
use super::theme::*;
use crate::parsing::ParseScopeError;

use self::ParseThemeError::*;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ParseThemeError {
    #[error("Incorrect underline option")]
    IncorrectUnderlineOption,
    #[error("Incorrect corner style: round, cut or square")]
    IncorrectCornerStyle,
    #[error("Incorrect number of pixels")]
    IncorrectPixels,
    #[error("Incorrect font style: {0}")]
    IncorrectFontStyle(String),
    #[error("Incorrect color")]
    IncorrectColor,
    #[error("Incorrect syntax")]
    IncorrectSyntax,
    #[error("Incorrect settings")]
    IncorrectSettings,
    #[error("Undefined settings")]
    UndefinedSettings,
    #[error("Undefined scope settings: {0}")]
    UndefinedScopeSettings(String),
    #[error("Color sheme scope is not object")]
    ColorShemeScopeIsNotObject,
    #[error("Color sheme settings is not object")]
    ColorShemeSettingsIsNotObject,
    #[error("Scope selector is not string: {0}")]
    ScopeSelectorIsNotString(String),
    #[error("Duplicate settings")]
    DuplicateSettings,
    #[error("Scope parse error: {0}")]
    ScopeParse(#[from] ParseScopeError),
}

impl FromStr for UnderlineOption {
    type Err = ParseThemeError;

    fn from_str(s: &str) -> Result<UnderlineOption, Self::Err> {
        Ok(match s {
            "underline" => UnderlineOption::Underline,
            "stippled_underline" => UnderlineOption::StippledUnderline,
            "squiggly_underline" => UnderlineOption::SquigglyUnderline,
            _ => return Err(IncorrectUnderlineOption),
        })
    }
}

impl ParseSettings for UnderlineOption {
    type Error = ParseThemeError;

    fn parse_settings(settings: Settings) -> Result<UnderlineOption, Self::Error> {
        match settings {
            Settings::String(value) => UnderlineOption::from_str(&value),
            _ => Err(IncorrectUnderlineOption),
        }
    }
}

impl FromStr for CornerStyle {
    type Err = ParseThemeError;

    fn from_str(s: &str) -> Result<CornerStyle, Self::Err> {
        Ok(match s {
            "round" => CornerStyle::Round,
            "cut" => CornerStyle::Cut,
            "square" => CornerStyle::Square,
            _ => return Err(IncorrectCornerStyle),
        })
    }
}

impl ParseSettings for CornerStyle {
    type Error = ParseThemeError;

    fn parse_settings(settings: Settings) -> Result<CornerStyle, Self::Error> {
        match settings {
            Settings::String(value) => CornerStyle::from_str(&value),
            _ => Err(IncorrectCornerStyle),
        }
    }
}

/// A width or radius in pixels, which a color scheme writes as a number or
/// as a string holding one.
fn parse_pixels(settings: Settings) -> Result<f64, ParseThemeError> {
    let pixels = match settings {
        Settings::String(value) => value.trim().parse::<f64>().ok(),
        Settings::Number(value) => value.as_f64(),
        _ => None,
    };
    pixels
        .filter(|n| n.is_finite() && *n >= 0.0)
        .ok_or(IncorrectPixels)
}

impl FromStr for FontStyle {
    type Err = ParseThemeError;

    fn from_str(s: &str) -> Result<FontStyle, Self::Err> {
        let mut font_style = FontStyle::empty();
        for i in s.split_whitespace() {
            font_style.insert(match i {
                "bold" => FontStyle::BOLD,
                "underline" => FontStyle::UNDERLINE,
                "italic" => FontStyle::ITALIC,
                "stippled_underline" => FontStyle::STIPPLED_UNDERLINE,
                "squiggly_underline" => FontStyle::SQUIGGLY_UNDERLINE,
                "glow" => FontStyle::GLOW,
                "normal" | "regular" => FontStyle::empty(),
                s => return Err(IncorrectFontStyle(s.to_owned())),
            })
        }
        Ok(font_style)
    }
}

impl ParseSettings for FontStyle {
    type Error = ParseThemeError;

    fn parse_settings(settings: Settings) -> Result<FontStyle, Self::Error> {
        match settings {
            Settings::String(value) => FontStyle::from_str(&value),
            c => Err(IncorrectFontStyle(c.to_string())),
        }
    }
}

impl FromStr for Color {
    type Err = ParseThemeError;

    /// Hex, or any colour CSS writes (`rgb()`, `hsl()`, `hwb()`, a name), which
    /// Sublime Text reads in a `.tmTheme` as it does in a color scheme.
    fn from_str(s: &str) -> Result<Color, Self::Err> {
        let mut chars = s.chars();
        if chars.next() != Some('#') {
            let [r, g, b, a] = csscolorparser::parse(s.trim())
                .map_err(|_| IncorrectColor)?
                .clamp()
                .to_rgba8();
            return Ok(Color { r, g, b, a });
        }
        let mut d = Vec::new();
        for char in chars {
            d.push(char.to_digit(16).ok_or(IncorrectColor)? as u8);
        }
        Ok(match d.len() {
            3 => Color {
                r: d[0] * 0x11,
                g: d[1] * 0x11,
                b: d[2] * 0x11,
                a: 255,
            },
            6 => Color {
                r: d[0] * 16 + d[1],
                g: d[2] * 16 + d[3],
                b: d[4] * 16 + d[5],
                a: 255,
            },
            8 => Color {
                r: d[0] * 16 + d[1],
                g: d[2] * 16 + d[3],
                b: d[4] * 16 + d[5],
                a: d[6] * 16 + d[7],
            },
            4 => Color {
                r: d[0] * 0x11,
                g: d[1] * 0x11,
                b: d[2] * 0x11,
                a: d[3] * 0x11,
            },
            _ => return Err(IncorrectColor),
        })
    }
}

impl ParseSettings for Color {
    type Error = ParseThemeError;

    fn parse_settings(settings: Settings) -> Result<Color, Self::Error> {
        match settings {
            Settings::String(value) => Color::from_str(&value),
            _ => Err(IncorrectColor),
        }
    }
}

impl ParseSettings for StyleModifier {
    type Error = ParseThemeError;

    fn parse_settings(settings: Settings) -> Result<StyleModifier, Self::Error> {
        let mut obj = match settings {
            Settings::Object(obj) => obj,
            _ => return Err(ColorShemeScopeIsNotObject),
        };
        let font_style = match obj.remove("fontStyle") {
            Some(Settings::String(value)) => Some(FontStyle::from_str(&value)?),
            None => None,
            Some(c) => return Err(IncorrectFontStyle(c.to_string())),
        };
        let foreground = match obj.remove("foreground") {
            Some(Settings::String(value)) => Some(Color::from_str(&value)?),
            None => None,
            _ => return Err(IncorrectColor),
        };
        let background = match obj.remove("background") {
            Some(Settings::String(value)) => Some(Color::from_str(&value)?),
            None => None,
            _ => return Err(IncorrectColor),
        };

        Ok(StyleModifier {
            foreground,
            background,
            font_style,
        })
    }
}

impl ParseSettings for ThemeItem {
    type Error = ParseThemeError;

    fn parse_settings(settings: Settings) -> Result<ThemeItem, Self::Error> {
        let mut obj = match settings {
            Settings::Object(obj) => obj,
            _ => return Err(ColorShemeScopeIsNotObject),
        };
        let scope = match obj.remove("scope") {
            Some(Settings::String(value)) => ScopeSelectors::from_str(&value)?,
            _ => return Err(ScopeSelectorIsNotString(format!("{:?}", obj))),
        };
        let mut settings = match obj.remove("settings") {
            Some(Settings::Object(settings)) => settings,
            Some(_) => return Err(ColorShemeScopeIsNotObject),
            None => return Err(IncorrectSettings),
        };
        let selection_foreground = match settings.remove("selectionForeground") {
            Some(value) => Some(Color::parse_settings(value)?),
            None => None,
        };
        let style = StyleModifier::parse_settings(Settings::Object(settings))?;
        Ok(ThemeItem {
            scope,
            style,
            selection_foreground,
        })
    }
}

impl ParseSettings for ThemeSettings {
    type Error = ParseThemeError;

    fn parse_settings(json: Settings) -> Result<ThemeSettings, Self::Error> {
        ThemeSettings::parse_reporting(json, &mut Vec::new())
    }
}

/// A setting read, or `None` with what was wrong with it said in `warnings`.
fn report<T>(key: &str, read: Result<T, ParseThemeError>, warnings: &mut Vec<String>) -> Option<T> {
    read.map_err(|err| warnings.push(format!("`{key}`: {err}")))
        .ok()
}

impl ThemeSettings {
    /// The settings, with every one that does not read left out and said.
    fn parse_reporting(
        json: Settings,
        warnings: &mut Vec<String>,
    ) -> Result<ThemeSettings, ParseThemeError> {
        let mut settings = ThemeSettings::default();

        let obj = match json {
            Settings::Object(obj) => obj,
            _ => return Err(ColorShemeSettingsIsNotObject),
        };

        for (key, value) in obj {
            match &key[..] {
                "foreground" => {
                    settings.foreground = report(&key, Color::parse_settings(value), warnings)
                }
                "background" => {
                    settings.background = report(&key, Color::parse_settings(value), warnings)
                }
                "caret" => settings.caret = report(&key, Color::parse_settings(value), warnings),
                "lineHighlight" => {
                    settings.line_highlight = report(&key, Color::parse_settings(value), warnings)
                }
                "misspelling" => {
                    settings.misspelling = report(&key, Color::parse_settings(value), warnings)
                }
                "minimapBorder" => {
                    settings.minimap_border = report(&key, Color::parse_settings(value), warnings)
                }
                "accent" => settings.accent = report(&key, Color::parse_settings(value), warnings),

                "popupCss" => settings.popup_css = value.as_str().map(|s| s.to_owned()),
                "phantomCss" => settings.phantom_css = value.as_str().map(|s| s.to_owned()),

                "bracketContentsForeground" => {
                    settings.bracket_contents_foreground =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "bracketContentsOptions" => {
                    settings.bracket_contents_options =
                        report(&key, UnderlineOption::parse_settings(value), warnings)
                }
                "bracketsForeground" => {
                    settings.brackets_foreground =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "bracketsBackground" => {
                    settings.brackets_background =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "bracketsOptions" => {
                    settings.brackets_options =
                        report(&key, UnderlineOption::parse_settings(value), warnings)
                }
                "tagsForeground" => {
                    settings.tags_foreground = report(&key, Color::parse_settings(value), warnings)
                }
                "tagsOptions" => {
                    settings.tags_options =
                        report(&key, UnderlineOption::parse_settings(value), warnings)
                }
                "highlight" => {
                    settings.highlight = report(&key, Color::parse_settings(value), warnings)
                }
                "findHighlight" => {
                    settings.find_highlight = report(&key, Color::parse_settings(value), warnings)
                }
                "findHighlightForeground" => {
                    settings.find_highlight_foreground =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "gutter" => settings.gutter = report(&key, Color::parse_settings(value), warnings),
                "gutterForeground" => {
                    settings.gutter_foreground =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "selection" => {
                    settings.selection = report(&key, Color::parse_settings(value), warnings)
                }
                "selectionForeground" => {
                    settings.selection_foreground =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "selectionBorder" => {
                    settings.selection_border = report(&key, Color::parse_settings(value), warnings)
                }
                "inactiveSelection" => {
                    settings.inactive_selection =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "inactiveSelectionForeground" => {
                    settings.inactive_selection_foreground =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "guide" => settings.guide = report(&key, Color::parse_settings(value), warnings),
                "activeGuide" => {
                    settings.active_guide = report(&key, Color::parse_settings(value), warnings)
                }
                "stackGuide" => {
                    settings.stack_guide = report(&key, Color::parse_settings(value), warnings)
                }
                "shadow" => settings.shadow = report(&key, Color::parse_settings(value), warnings),
                "shadowWidth" => {
                    settings.shadow_width = report(&key, parse_pixels(value), warnings)
                }
                "blockCaret" => {
                    settings.block_caret = report(&key, Color::parse_settings(value), warnings)
                }
                "blockCaretBorder" => {
                    settings.block_caret_border =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "blockCaretUnderline" => {
                    settings.block_caret_underline =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "blockCaretCornerStyle" => {
                    settings.block_caret_corner_style =
                        report(&key, CornerStyle::parse_settings(value), warnings)
                }
                "blockCaretCornerRadius" => {
                    settings.block_caret_corner_radius = report(&key, parse_pixels(value), warnings)
                }
                "gutterForegroundHighlight" => {
                    settings.gutter_foreground_highlight =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "foldMarker" => {
                    settings.fold_marker = report(&key, Color::parse_settings(value), warnings)
                }
                "invisibles" => {
                    settings.invisibles = report(&key, Color::parse_settings(value), warnings)
                }
                "rulers" => settings.rulers = report(&key, Color::parse_settings(value), warnings),
                "inactiveSelectionBorder" => {
                    settings.inactive_selection_border =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "implicitSelectionForeground" => {
                    settings.implicit_selection_foreground =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "selectionBorderWidth" => {
                    settings.selection_border_width = report(&key, parse_pixels(value), warnings)
                }
                "selectionCornerStyle" => {
                    settings.selection_corner_style =
                        report(&key, CornerStyle::parse_settings(value), warnings)
                }
                "selectionCornerRadius" => {
                    settings.selection_corner_radius = report(&key, parse_pixels(value), warnings)
                }
                "lineDiffAdded" => {
                    settings.line_diff_added = report(&key, Color::parse_settings(value), warnings)
                }
                "lineDiffModified" => {
                    settings.line_diff_modified =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "lineDiffDeleted" => {
                    settings.line_diff_deleted =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "lineDiffWidth" => {
                    settings.line_diff_width = report(&key, parse_pixels(value), warnings)
                }
                "scrollHighlight" => {
                    settings.scroll_highlight = report(&key, Color::parse_settings(value), warnings)
                }
                "scrollSelectedHighlight" => {
                    settings.scroll_selected_highlight =
                        report(&key, Color::parse_settings(value), warnings)
                }
                "sheetCss" => settings.sheet_css = value.as_str().map(|s| s.to_owned()),
                _ => (),
            }
        }
        Ok(settings)
    }
}

impl ParseSettings for Theme {
    type Error = ParseThemeError;

    fn parse_settings(settings: Settings) -> Result<Theme, Self::Error> {
        let mut obj = match settings {
            Settings::Object(obj) => obj,
            _ => return Err(IncorrectSyntax),
        };
        let name = match obj.remove("name") {
            Some(Settings::String(name)) => Some(name),
            None => None,
            _ => return Err(IncorrectSyntax),
        };
        let author = match obj.remove("author") {
            Some(Settings::String(author)) => Some(author),
            None => None,
            _ => return Err(IncorrectSyntax),
        };
        let items = match obj.remove("settings") {
            Some(Settings::Array(items)) => items,
            _ => return Err(IncorrectSyntax),
        };
        let mut iter = items.into_iter();
        let mut warnings = Vec::new();
        let mut settings = match iter.next() {
            Some(Settings::Object(mut obj)) => match obj.remove("settings") {
                Some(settings) => ThemeSettings::parse_reporting(settings, &mut warnings)?,
                None => return Err(UndefinedSettings),
            },
            _ => return Err(UndefinedSettings),
        };
        if let Some(Settings::Object(obj)) = obj.remove("gutterSettings") {
            for (key, value) in obj {
                let color = report(&key, Color::parse_settings(value), &mut warnings);
                match &key[..] {
                    "background" => settings.gutter = settings.gutter.or(color),
                    "foreground" => {
                        settings.gutter_foreground = settings.gutter_foreground.or(color)
                    }
                    _ => (),
                }
            }
        }
        let mut scopes = Vec::new();
        for json in iter {
            // Best effort: a rule that does not read is left out, and said.
            let scope = json
                .get("scope")
                .and_then(Settings::as_str)
                .unwrap_or("(no scope)")
                .to_owned();
            match ThemeItem::parse_settings(json) {
                Ok(item) => scopes.push(item),
                Err(err) => warnings.push(format!("`{scope}`: {err}")),
            }
        }
        Ok(Theme {
            name,
            author,
            settings,
            scopes,
            warnings,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    #[test]
    fn three_digit_hex_repeats_each_nibble() {
        assert_eq!(
            Color::from_str("#fff").unwrap(),
            Color {
                r: 0xff,
                g: 0xff,
                b: 0xff,
                a: 0xff,
            }
        );
        assert_eq!(
            Color::from_str("#abc").unwrap(),
            Color {
                r: 0xaa,
                g: 0xbb,
                b: 0xcc,
                a: 0xff,
            }
        );
        assert_eq!(
            Color::from_str("#ABC").unwrap(),
            Color {
                r: 0xaa,
                g: 0xbb,
                b: 0xcc,
                a: 0xff,
            }
        );
    }
}
