//! The colours of the *code*: one file per scheme, in `syntaxes-colors/`.
//!
//! Not the colours of the editor — those are `theme/colors.json`, and the two
//! are different questions asked by different people. A scheme here says what a
//! keyword, a string and a deleted line look like; the file next door says what
//! the sidebar, the tab strip, the gutter, the caret and the page itself look
//! like. Calling both of them "the theme" is what made "switch colour scheme"
//! sound like it would recolour the window.
//!
//! **It reaches the code and nothing else.** A scheme is asked one question —
//! what colour is text under this scope stack — and it answers for the runs it
//! recognises inside a document and inside a popup showing code. It has no say
//! in the background behind them, the caret, the selection, the line numbers,
//! the menus or anything else: those are the editor's, they are in
//! `colors.json`, and picking a different scheme does not move one of them.
//! Text a scheme says nothing about is drawn in `text`, the editor's own
//! colour for ordinary text, which is why a scheme aimed at a light page is
//! still readable here.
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
//! - **Compiled in**: the set curated by the `bat` project, fetched by
//!   `build.rs` out of the same clone the third-party definitions come from —
//!   Dracula, Nord, gruvbox, Solarized, Catppuccin, Monokai, OneHalf, GitHub
//!   and the rest — with `syntect`'s own bundled schemes underneath them.
//!   They are maintained by somebody else, which is the whole argument for
//!   using them rather than writing palettes by hand here.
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

