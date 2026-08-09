//! The colours of the *code*: one file per scheme, in `syntaxes-colors/`.
//!
//! Not the colours of the editor — those are `theme/colors.json`, and the two
//! are different questions asked by different people. A scheme here says what a
//! keyword, a string and a deleted line look like; the file next door says what
//! the sidebar, the tab strip and the caret look like. Calling both of them
//! "the theme" is what made "switch colour scheme" sound like it would recolour
//! the window, and this is where that stops.
//!
//! A scheme is a **scope selector list**, which is what Sublime Text and
//! TextMate have always meant by one: `keyword.control` is purple, `string` is
//! green, `markup.inserted` is the green a patch's added lines are drawn in.
//! Nothing in this editor decides which scopes matter — the scheme does, and a
//! scheme with a rule for something we have never heard of colours it anyway.
//! (It used to be a table of about fifty selectors in `sublime.rs` mapping onto
//! twenty named slots, which is why a diff was a grey page: no slot said
//! `markup.inserted`, so nothing could be green.)
//!
//! Two places they come from:
//!
//! - **Compiled in**: the set curated by the `bat` project, through `two-face`
//!   — Dracula, Nord, gruvbox, Solarized, Catppuccin, Monokai, OneHalf,
//!   GitHub and the rest. They are a dependency we already had for the syntax
//!   definitions, and they are maintained by somebody else, which is the whole
//!   argument for using them rather than writing palettes by hand here.
//! - **`syntaxes-colors/` in the user folder**: any `.tmTheme` on the internet,
//!   dropped in. Listed with the `user: ` prefix, like a syntax of theirs.
//!
//! Nothing here runs at start-up beyond reading the one scheme in force, and
//! the folder is listed only when the switcher is opened.

use std::collections::HashMap;
use std::path::PathBuf;

use egui::Color32;
use syntect::highlighting::{Highlighter, Theme, ThemeSet};
use syntect::parsing::{Scope, ScopeStack};

/// The prefix a scheme (or a syntax) out of the user's own folder is written
/// with, everywhere one is named.
pub const USER_PREFIX: &str = "user: ";

/// Where the user drops schemes of their own.
pub const DIR: &str = "syntaxes-colors";
pub const README: &str = "syntaxes-colors/README.md";

/// The scheme the editor comes up in when nothing says otherwise: One Dark,
/// which is the palette this editor has always been drawn in.
pub const DEFAULT: &str = "TwoDark";

/// One scheme the switcher can offer.
pub struct Entry {
    /// What the switcher shows — `user: solarized` for one of the user's.
    pub caption: String,
    /// What `syntax_colors` is set to.
    pub name: String,
}

/// The colours the code is drawn in, and everything that has to be asked of
/// them.
///
/// Held per window, because the scheme is a preference and two windows may be
/// wearing two of them (the eighth rule). Cheap to clone — a `Theme` is a list
/// of some seventy rules.
#[derive(Clone)]
pub struct SyntaxColors {
    /// The name it goes by, which is what `settings.json` stores.
    pub name: String,
    theme: Theme,
    /// What a scope stack with no rule of its own comes to: the scheme's own
    /// foreground.
    pub foreground: Color32,
    /// The scheme's own background, caret and selection. Not used to paint
    /// anything by themselves — that is `colors.json`'s job — but they are
    /// what a window with no colours of its own is dressed from, so a light
    /// scheme brings a light window with it.
    pub background: Color32,
    pub caret: Color32,
    pub selection: Color32,
    pub line_highlight: Color32,
    pub gutter: Color32,
    pub gutter_foreground: Color32,
    /// What the handful of scopes the *interface* names come to — an icon
    /// beside a completion, which has a kind and no text under it to read a
    /// scope stack off. Worked out once, here, because the alternative is
    /// building a `Highlighter` per row of a list.
    named: HashMap<&'static str, Color32>,
    /// Which palette this is, for the columns a [`crate::syntax::HighlightMap`]
    /// keeps: the name and the revision it was read at, so two windows wearing
    /// one scheme share a column and an edited file invalidates it.
    pub key: u64,
}

/// The scopes the interface asks about by name, because there is no text under
/// them to read a stack off: the icon beside a symbol or a completion is a
/// protocol *kind*, and the colour it should wear is the colour that kind's
/// text is drawn in — a function's icon in the colour of functions, a string's
/// in the colour of strings. So the list reads as the file does.
pub const NAMED: &[&str] = &[
    "entity.name.function",
    "entity.name.type",
    "entity.name.namespace",
    "variable",
    "variable.other.member",
    "constant",
    "constant.numeric",
    "string",
    "keyword",
    "keyword.operator",
];

