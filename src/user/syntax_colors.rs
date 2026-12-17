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
//!
//! **Customising one is Sublime's way**: `<scheme>.sublime-color-scheme` beside
//! the schemes holds `variables` and `rules` laid over the scheme of that name,
//! built-in or not. The scope colour picker writes its rules there.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use egui::Color32;
use syntect::highlighting::{
    Highlighter, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSet,
};
use syntect::parsing::{Scope, ScopeStack};

/// The prefix a scheme (or a syntax) out of the user's own folder is written
/// with, everywhere one is named.
pub const USER_PREFIX: &str = "user: ";

/// Where the user drops schemes of their own.
pub const DIR: &str = "syntaxes-colors";
/// The extension of a scheme's overrides, as Sublime names them.
pub const OVERRIDES: &str = "sublime-color-scheme";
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
    /// The scheme as it was read, before the overrides.
    base: Theme,
    /// What the user laid over it, as the overrides file holds it.
    pub overrides: Overrides,
    /// `base` with `overrides` resolved on top: what a `Highlighter` is built
    /// from, rebuilt whenever either is replaced.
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
                    Overrides::default(),
                    0,
                )
                .0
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
        let (name, base, mut errors) = base_theme(name);
        let (overrides, more) = Overrides::read(name);
        errors.extend(more);
        let (colors, more) = SyntaxColors::from_theme(name.to_string(), base, overrides, rev);
        errors.extend(more);
        (colors, errors)
    }

    /// The same scheme with `scope` drawn in `rgba`: the rule for exactly that
    /// selector replaced, or added last so it wins a tie as in Sublime.
    pub fn with_rule(&self, scope: &str, rgba: [u8; 4], rev: u64) -> (SyntaxColors, Vec<String>) {
        let mut overrides = self.overrides.clone();
        overrides.set_foreground(scope, rgba);
        SyntaxColors::from_theme(self.name.clone(), self.base.clone(), overrides, rev)
    }

    /// The colour this stack is drawn in, and `None` where the scheme says
    /// nothing. For a single question; a window of them goes through `palette`.
    pub fn of_scopes(&self, stack: &[Scope]) -> Option<Color32> {
        of_stack(&Highlighter::new(&self.theme), stack)
    }

    fn from_theme(
        name: String,
        base: Theme,
        overrides: Overrides,
        rev: u64,
    ) -> (SyntaxColors, Vec<String>) {
        let mut theme = base.clone();
        let errors = overrides.lay_over(&mut theme, &name);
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
        let colors = SyntaxColors {
            key: key_of(&name, rev),
            name,
            base,
            overrides,
            named,
            theme,
        };
        (colors, errors)
    }

    /// What each of these stacks comes to, and `None` for a stack this scheme
    /// says nothing about.
    ///
    /// `None` rather than a colour of the scheme's own, because the colour of
    /// text nothing has an opinion about is the *editor's* — `text` in
    /// `colors.json`, which is the colour of ordinary text in the document and
    /// in the chrome alike. A scheme colours the code it recognises and
    /// nothing else; it is not a second opinion about what a window is.
    ///
    /// Through `memo`, because every map that arrives — one a keystroke — is
    /// mostly the stacks the last one had, and matching them against the
    /// scheme's selectors again was a sixth of the frame loop's time.
    pub fn palette(&self, memo: &mut StackColors, stacks: &[Box<[Scope]>]) -> Vec<Option<Color32>> {
        if memo.key != Some(self.key) || memo.colors.len() > StackColors::MAX {
            memo.colors.clear();
            memo.key = Some(self.key);
        }
        // Prepared only when a stack is new: on most maps none is.
        let mut highlighter: Option<Highlighter> = None;
        stacks
            .iter()
            .map(|stack| match memo.colors.get(&**stack) {
                Some(color) => *color,
                None => {
                    let highlighter = highlighter.get_or_insert_with(|| Highlighter::new(&self.theme));
                    let color = of_stack(highlighter, stack);
                    memo.colors.insert(stack.clone(), color);
                    color
                }
            })
            .collect()
    }

    /// The colour of a scope the interface named — see [`NAMED`]. `None` for a
    /// scope this scheme says nothing about, and for one that is not on the
    /// list at all.
    pub fn of_named(&self, scope: &str) -> Option<Color32> {
        self.named.get(scope).copied().flatten()
    }
}

