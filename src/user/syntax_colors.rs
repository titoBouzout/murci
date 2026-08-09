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
    /// The name it goes by, which is what `editor.json` stores.
    pub name: String,
    theme: Theme,
    /// What a scope stack with no rule of its own comes to: the scheme's own
    /// foreground. Always answered — a scheme with no foreground is not a
    /// scheme anybody could read.
    pub foreground: Color32,
    pub background: Color32,
    /// The rest of what a scheme says about the *view* rather than about the
    /// text, and every one of them optional because that is how the files are:
    /// of the thirty-two compiled in, thirty-one name a caret, nineteen name a
    /// line-number colour, seven a misspelling and five an accent. What is not
    /// named is worked out from the two above — see
    /// [`crate::user::colors::Colors::from_syntax`] — and keeping the
    /// `Option`s here rather than filling them in is what lets that decision
    /// live in one place, next to the colour it is deciding.
    pub caret: Option<Color32>,
    pub selection: Option<Color32>,
    pub line_highlight: Option<Color32>,
    pub gutter_foreground: Option<Color32>,
    /// What Sublime marks a misspelled word with, which is exactly what the
    /// prose checker underlines here.
    pub misspelling: Option<Color32>,
    /// The scheme's own idea of what marks the thing in force.
    pub accent: Option<Color32>,
    /// The indentation guide.
    pub guide: Option<Color32>,
    /// What a matching pair of tags is tinted with.
    pub tags: Option<Color32>,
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
    /// The default scheme, read once.
    ///
    /// `Theme::default()` asks for this, and so does everything that builds a
    /// window before the settings have been read — twice over, since the
    /// interface's colours are derived from it. Reading it is a decompression
    /// and seventy selectors prepared, so it is answered once and cloned.
    fn default() -> SyntaxColors {
        static DEFAULT_COLORS: std::sync::OnceLock<SyntaxColors> = std::sync::OnceLock::new();
        DEFAULT_COLORS
            .get_or_init(|| {
                SyntaxColors::from_theme(
                    DEFAULT.to_string(),
                    built_in(DEFAULT).unwrap_or_default(),
                    0,
                )
            })
            .clone()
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
        let s = &theme.settings;
        // A colour with no alpha is an ANSI palette *index* rather than a
        // colour — the terminal schemes write them — so it is not one.
        let color = |c: Option<syntect::highlighting::Color>| {
            c.filter(|c| c.a == 255)
                .map(|c| Color32::from_rgb(c.r, c.g, c.b))
        };
        let foreground = color(s.foreground).unwrap_or(Color32::from_rgb(0xc8, 0xcc, 0xd4));
        let background = color(s.background).unwrap_or(Color32::from_rgb(0x1e, 0x20, 0x24));
        let highlighter = Highlighter::new(&theme);
        let named = NAMED
            .iter()
            .map(|scope| {
                let stack: Vec<Scope> = scope
                    .parse::<ScopeStack>()
                    .map(|stack| stack.as_slice().to_vec())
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
            caret: color(s.caret),
            selection: color(s.selection),
            line_highlight: color(s.line_highlight),
            gutter_foreground: color(s.gutter_foreground),
            misspelling: color(s.misspelling),
            accent: color(s.accent),
            guide: color(s.guide),
            // The colour of the tag itself first, and the one Sublime tints
            // the *contents* between a pair only if that is all there is.
            tags: color(s.tags_foreground),
            named,
            theme,
        }
    }

    /// The scheme's rules, prepared for matching.
    ///
    /// Built once and handed to [`SyntaxColors::colors_of`] as many times as
    /// there are documents to re-colour: it is a property of the scheme, not
    /// of the text, and a scheme swapped with fifty files open would otherwise
    /// prepare the same seventy selectors fifty times.
    pub fn highlighter(&self) -> Highlighter<'_> {
        Highlighter::new(&self.theme)
    }

    /// What each of these stacks comes to.
    pub fn colors_of(&self, highlighter: &Highlighter, stacks: &[Box<[Scope]>]) -> Vec<Color32> {
        stacks
            .iter()
            .map(|stack| of_stack(highlighter, stack, self.foreground))
            .collect()
    }

    /// The same, for a caller with one table to colour and no reason to hold
    /// the rules afterwards.
    pub fn palette(&self, stacks: &[Box<[Scope]>]) -> Vec<Color32> {
        self.colors_of(&self.highlighter(), stacks)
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
///
/// The obvious spelling first, which is one stat and the answer almost always
/// — and then the folder, because the switcher lists a `.tmtheme` as readily
/// as a `.tmTheme` and a name that can be picked has to be a name that can be
/// loaded. Two code paths that have to agree about what a scheme file is, so
/// the second one asks the first.
fn user_path(name: &str) -> Option<PathBuf> {
    let path = dir()?.join(format!("{name}.tmTheme"));
    if path.exists() {
        return Some(path);
    }
    pick(name, user_schemes())
}

/// The file out of a listing that goes by this name. Split out so that the
/// half which has to agree with [`user_schemes`] can be asked without a
/// folder to put files in — the user folder is the user's, tests included.
fn pick(name: &str, listed: Vec<(String, PathBuf)>) -> Option<PathBuf> {
    listed
        .into_iter()
        .find(|(stem, _)| stem == name)
        .map(|(_, path)| path)
}

/// Who the syntax definitions and the colour schemes belong to.
///
/// Around two hundred `.sublime-syntax` files and thirty-odd schemes are
/// compiled into this binary, and several of their licences ask to be carried
/// with them. `two-face` keeps the ones that *require* acknowledgement beside
/// the data itself, so this cannot fall out of step with what is actually
/// shipped the way a hand-written notice would.
///
/// Deserialised from an embedded blob, which is why it is not done on the UI
/// thread: it is a few hundred kilobytes of licence text, wanted once, by
/// somebody who asked to read it.
pub fn acknowledgements() -> String {
    let listing = two_face::acknowledgement::listing();
    let mut out = String::from(
        "# Acknowledgements\n\n         The syntax definitions and the colour schemes compiled into this editor \n         are other people's work, curated by the `bat` project and carried here \n         by the `two-face` crate. These are the licences that ask to travel with \n         them.\n\n         The full listing, including the licences that do not require this notice, \n         is at\n",
    );
    out.push_str(two_face::acknowledgement::url());
    out.push_str("\n\n");
    for (what, licenses) in [
        ("Syntax definitions", listing.for_syntaxes()),
        ("Colour schemes", listing.for_themes()),
    ] {
        out.push_str(&format!("## {what}\n\n"));
        for license in licenses {
            out.push_str(&format!(
                "### {}\n\n```text\n{}\n```\n\n",
                license.rel_path.display(),
                license.text.trim_end()
            ));
        }
    }
    out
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

    /// Every scheme that is offered has to be one somebody can read: text
    /// that is not the page it is on, and an opaque answer for each of the
    /// scopes the interface names. This is what keeps the terminal palettes
    /// out — their colours are ANSI *indices* with no alpha, which come out as
    /// invisible text rather than as an error.
    #[test]
    fn every_scheme_offered_is_one_you_could_read() {
        for entry in list() {
            let (colors, errors) = SyntaxColors::load(&entry.name, 0);
            assert!(errors.is_empty(), "{}: {errors:?}", entry.name);
            assert_ne!(
                colors.foreground, colors.background,
                "{}: the text is the page",
                entry.name
            );
            for scope in NAMED {
                let color = colors.of_named(scope);
                assert_eq!(color.a(), 255, "{}: {scope} is not opaque", entry.name);
            }
            // And what a scheme says about the view is either a colour or
            // nothing — never a colour that cannot be painted.
            for (what, color) in [
                ("caret", colors.caret),
                ("selection", colors.selection),
                ("line_highlight", colors.line_highlight),
                ("gutter_foreground", colors.gutter_foreground),
                ("accent", colors.accent),
                ("guide", colors.guide),
                ("misspelling", colors.misspelling),
                ("tags", colors.tags),
            ] {
                if let Some(color) = color {
                    assert_eq!(color.a(), 255, "{}: {what} is not opaque", entry.name);
                }
            }
        }
    }

    /// Two windows wearing one scheme share the colours a map was resolved
    /// into, and a scheme read again does not: that is the whole of what the
    /// key is for.
    #[test]
    fn the_key_says_which_scheme_and_when() {
        let (first, _) = SyntaxColors::load(DEFAULT, 7);
        let (again, _) = SyntaxColors::load(DEFAULT, 7);
        assert_eq!(first.key, again.key, "one scheme, one column");
        let (later, _) = SyntaxColors::load(DEFAULT, 8);
        assert_ne!(first.key, later.key, "a re-read is not the same colours");
        let (other, _) = SyntaxColors::load("Nord", 7);
        assert_ne!(first.key, other.key, "two schemes are two columns");
    }

    /// The licences that ask to be carried with the data are carried with
    /// it — and they come from beside the data, so a definition added
    /// upstream brings its own.
    #[test]
    fn the_acknowledgements_name_what_is_shipped() {
        let text = acknowledgements();
        assert!(text.contains("## Syntax definitions"));
        assert!(text.contains("## Colour schemes"));
        assert!(text.contains(two_face::acknowledgement::url()));
        // Not an empty list dressed as one: there really are licences in here.
        assert!(text.matches("```text").count() > 4, "{text}");
    }

    /// A scheme that can be picked has to be a scheme that can be loaded.
    /// The switcher lists whatever spells its extension `.tmTheme` in any
    /// case — that is what `user_schemes` accepts — while loading rebuilt the
    /// file name in one case only, so a `solarized.tmtheme` was offered and
    /// then answered "no such scheme". The two halves are asked the same
    /// question here.
    #[test]
    fn a_scheme_the_switcher_offers_is_one_that_loads() {
        let listed = vec![
            ("solarized".to_string(), PathBuf::from("/x/solarized.tmtheme")),
            ("Dracula".to_string(), PathBuf::from("/x/Dracula.tmTheme")),
        ];
        assert_eq!(
            pick("solarized", listed.clone()),
            Some(PathBuf::from("/x/solarized.tmtheme"))
        );
        assert_eq!(
            pick("Dracula", listed.clone()),
            Some(PathBuf::from("/x/Dracula.tmTheme"))
        );
        // A name is a name: the file's stem is what it is called, and nothing
        // else in the folder answers to it.
        assert_eq!(pick("SOLARIZED", listed.clone()), None);
        assert_eq!(pick("nothing", listed), None);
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