impl Default for SyntaxColors {
    fn default() -> SyntaxColors {
        SyntaxColors::from_theme(DEFAULT.to_string(), built_in(DEFAULT).unwrap_or_default(), 0)
    }
}

impl SyntaxColors {
    /// The scheme this name asks for, at this revision of the user folder.
    ///
    /// A name nothing answers to, or a file that will not parse, leaves the
    /// default in force and says so — the editor has to stay readable enough
    /// to fix whichever of the two it was.
    pub fn load(name: &str, rev: u64) -> (SyntaxColors, Vec<String>) {
        let mut errors = Vec::new();
        // The user's first, so dropping `Dracula.tmTheme` in is how you
        // replace a built-in rather than having to invent a name.
        if let Some(path) = user_path(name) {
            match ThemeSet::get_theme(&path) {
                Ok(theme) => return (SyntaxColors::from_theme(name.to_string(), theme, rev), errors),
                Err(err) => errors.push(format!("{}: {err}", path.display())),
            }
        }
        match built_in(name) {
            Some(theme) => (SyntaxColors::from_theme(name.to_string(), theme, rev), errors),
            None => {
                errors.push(format!("no syntax colours called `{name}`"));
                (SyntaxColors::default(), errors)
            }
        }
    }

    fn from_theme(name: String, theme: Theme, rev: u64) -> SyntaxColors {
        let color = |c: Option<syntect::highlighting::Color>, fallback: Color32| match c {
            Some(c) => Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a),
            None => fallback,
        };
        let s = &theme.settings;
        let foreground = color(s.foreground, Color32::from_rgb(0xc8, 0xcc, 0xd4));
        let background = color(s.background, Color32::from_rgb(0x1e, 0x20, 0x24));
        let highlighter = Highlighter::new(&theme);
        let named = NAMED
            .iter()
            .map(|scope| {
                let stack: Vec<Scope> = scope
                    .parse::<ScopeStack>()
                    .map(|s| s.as_slice().to_vec())
                    .unwrap_or_default();
                (*scope, of_stack(&highlighter, &stack, foreground))
            })
            .collect();
        drop(highlighter);
        SyntaxColors {
            key: key_of(&name, rev),
            name,
            foreground,
            background,
            caret: color(s.caret, foreground),
            selection: color(s.selection, Color32::from_rgb(0x2f, 0x4c, 0x6d)),
            line_highlight: color(s.line_highlight, background),
            gutter: color(s.gutter, background),
            gutter_foreground: color(s.gutter_foreground, foreground),
            named,
            theme,
        }
    }

    /// What each of these stacks comes to. One `Highlighter` for the lot, so
    /// the selectors are prepared once per window of lines rather than once
    /// per run.
    pub fn palette(&self, stacks: &[Box<[Scope]>]) -> Vec<Color32> {
        let highlighter = Highlighter::new(&self.theme);
        stacks
            .iter()
            .map(|stack| of_stack(&highlighter, stack, self.foreground))
            .collect()
    }

    /// The colour of a scope the interface named — see [`NAMED`]. A scope that
    /// is not in the list is the plain foreground, which is what an icon for a
    /// kind nobody mapped should be.
    pub fn of_named(&self, scope: &str) -> Color32 {
        self.named.get(scope).copied().unwrap_or(self.foreground)
    }
}

fn of_stack(highlighter: &Highlighter, stack: &[Scope], fallback: Color32) -> Color32 {
    let c = highlighter.style_for_stack(stack).foreground;
    // A colour with no alpha is an ANSI palette *index* rather than a colour —
    // the terminal schemes write them, and drawing one would be invisible text.
    match c.a {
        0 => fallback,
        _ => Color32::from_rgb(c.r, c.g, c.b),
    }
}

/// A scheme's identity as one number: which one, and when it was read. Two
/// windows wearing one scheme share the colours a map was resolved into; a
/// scheme edited on disk bumps the revision, so the old columns stop matching.
fn key_of(name: &str, rev: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    rev.hash(&mut hasher);
    hasher.finish()
}

/// The set compiled in, read once.
///
/// `two_face::theme::extra()` deserialises a dump every time it is called, and
/// this is asked whenever a window is dressed — so it is answered once and
/// kept. The themes inside it are decompressed lazily and individually, so
/// this costs the index and not thirty-two palettes.
fn set() -> &'static two_face::theme::EmbeddedLazyThemeSet {
    static SET: std::sync::OnceLock<two_face::theme::EmbeddedLazyThemeSet> =
        std::sync::OnceLock::new();
    SET.get_or_init(two_face::theme::extra)
}