/// The scheme the editor comes up in when nothing says otherwise.
pub const DEFAULT: &str = "Monokai Extended";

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
/// One for the editor, because a scheme is a preference (the eighth rule) and
/// what code looks like is not a question two windows can answer differently.
/// Cheap to clone — a `Theme` is a list of some seventy rules.
#[derive(Clone)]
pub struct SyntaxColors {
    /// The name it goes by, which is what `editor.json` stores.
    pub name: String,
    theme: Theme,
    /// What the handful of scopes the *interface* names come to — an icon
    /// beside a completion, which has a kind and no text under it to read a
    /// scope stack off. Worked out once, here, because the alternative is
    /// building a `Highlighter` per row of a list.
    named: HashMap<&'static str, Option<Color32>>,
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
        let highlighter = Highlighter::new(&theme);
        let named = NAMED
            .iter()
            .map(|scope| {
                let stack: Vec<Scope> = scope
                    .parse::<ScopeStack>()
                    .map(|stack| stack.as_slice().to_vec())
                    .unwrap_or_default();
                (*scope, of_stack(&highlighter, &stack))
            })
            .collect();
        drop(highlighter);
        SyntaxColors {
            key: key_of(&name, rev),
            name,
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

    /// What each of these stacks comes to, and `None` for a stack this scheme
    /// says nothing about.
    ///
    /// `None` rather than a colour of the scheme's own, because the colour of
    /// text nothing has an opinion about is the *editor's* — `text` in
    /// `colors.json`, which is the colour of ordinary text in the document and
    /// in the chrome alike. A scheme colours the code it recognises and
    /// nothing else; it is not a second opinion about what a window is.
    pub fn colors_of(
        &self,
        highlighter: &Highlighter,
        stacks: &[Box<[Scope]>],
    ) -> Vec<Option<Color32>> {
        stacks
            .iter()
            .map(|stack| of_stack(highlighter, stack))
            .collect()
    }

    /// The same, for a caller with one table to colour and no reason to hold
    /// the rules afterwards.
    pub fn palette(&self, stacks: &[Box<[Scope]>]) -> Vec<Option<Color32>> {
        self.colors_of(&self.highlighter(), stacks)
    }

    /// The colour of a scope the interface named — see [`NAMED`]. `None` for a
    /// scope this scheme says nothing about, and for one that is not on the
    /// list at all.
    pub fn of_named(&self, scope: &str) -> Option<Color32> {
        self.named.get(scope).copied().flatten()
    }
}

/// What a scheme says about this stack, and nothing if it says nothing.
///
/// `style_mod_for_stack` rather than `style_for_stack`: the second one fills
/// the gaps with the scheme's own default foreground, which is exactly the
/// answer that must not be given here — "no rule matched" and "a rule that
/// happens to name the default" would come back as the same colour, and the
/// editor's own `text` would never be used for the code it is the colour of.
fn of_stack(highlighter: &Highlighter, stack: &[Scope]) -> Option<Color32> {
    let c = highlighter.style_mod_for_stack(stack).foreground?;
    // A colour with no alpha is an ANSI palette *index* rather than a colour —
    // the terminal schemes write them, and drawing one would be invisible text.
    (c.a == 255).then(|| Color32::from_rgb(c.r, c.g, c.b))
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

/// The schemes `build.rs` fetched, as one compressed dump.
///
/// `.tmTheme` files harvested out of the same clone the third-party
/// definitions come from — around thirty of them, the ones `bat` curates.
static COMPILED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/schemes.themedump"));

/// Every licence those schemes and definitions asked to travel with, as one
/// gzipped document. Compressed in the binary and decompressed only in
/// [`acknowledgements`] — it is half a megabyte of licence text, wanted once,
/// by somebody who asked to read it.
static LICENCES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/licences.gz"));

/// Every scheme compiled in, read once.
///
/// Two dumps, joined: the ones fetched above, and `syntect`'s own bundled
/// schemes underneath them — which is where `base16-ocean`, `base16-mocha`,
/// `base16-eighties` and `InspiredGitHub` come from, none of which `bat`
/// carries. Decompressing them is a few milliseconds and this is asked
/// whenever a window is dressed, so it is answered once and kept.
fn set() -> &'static ThemeSet {
    static SET: std::sync::OnceLock<ThemeSet> = std::sync::OnceLock::new();
    SET.get_or_init(|| {
        let mut set = ThemeSet::load_defaults();
        let fetched: ThemeSet = syntect::dumps::from_binary(COMPILED);
        // Ours on top: where a name is in both, the fetched one is the copy
        // somebody is still maintaining.
        set.themes.extend(fetched.themes);
        set
    })
}

/// The compiled-in set, by name. Themes whose colours are ANSI palette indices
/// rather than colours (`ansi`, `base16`, `base16-256`) are not offered: they
/// are written for a terminal that has its own sixteen colours, and here they
/// come out as text with no alpha, which is text nobody can see.
fn built_in(name: &str) -> Option<Theme> {
    let theme = set().themes.get(name)?;
    is_visible(theme).then(|| theme.clone())
}

fn is_visible(theme: &Theme) -> bool {
    theme.settings.foreground.is_none_or(|c| c.a == 255)
}

/// Every scheme there is, the built-ins first and then the user's, each sorted
/// by name. One directory listing, and only when the switcher is opened.
pub fn list() -> Vec<Entry> {
    let mut out: Vec<Entry> = set()
        .themes
        .iter()
        .filter(|(_, theme)| is_visible(theme))
        .map(|(name, _)| Entry {
            caption: name.clone(),
            name: name.clone(),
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
/// Around three hundred `.sublime-syntax` files and thirty-odd schemes are
/// compiled into this binary, and several of their licences ask to be carried
/// with them. `build.rs` harvests every `LICENSE` it finds beside a definition
/// or a scheme it fetched, so this cannot fall out of step with what is
/// actually shipped the way a hand-written notice would.
///
/// Inflated from an embedded blob, which is why it is not done on the UI
/// thread: it is half a megabyte of licence text, wanted once, by somebody who
/// asked to read it.
pub fn acknowledgements() -> String {
    use std::io::Read;
    let mut out = String::from(
        "# Acknowledgements\n\n\
         The syntax definitions and the colour schemes compiled into this editor \n\
         are other people's work. The third-party ones are curated by the `bat` \n\
         project and fetched from the repositories it pins; these are the \n\
         licences that ask to travel with them.\n\n\
         Sublime's own definitions are fetched from `sublimehq/Packages` and \n\
         its licence is the first section below. The parser is `syntect`, \n\
         under its own licence.\n\n",
    );
    let mut text = String::new();
    if flate2::read::GzDecoder::new(LICENCES)
        .read_to_string(&mut text)
        .is_ok()
    {
        out.push_str(&text);
    }
    // The emoji font is compiled in too, and its licence asks to travel with it.
    out.push_str("\n\n# Noto Emoji\n\n");
    out.push_str(crate::workers::glyphs::EMOJI_LICENCE);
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

    /// Sublime's own licence is compiled in, and it is the primary set's.
    ///
    /// It was the one licence here that did not travel. `fetch` stages only
    /// `.sublime-syntax` and `.tmPreferences` out of the archive and empties
    /// `Packages/` before writing them, so `Packages/LICENSE` was deleted by
    /// every refresh and never put back — while `fetch_extra` had been
    /// harvesting the third-party ones all along. It survived in the
    /// repository only because nobody had refreshed since it was committed,
    /// and the next refresh would have taken it silently.
    ///
    /// The licence rule says other people's work travels with the file that
    /// says what may be done with it, and these definitions answer for most
    /// files this editor opens.
    #[test]
    fn sublimes_own_licence_travels_with_its_definitions() {
        let text = acknowledgements();
        assert!(
            text.contains("Syntax definitions (Sublime Text)"),
            "no section for the set that answers for most files"
        );
        // A phrase out of the licence itself, so an empty section fails:
        // a heading with nothing under it is what losing the file looks like.
        assert!(
            text.contains("Permission to copy, use, modify, sell and distribute"),
            "the section is there and the licence text is not"
        );
        // And the third-party ones are still there beside it — the bucket
        // Sublime's went into must not have displaced them.
        assert!(text.contains("## Colour schemes"));
        assert!(text.contains("## Syntax definitions\n"));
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
        let added = painted[1].expect("an added line is coloured");
        let gone = painted[2].expect("a removed line is coloured");
        // The line neither of them is on: this scheme says nothing about
        // plain diff text, so the editor's own `text` draws it.
        assert_eq!(painted[0], None, "the scheme claims plain text");
        assert!(added.g() > added.r(), "an added line is green: {added:?}");
        assert!(gone.r() > gone.g(), "a removed line is red: {gone:?}");
    }

    /// Every scheme that is offered has to be one somebody can read: an
    /// opaque answer wherever it has one at all. This is what keeps the
    /// terminal palettes out — their colours are ANSI *indices* with no
    /// alpha, which come out as invisible text rather than as an error.
    #[test]
    fn every_scheme_offered_is_one_you_could_read() {
        let stack = |text: &str| -> Box<[Scope]> {
            Box::from(text.parse::<ScopeStack>().unwrap().as_slice())
        };
        let code = [
            stack("source.rust"),
            stack("source.rust keyword.control"),
            stack("source.rust string.quoted.double"),
            stack("source.rust comment.line"),
        ];
        for entry in list() {
            let (colors, errors) = SyntaxColors::load(&entry.name, 0);
            assert!(errors.is_empty(), "{}: {errors:?}", entry.name);
            let painted = colors.palette(&code);
            // A scheme has to colour *something*, or picking it does nothing
            // at all and the palette is offering an empty answer.
            assert!(
                painted.iter().filter(|c| c.is_some()).count() >= 2,
                "{}: colours nothing",
                entry.name
            );
            for color in painted.iter().flatten() {
                assert_eq!(color.a(), 255, "{}: not opaque", entry.name);
            }
            for scope in NAMED {
                if let Some(color) = colors.of_named(scope) {
                    assert_eq!(color.a(), 255, "{}: {scope} is not opaque", entry.name);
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
        assert!(text.contains("sublimehq/Packages"));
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

    /// The interface's own scopes are ones a scheme can answer: an icon beside
    /// a completion has no text under it to read a stack off, so it names a
    /// scope and the scheme says what colour that is.
    ///
    /// What is guarded is the table, not every scheme. `of_named` is `None`
    /// where a scheme has no rule — deliberately, so the caller can draw the
    /// editor's own colour for text rather than the scheme's foreground — and
    /// the scheme the editor comes up in has no rule for a bare `variable`,
    /// which is a variable drawn as plain text and not a broken table.
    #[test]
    fn the_named_scopes_are_answered() {
        let (colors, _) = SyntaxColors::load("TwoDark", 0);
        for scope in NAMED {
            assert!(colors.of_named(scope).is_some(), "{scope} has no colour");
        }
        let (default, _) = SyntaxColors::load(DEFAULT, 0);
        assert!(
            NAMED.iter().filter(|s| default.of_named(s).is_some()).count() > NAMED.len() / 2,
            "the scheme we come up in answers hardly any of them"
        );
        assert_eq!(colors.of_named("nothing.at.all"), None);
        assert_eq!(default.of_named("nothing.at.all"), None);
    }
}



