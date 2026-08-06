//! Colour schemes: one file per set of colours, and a switcher to pick one.
//!
//! A scheme is a flat JSON object of `name: "#rrggbb"` — the chrome colours
//! and the syntax ones in one namespace, so there is nothing to learn about
//! which half a key belongs to. Anything it does not mention keeps the
//! built-in value, which is what makes a scheme that only re-colours comments
//! two lines long.
//!
//! There are two places they come from: compiled in, and `color-schemes/` in
//! the user folder. The switcher shows both, and the user's are written
//! `user: name` — the same prefix the syntax list uses — so you can always
//! tell which of them is a file you can open and change.
//!
//! Nothing here runs at start-up beyond reading the one scheme in force, and
//! the folder is listed only when the switcher is opened: cost is one small
//! file, never the size of the folder.

use std::path::PathBuf;

use egui::Color32;

use crate::ui::theme::Theme;

/// The prefix a scheme (or a syntax) out of the user's own folder is written
/// with, everywhere one is named.
pub const USER_PREFIX: &str = "user: ";

pub const README: &str = "theme/color-schemes/README.md";

/// The scheme the editor comes up in when nothing says otherwise.
pub const DEFAULT_SCHEME: &str = "dark";

/// The ones compiled in: always there, never in the user's way, and what a
/// broken or missing user scheme falls back to.
pub const BUILT_IN: &[(&str, &str)] = &[
    ("dark", include_str!("../../assets/theme/color-schemes/dark.json")),
    ("light", include_str!("../../assets/theme/color-schemes/light.json")),
];

/// One scheme the switcher can offer: what to show, and what to store in
/// `settings.json` when it is picked.
pub struct Entry {
    /// What the switcher shows — `user: solarized` for one of the user's.
    pub caption: String,
    /// What `color_scheme` is set to: the bare name either way, because a
    /// user scheme shadowing a built-in one of the same name is the user
    /// replacing it, which is the point of the folder.
    pub name: String,
}

/// Every scheme there is, built-ins first and then the user's, each sorted by
/// name. One directory listing — bounded by the folder, and read only when the
/// switcher is opened, never on a frame.
pub fn list() -> Vec<Entry> {
    let mut out: Vec<Entry> = BUILT_IN
        .iter()
        .map(|(name, _)| Entry {
            caption: name.to_string(),
            name: name.to_string(),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));

    let mut user: Vec<Entry> = user_schemes()
        .into_iter()
        .map(|(name, _)| Entry {
            caption: format!("{USER_PREFIX}{name}"),
            name,
        })
        .collect();
    user.sort_by(|a, b| a.name.cmp(&b.name));
    out.extend(user);
    out
}

/// The `.json` files in `color-schemes/`, by the name they go under — the file
/// name without its extension.
fn user_schemes() -> Vec<(String, PathBuf)> {
    let Some(dir) = super::schemes_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.extension()?.eq_ignore_ascii_case("json") {
                return None;
            }
            let name = path.file_stem()?.to_string_lossy().into_owned();
            Some((name, path))
        })
        .collect()
}

/// The text of a scheme by name: the user's copy if there is one, else the
/// built-in. The user's wins, so dropping `dark.json` into the folder is how
/// you change the scheme you already use rather than having to invent a name
/// for your version of it.
fn source(name: &str) -> Option<String> {
    if let Some(dir) = super::schemes_dir() {
        let path = dir.join(format!("{name}.json"));
        if let Ok(text) = std::fs::read_to_string(&path) {
            return Some(text);
        }
    }
    BUILT_IN
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, text)| text.to_string())
}

/// The theme this scheme names, on top of the built-in default.
///
/// A name nothing answers to, or a file that will not parse, leaves the
/// default in force and says so — the editor has to stay readable enough to
/// fix whichever of the two it was.
pub fn theme(name: &str) -> (Theme, Vec<String>) {
    let mut theme = Theme::default();
    let mut errors = Vec::new();
    let Some(text) = source(name) else {
        errors.push(format!("no colour scheme called `{name}`"));
        return (theme, errors);
    };
    let map: std::collections::HashMap<String, String> = match super::jsonc::from_str(&text) {
        Ok(map) => map,
        Err(err) => {
            errors.push(format!("color scheme `{name}`: {err}"));
            return (theme, errors);
        }
    };
    for (key, value) in map {
        let Some(color) = parse_color(&value) else {
            errors.push(format!("color scheme `{name}`: `{key}` is not a colour: {value}"));
            continue;
        };
        if !theme.set_color(&key, color) {
            errors.push(format!("color scheme `{name}`: nothing is called `{key}`"));
        }
    }
    (theme, errors)
}

/// `#rgb`, `#rrggbb` or `#rrggbbaa`. The leading `#` is optional, because
/// half the palettes on the internet are written without it.
pub fn parse_color(text: &str) -> Option<Color32> {
    let hex = text.trim().trim_start_matches('#');
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    let short = |at: usize| {
        u8::from_str_radix(&hex[at..at + 1], 16)
            .ok()
            .map(|v| v * 17)
    };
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

/// A theme written out as a scheme file, every colour under the line that says
/// what it paints. What ships as the built-in schemes, and what a user copies
/// to start one of their own.
pub fn to_jsonc(theme: &Theme) -> String {
    let names: Vec<&str> = Theme::color_names().collect();
    let mut out = String::from("{\n");
    for (index, name) in names.iter().enumerate() {
        let color = theme.color(name).unwrap_or(Color32::BLACK);
        out.push_str(&format!(
            "  // {}\n  {name:?}: {:?}",
            Theme::color_doc(name),
            to_hex(color)
        ));
        out.push_str(if index + 1 == names.len() { "\n" } else { ",\n\n" });
    }
    out.push_str("}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_parse_in_every_spelling() {
        assert_eq!(parse_color("#1e2024"), Some(Color32::from_rgb(30, 32, 36)));
        assert_eq!(parse_color("1e2024"), Some(Color32::from_rgb(30, 32, 36)));
        assert_eq!(parse_color("#fff"), Some(Color32::from_rgb(255, 255, 255)));
        assert_eq!(
            parse_color("#00000080"),
            Some(Color32::from_rgba_unmultiplied(0, 0, 0, 128))
        );
        assert_eq!(parse_color("nope"), None);
        assert_eq!(parse_color("#12345"), None);
    }

    /// Every built-in scheme mentions every colour, parses cleanly, and says
    /// nothing the theme does not know — they are the documentation.
    #[test]
    fn the_built_ins_are_complete_and_clean() {
        for (name, _) in BUILT_IN {
            let (_, errors) = theme(name);
            assert!(errors.is_empty(), "{name}: {errors:?}");
            let text = source(name).unwrap();
            let map: std::collections::HashMap<String, String> =
                super::super::jsonc::from_str(&text).unwrap();
            for key in Theme::color_names() {
                assert!(map.contains_key(key), "{name} does not mention `{key}`");
            }
        }
    }

    /// The shipped `dark.json` is exactly what the code would write, so the
    /// file and the defaults cannot drift.
    #[test]
    fn the_dark_template_is_what_we_would_write() {
        super::super::expect_asset(
            "assets/theme/color-schemes/dark.json",
            BUILT_IN[0].1,
            &to_jsonc(&Theme::default()),
        );
    }
}