/// The compiled-in set, by name. Themes whose colours are ANSI palette indices
/// rather than colours (`ansi`, `base16`, `base16-256`) are not offered: they
/// are written for a terminal that has its own sixteen colours, and here they
/// come out as text with no alpha, which is text nobody can see.
fn built_in(name: &str) -> Option<Theme> {
    let set = set();
    let named = two_face::theme::EmbeddedLazyThemeSet::theme_names()
        .iter()
        .find(|theme| theme.as_name() == name)?;
    let theme = set.get(*named);
    is_visible(theme).then(|| theme.clone())
}

fn is_visible(theme: &Theme) -> bool {
    theme.settings.foreground.is_none_or(|c| c.a == 255)
}

/// Every scheme there is, the built-ins first and then the user's, each sorted
/// by name. One directory listing, and only when the switcher is opened.
pub fn list() -> Vec<Entry> {
    let set = set();
    let mut out: Vec<Entry> = two_face::theme::EmbeddedLazyThemeSet::theme_names()
        .iter()
        .filter(|name| is_visible(set.get(**name)))
        .map(|name| Entry {
            caption: name.as_name().to_string(),
            name: name.as_name().to_string(),
        })
        .collect();
    out.sort_by_key(|entry| entry.name.to_lowercase());

    let mut user: Vec<Entry> = user_schemes()
        .into_iter()
        .map(|(name, _)| Entry {
            caption: format!("{USER_PREFIX}{name}"),
            name,
        })
        .collect();
    user.sort_by_key(|entry| entry.name.to_lowercase());
    out.extend(user);
    out
}

/// Where the user's schemes live.
pub fn dir() -> Option<PathBuf> {
    super::dir().map(|d| d.join(DIR))
}

/// The `.tmTheme` files in it, by the name they go under — the file name
/// without its extension.
fn user_schemes() -> Vec<(String, PathBuf)> {
    let Some(dir) = dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.extension()?.eq_ignore_ascii_case("tmTheme") {
                return None;
            }
            let name = path.file_stem()?.to_string_lossy().into_owned();
            Some((name, path))
        })
        .collect()
}

/// The user's file for this name, if there is one.
fn user_path(name: &str) -> Option<PathBuf> {
    let path = dir()?.join(format!("{name}.tmTheme"));
    path.exists().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default has to be a scheme that exists, or the editor comes up
    /// grey and says so about itself.
    #[test]
    fn the_default_scheme_is_one_of_the_built_ins() {
        assert!(built_in(DEFAULT).is_some());
        let (colors, errors) = SyntaxColors::load(DEFAULT, 0);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(colors.name, DEFAULT);
    }

    /// The switcher offers real schemes only: the terminal palettes are
    /// colourless by design and would be an invisible page.
    #[test]
    fn the_terminal_palettes_are_not_offered() {
        let names: Vec<String> = list().into_iter().map(|e| e.name).collect();
        assert!(names.contains(&DEFAULT.to_string()));
        assert!(names.contains(&"Dracula".to_string()));
        for terminal in ["ansi", "base16", "base16-256"] {
            assert!(!names.contains(&terminal.to_string()), "{terminal} is offered");
        }
    }

    /// A name nothing answers to leaves an editor that is still readable
    /// enough to fix the typo, and says what was wrong.
    #[test]
    fn a_name_nothing_answers_to_is_reported_not_obeyed() {
        let (colors, errors) = SyntaxColors::load("no such scheme", 0);
        assert_eq!(colors.name, DEFAULT);
        assert_eq!(errors.len(), 1);
    }

    /// The point of the whole change: a patch is green and red, and neither
    /// this file nor any other in the editor says the word `diff`.
    #[test]
    fn a_patch_is_green_and_red_because_the_scheme_says_so() {
        let (colors, _) = SyntaxColors::load(DEFAULT, 0);
        let stack = |text: &str| -> Box<[Scope]> {
            Box::from(text.parse::<ScopeStack>().unwrap().as_slice())
        };
        let stacks = [
            stack("source.diff"),
            stack("source.diff markup.inserted.diff"),
            stack("source.diff markup.deleted.diff"),
        ];
        let painted = colors.palette(&stacks);
        let (plain, added, gone) = (painted[0], painted[1], painted[2]);
        assert_ne!(added, plain, "an added line is not the plain foreground");
        assert_ne!(gone, plain, "a removed line is not the plain foreground");
        assert!(added.g() > added.r(), "an added line is green: {added:?}");
        assert!(gone.r() > gone.g(), "a removed line is red: {gone:?}");
    }

    /// The interface's own scopes have to be answered by every scheme, since
    /// an icon has no text under it to read a stack off.
    #[test]
    fn the_named_scopes_are_answered() {
        let (colors, _) = SyntaxColors::load(DEFAULT, 0);
        for scope in NAMED {
            assert_ne!(
                colors.of_named(scope),
                Color32::TRANSPARENT,
                "{scope} has no colour"
            );
        }
        assert_eq!(colors.of_named("nothing.at.all"), colors.foreground);
    }
}