/// The scheme this name asks for, before any overrides, and the name it
/// answers to.
///
/// A name nothing answers to, or a file that will not parse, leaves the
/// default in force and says so — the editor has to stay readable enough to
/// fix whichever of the two it was.
fn base_theme(name: &str) -> (&str, Theme, Vec<String>) {
    let mut errors = Vec::new();
    // The user's first, so dropping `Dracula.tmTheme` in is how you replace a
    // built-in rather than having to invent a name.
    if let Some(path) = user_path(name) {
        match ThemeSet::get_theme(&path) {
            Ok(theme) => return (name, theme, errors),
            Err(err) => errors.push(format!("{}: {err}", path.display())),
        }
    }
    // Already decoded by the first window, which is dressed in it before the
    // settings are read.
    if name == DEFAULT {
        return (name, SyntaxColors::default().base, errors);
    }
    match built_in(name) {
        Some(theme) => (name, theme, errors),
        None => {
            errors.push(format!("no syntax colours called `{name}`"));
            (DEFAULT, SyntaxColors::default().base, errors)
        }
    }
}

/// A `.sublime-color-scheme` laid over a scheme: Sublime's "Customize Color
/// Scheme" file. Only `variables` and `rules` mean anything here — a scheme
/// never colours the chrome — and a rule's other keys are kept as they were
/// so rewriting the file loses nothing but its comments.
#[derive(Clone, Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Overrides {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<String, String>,
    pub rules: Vec<Rule>,
    /// `name`, `globals` and anything else, kept for the next write.
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Rule {
    pub scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    /// `name`, `background`, `font_style` and the rest, kept for the next write.
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl Overrides {
    /// The overrides of the scheme of this name, and what is wrong with them.
    /// No file is no overrides, and nothing to say.
    fn read(name: &str) -> (Overrides, Vec<String>) {
        let Some(path) = overrides_path(name) else {
            return (Overrides::default(), Vec::new());
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return (Overrides::default(), Vec::new());
            }
            Err(err) => return (Overrides::default(), vec![format!("{}: {err}", path.display())]),
        };
        match super::jsonc::from_str(&text) {
            Ok(overrides) => (overrides, Vec::new()),
            Err(err) => (Overrides::default(), vec![format!("{}: {err}", path.display())]),
        }
    }

    /// Append every rule to `theme`, after its own: Sublime's order, so on an
    /// equal score the override wins (syntect's sort is stable).
    fn lay_over(&self, theme: &mut Theme, name: &str) -> Vec<String> {
        let mut errors = Vec::new();
        for rule in &self.rules {
            let Some(text) = rule.foreground.as_deref() else {
                continue;
            };
            let selector = match rule.scope.parse::<ScopeSelectors>() {
                Ok(selector) => selector,
                Err(err) => {
                    errors.push(format!("{name}.{OVERRIDES}: `{}`: {err}", rule.scope));
                    continue;
                }
            };
            let Some([r, g, b, a]) = self.resolve(text) else {
                errors.push(format!("{name}.{OVERRIDES}: `{}` is not a colour: {text}", rule.scope));
                continue;
            };
            theme.scopes.push(ThemeItem {
                scope: selector,
                style: StyleModifier {
                    foreground: Some(syntect::highlighting::Color { r, g, b, a }),
                    background: None,
                    font_style: None,
                },
            });
        }
        errors
    }

    /// A colour as Sublime writes one: CSS, or `var(name)` out of `variables`.
    fn resolve(&self, text: &str) -> Option<[u8; 4]> {
        let text = text.trim();
        let text = match text.strip_prefix("var(").and_then(|t| t.strip_suffix(')')) {
            Some(var) => self.variables.get(var.trim())?.as_str(),
            None => text,
        };
        Some(csscolorparser::parse(text).ok()?.to_rgba8())
    }

    /// Give the rule for exactly `scope` this foreground, or add one.
    fn set_foreground(&mut self, scope: &str, [r, g, b, _]: [u8; 4]) {
        // Opaque, because a colour without full alpha reads as an ANSI index
        // (`of_stack`) and would draw nothing.
        let hex = format!("#{r:02x}{g:02x}{b:02x}");
        match self.rules.iter_mut().rev().find(|rule| rule.scope.trim() == scope) {
            Some(rule) => rule.foreground = Some(hex),
            None => self.rules.push(Rule {
                scope: scope.to_string(),
                foreground: Some(hex),
                rest: serde_json::Map::new(),
            }),
        }
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map(|text| text + "\n")
            .map_err(|err| err.to_string())
    }

    /// Write them as the overrides of the scheme of this name, and hand back
    /// what was written so our own write is recognised as ours.
    pub fn save(&self, name: &str) -> Result<(PathBuf, String), String> {
        let path = overrides_path(name).ok_or("no config directory")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let text = self.to_json()?;
        std::fs::write(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok((path, text))
    }
}

/// Where the overrides of the scheme of this name live.
pub fn overrides_path(name: &str) -> Option<PathBuf> {
    // A scheme name is a file stem, never a path.
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        return None;
    }
    Some(dir()?.join(format!("{name}.{OVERRIDES}")))
}

/// What the scheme in force has said about each scope stack it was asked about,
/// kept for the scheme it was worked out under (`key`) and dropped when that moves.
#[derive(Default)]
pub struct StackColors {
    key: Option<u64>,
    colors: HashMap<Box<[Scope]>, Option<Color32>>,
}

impl StackColors {
    /// Past this many stacks the memo starts again rather than growing with
    /// every construct a long session has ever coloured.
    const MAX: usize = 1 << 14;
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

// `SCHEMES`: every scheme compiled in, by name, sorted as the switcher lists
// them, each its own compressed dump (`build.rs`, `schemes`).
include!(concat!(env!("OUT_DIR"), "/schemes.rs"));

/// Every licence those schemes and definitions asked to travel with, as one
/// gzipped document. Compressed in the binary and decompressed only in
/// [`acknowledgements`] — it is half a megabyte of licence text, wanted once,
/// by somebody who asked to read it.
static LICENCES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/licences.gz"));

/// The compiled-in scheme of this name, decoded now: only the one in force is
/// ever read, so startup pays for one scheme rather than every one there is.
fn built_in(name: &str) -> Option<Theme> {
    let (_, bytes) = SCHEMES.iter().find(|(n, _)| *n == name)?;
    Some(syntect::dumps::from_binary(bytes))
}

/// Every scheme there is, the built-ins first and then the user's, each sorted
/// by name. One directory listing, and only when the switcher is opened.
pub fn list() -> Vec<Entry> {
    let mut out: Vec<Entry> = SCHEMES
        .iter()
        .map(|(name, _)| Entry {
            caption: name.to_string(),
            name: name.to_string(),
        })
        .collect();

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

    /// An override wins over the scheme's own rule for the same scope, as in
    /// Sublime, and a variable is a colour.
    #[test]
    fn an_override_is_laid_over_the_scheme() {
        let stack: Vec<Scope> = "source.rust string.quoted.double.rust"
            .parse::<ScopeStack>()
            .unwrap()
            .as_slice()
            .to_vec();
        let (plain, _) = SyntaxColors::load(DEFAULT, 0);
        let mut overrides: Overrides = crate::user::jsonc::from_str(
            r##"{
                // a comment, as Sublime allows
                "variables": { "green": "#00ff00" },
                "rules": [{ "scope": "string", "foreground": "var(green)", "font_style": "bold" }]
            }"##,
        )
        .unwrap();
        let (colors, errors) =
            SyntaxColors::from_theme(DEFAULT.into(), plain.base.clone(), overrides.clone(), 1);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(colors.of_scopes(&stack), Some(Color32::from_rgb(0, 255, 0)));

        // The wheel replaces the rule for exactly its scope and adds one for
        // any other, keeping what it does not understand.
        overrides.set_foreground("string", [1, 2, 3, 255]);
        overrides.set_foreground("string.quoted.double.rust", [4, 5, 6, 128]);
        assert_eq!(overrides.rules.len(), 2);
        assert_eq!(overrides.rules[0].foreground.as_deref(), Some("#010203"));
        assert_eq!(overrides.rules[1].foreground.as_deref(), Some("#040506"));
        let again: Overrides = crate::user::jsonc::from_str(&overrides.to_json().unwrap()).unwrap();
        assert_eq!(again, overrides);
        assert!(again.rules[0].rest.contains_key("font_style"));

        let (bad, errors) = SyntaxColors::from_theme(
            DEFAULT.into(),
            plain.base.clone(),
            Overrides {
                rules: vec![Rule { scope: "string".into(), foreground: Some("var(nope)".into()), ..Rule::default() }],
                ..Overrides::default()
            },
            2,
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(bad.of_scopes(&stack), plain.of_scopes(&stack));
    }

    /// A scheme name is a file stem, so it cannot reach out of the folder.
    #[test]
    fn an_overrides_path_stays_in_the_folder() {
        for name in ["", "../x", "a/b", "a\\b", ".hidden"] {
            assert_eq!(overrides_path(name), None, "{name}");
        }
    }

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
        let painted = colors.palette(&mut StackColors::default(), &stacks);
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
            let painted = colors.palette(&mut StackColors::default(), &code);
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



