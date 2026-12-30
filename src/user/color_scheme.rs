//! The colours of the *code* and of the page it is on: a colour scheme, as
//! Sublime Text means one, in `color-schemes/`.
//!
//! A scheme answers two questions. Its `rules` say what a scope stack is drawn
//! like — foreground, background, font style — and its `globals` say what the
//! editing area is drawn in: the page, the caret, the selection, the gutter,
//! the guides. The window around it (sidebar, tab strip, menus, status line)
//! is `theme/colors.json`, and no scheme reaches it — the line Sublime draws
//! between a color scheme and a theme.
//!
//! Two formats, read into one shape ([`Source`]):
//!
//! - **`.tmTheme`**: compiled in (the set curated by the `bat` project, with
//!   `syntect`'s own underneath — `build.rs`, `schemes`) or dropped into
//!   `color-schemes/` in the user folder.
//! - **`.sublime-color-scheme`**: JSON with `variables`, `globals` and
//!   `rules`, colours in CSS or minihtml's `color()` (`expr`).
//!
//! **Customising one is Sublime's way**: `<scheme>.sublime-color-scheme` beside
//! a scheme of that name is laid over it — `variables` and `globals` merged,
//! `rules` appended. With no scheme of that name, the file is a scheme of its
//! own and customising it edits it. The scope picker and the settings page
//! write there.
//!
//! **The original stays reachable**: `<scheme> (original)` ([`ORIGINAL`]) is
//! the scheme as shipped, with nothing of the user's laid over it, and the
//! switcher offers it beside `<scheme> (User)` once the user has customised it.
//!
//! Nothing here runs at start-up beyond reading the one scheme in force, and
//! the folder is listed only when the switcher is opened — both on a worker
//! (`AppState::sync_scheme`, `Action::SchemesListed`), never in a frame.

mod expr;
mod globals;
mod style;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use egui::Color32;
use serde_json::Value;
use syntect::highlighting::{CornerStyle, FontStyle, Theme, UnderlineOption};
use syntect::parsing::{Scope, ScopeStack};

pub use globals::{Corner, Globals, Marks, Underline, SECTIONS, width_range};
pub use style::{Font, Style};

use crate::state::document::Severity;
use expr::Eval;
use style::{Rules, Stated};

/// The prefix a scheme (or a syntax) out of the user's own folder is written
/// with, everywhere one is named.
pub const USER_PREFIX: &str = "user: ";

/// Where the user drops schemes of their own.
pub const DIR: &str = "color-schemes";

/// A scheme, or the customization of one, as Sublime names it.
pub const EXTENSION: &str = "sublime-color-scheme";

/// Said after a scheme's name, the scheme as shipped: the built-in under a
/// `.tmTheme` of the user's of that name, and without its customization.
pub const ORIGINAL: &str = " (original)";

/// What the switcher says after the name of a scheme the user has changed.
const CUSTOMIZED: &str = " (User)";

pub const README: &str = "color-schemes/README.md";

/// The scheme the editor comes up in when nothing says otherwise.
pub const DEFAULT: &str = "Murci";

/// The one it comes up in while the light look is in use.
pub const DEFAULT_LIGHT: &str = "Murci Light";

/// One scheme the switcher can offer.
pub struct Entry {
    /// What the switcher shows — `user: solarized` for one of the user's.
    pub caption: String,
    /// What `color_scheme` is set to.
    pub name: String,
}

/// The scheme in force, read and resolved.
///
/// One for the editor, because a scheme is a preference (the eighth rule).
/// Cheap to clone: what is big is behind an `Arc`.
#[derive(Clone)]
pub struct ColorScheme {
    /// The name it goes by, which is what `editor.json` stores.
    pub name: String,
    /// The scheme as it was read, before the customization.
    base: Arc<Source>,
    /// Whether `custom` is laid over `base`: false only for a scheme asked for
    /// as shipped ([`ORIGINAL`]), which still holds the file so a change to it
    /// is made to what is there.
    laid: bool,
    /// Whether the scheme is a `.sublime-color-scheme` of the user's own, so
    /// `custom` is that file and `base` what it said when it was read.
    own_file: bool,
    /// The customization, as its file holds it — or the scheme itself when it
    /// is one of the user's `.sublime-color-scheme` files.
    pub custom: SchemeFile,
    globals: Globals,
    /// `globals` as written, and as the scheme alone says them: what the
    /// settings page shows, and what a row goes back to.
    written: Value,
    own: Value,
    rules: Arc<Rules>,
    /// What the scopes the interface names come to (`NAMED`): an icon beside a
    /// completion has no text under it to read a scope stack off.
    named: HashMap<&'static str, Option<Color32>>,
    /// What each severity of diagnostic is drawn in, where the scheme says.
    severity: [Option<Color32>; 4],
    /// Which palette this is, for the columns a [`crate::syntax::HighlightMap`]
    /// keeps: the name and the revision it was read at.
    pub key: u64,
}

/// The scopes the interface asks about by name, because there is no text under
/// them to read a stack off: the icon beside a symbol or a completion is a
/// protocol *kind*, and the colour it should wear is the colour that kind's
/// text is drawn in.
pub const NAMED: &[&str] = &[
    "entity.name.function",
    "entity.name.type",
    "entity.name.namespace",
    "variable",
    "variable.other.member",
    "variable.parameter",
    "constant",
    "constant.numeric",
    "string",
    "keyword",
    "keyword.operator",
];

/// The region colours a scheme defines for marks in the text, by `Severity`:
/// the half of Sublime's LSP scopes a scheme is written for. The `markup.*.lsp`
/// half is left out, because a scheme's ordinary `markup.warning` rule then
/// answers — Monokai Extended's draws warnings white. A hint has no region
/// of its own apart from an info's, so it stays `colors.json`'s.
const SEVERITY_SCOPES: [Option<&str>; 4] = [
    Some("region.redish"),
    Some("region.yellowish"),
    Some("region.bluish"),
    None,
];

/// A `.sublime-color-scheme`: a scheme, or the customization of one. What is
/// not understood is kept, so rewriting the file loses nothing but comments.
#[derive(Clone, Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SchemeFile {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub globals: BTreeMap<String, Value>,
    pub rules: Vec<RuleFile>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

#[derive(Clone, Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct RuleFile {
    pub scope: String,
    /// A colour, or a list of them for a hashed foreground.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreground: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection_foreground: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreground_adjust: Option<String>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, Value>,
}

/// A scheme as stated, before any colour in it is read.
#[derive(Clone, Default)]
struct Source {
    variables: BTreeMap<String, String>,
    globals: BTreeMap<String, Value>,
    rules: Vec<Stated>,
}

impl Default for ColorScheme {
    /// The default scheme, read once: every window is dressed in it before the
    /// settings have been read.
    fn default() -> ColorScheme {
        static DEFAULT_SCHEME: std::sync::OnceLock<ColorScheme> = std::sync::OnceLock::new();
        DEFAULT_SCHEME
            .get_or_init(|| {
                let base = built_in(DEFAULT).unwrap_or_default();
                ColorScheme::from_source(DEFAULT.to_string(), Arc::new(base), SchemeFile::default(), false, true, 0).0
            })
            .clone()
    }
}

impl ColorScheme {
    /// The scheme this name asks for, at this revision of the user folder.
    ///
    /// A name nothing answers to, or a file that will not parse, leaves the
    /// default in force and says so — the editor has to stay readable enough
    /// to fix whichever of the two it was.
    ///
    /// Where a file of it is there and cannot be read, `last` stands, if that
    /// is this scheme: it is most often being edited.
    pub fn load(name: &str, rev: u64, last: Option<&ColorScheme>) -> (ColorScheme, Vec<String>) {
        let mut broken = false;
        let asked = name;
        let (name, base, laid, mut errors) = base_source(name, &mut broken);
        // Said for the original too: a change made to it is written there.
        let (custom, more) = SchemeFile::read(custom_name_of(&name, laid));
        broken |= !more.is_empty();
        errors.extend(more);
        if let Some(last) = last.filter(|last| broken && last.name == asked) {
            return (last.clone(), errors);
        }
        let own_file = base.is_none();
        // Its complaints are made once, by the merge in `from_source`.
        let base = base.unwrap_or_else(|| Arc::new(Source::default().with(&custom, "", &mut Vec::new())));
        let (scheme, more) = ColorScheme::from_source(name, base, custom, own_file, laid, rev);
        errors.extend(more);
        (scheme, errors)
    }

    /// The name its customization goes by: the scheme's, without [`ORIGINAL`].
    pub fn custom_name(&self) -> &str {
        custom_name_of(&self.name, self.laid)
    }

    /// The customized scheme this is a change to: itself, or — for a scheme
    /// as shipped — the one its customization is laid over.
    fn customized(&self, custom: SchemeFile, rev: u64) -> (ColorScheme, Vec<String>) {
        ColorScheme::from_source(self.custom_name().to_string(), self.base.clone(), custom, self.own_file, true, rev)
    }

    /// The same scheme with `scope` drawn in `rgba`: the rule for exactly that
    /// selector replaced, or added last so it wins a tie as in Sublime.
    pub fn with_rule(&self, scope: &str, rgba: [u8; 4], rev: u64) -> (ColorScheme, Vec<String>) {
        let mut custom = self.custom.clone();
        custom.set_foreground(scope, rgba);
        self.customized(custom, rev)
    }

    /// The same scheme with one global said, or — `None`, or what the scheme
    /// says anyway — left to the scheme: out of a customization, and back to
    /// what it said when read in a scheme of the user's own.
    pub fn with_global(&self, name: &str, value: Option<Value>, rev: u64) -> (ColorScheme, Vec<String>) {
        let mut custom = self.custom.clone();
        let said = value
            .filter(|v| self.own.get(name) != Some(v))
            .or_else(|| self.own_file.then(|| self.base.globals.get(name).cloned()).flatten());
        match said {
            Some(value) => {
                custom.globals.insert(name.to_string(), value);
            }
            None => {
                custom.globals.remove(name);
            }
        }
        self.customized(custom, rev)
    }

    fn from_source(
        name: String,
        base: Arc<Source>,
        custom: SchemeFile,
        own_file: bool,
        laid: bool,
        rev: u64,
    ) -> (ColorScheme, Vec<String>) {
        let mut errors = Vec::new();
        let label = format!("{}.{EXTENSION}", custom_name_of(&name, laid));
        // A scheme of the user's own is its file, as it stands now.
        let under = match own_file {
            true => Arc::new(Source::default()),
            false => base.clone(),
        };
        let merged;
        let source = match laid {
            true => {
                merged = under.with(&custom, &label, &mut errors);
                &merged
            }
            false => &*under,
        };
        let (globals, rules) = resolve(source, &name, &mut errors);
        // Only the globals: the rules have no say in what a row goes back to.
        let own = Globals::resolve(&base.globals, &Eval { variables: &base.variables }, &mut Vec::new()).written();
        let named = NAMED
            .iter()
            .map(|scope| {
                let (style, stated) = rules.style(&stack_of(scope));
                (*scope, stated.then_some(style.fg))
            })
            .collect();
        let severity = SEVERITY_SCOPES.map(|scope| {
            let (style, stated) = rules.style(&stack_of(scope?));
            stated.then_some(style.fg)
        });
        let scheme = ColorScheme {
            key: key_of(&name, rev),
            name,
            base,
            laid,
            own_file,
            custom,
            written: globals.written(),
            own,
            globals,
            rules: Arc::new(rules),
            named,
            severity,
        };
        (scheme, errors)
    }

    /// What the editing area is drawn in.
    pub fn globals(&self) -> &Globals {
        &self.globals
    }

    /// The globals as the settings page shows them, and as the scheme alone
    /// says them.
    pub fn globals_written(&self) -> &Value {
        &self.written
    }

    pub fn own_globals(&self) -> &Value {
        &self.own
    }

    /// What this stack is drawn like. For a single question; a window of them
    /// goes through `palette`.
    pub fn of_scopes(&self, stack: &[Scope]) -> Style {
        self.rules.style(stack).0
    }

    /// What each of these stacks comes to.
    ///
    /// Through `memo`, because every map that arrives — one a keystroke — is
    /// mostly the stacks the last one had, and matching them against the
    /// scheme's selectors again was a sixth of the frame loop's time.
    pub fn palette(&self, memo: &mut StackColors, stacks: &[Box<[Scope]>]) -> Vec<Style> {
        if memo.key != Some(self.key) || memo.styles.len() > StackColors::MAX {
            memo.styles.clear();
            memo.key = Some(self.key);
        }
        stacks
            .iter()
            .map(|stack| match memo.styles.get(&**stack) {
                Some(style) => *style,
                None => {
                    let style = self.rules.style(stack).0;
                    memo.styles.insert(stack.clone(), style);
                    style
                }
            })
            .collect()
    }

    /// The colour a hashed foreground gives this text.
    pub fn hashed(&self, style: &Style, text: &str) -> Color32 {
        self.rules.hashed(style, text)
    }

    /// The colour of a scope the interface named — see [`NAMED`]. `None` for a
    /// scope this scheme has no rule for, and for one not on the list.
    pub fn of_named(&self, scope: &str) -> Option<Color32> {
        self.named.get(scope).copied().flatten()
    }

    /// What a diagnostic of this severity is drawn in, where the scheme says.
    pub fn severity(&self, severity: Severity) -> Option<Color32> {
        self.severity[severity as usize]
    }
}

fn stack_of(scopes: &str) -> Vec<Scope> {
    scopes
        .parse::<ScopeStack>()
        .map(|stack| stack.as_slice().to_vec())
        .unwrap_or_default()
}

/// A scheme's colours worked out: its globals, then its rules over them.
fn resolve(source: &Source, name: &str, errors: &mut Vec<String>) -> (Globals, Rules) {
    let eval = Eval { variables: &source.variables };
    let mut said = Vec::new();
    let globals = Globals::resolve(&source.globals, &eval, &mut said);
    let rules = Rules::resolve(&source.rules, &eval, globals.background, globals.foreground, &mut said);
    errors.extend(said.into_iter().map(|err| format!("{name}: {err}")));
    (globals, rules)
}

/// The scheme this name asks for, before any customization, the name it
/// answers to, and whether its customization is laid over it. `None` is a
/// `.sublime-color-scheme` that is the scheme itself.
fn base_source(name: &str, broken: &mut bool) -> (String, Option<Arc<Source>>, bool, Vec<String>) {
    let mut errors = Vec::new();
    // As shipped first, under a `.tmTheme` of the user's of the same name: that
    // is what "original" asks for. A stem nothing answers to is a plain name.
    if let Some(stem) = name.strip_suffix(ORIGINAL)
        && let Some(source) = shipped(stem).or_else(|| user_theme(stem, &mut errors, broken))
    {
        return (name.to_string(), Some(source), false, errors);
    }
    // The user's first, so dropping `Dracula.tmTheme` in is how you replace a
    // built-in rather than having to invent a name.
    if let Some(source) = user_theme(name, &mut errors, broken).or_else(|| shipped(name)) {
        return (name.to_string(), Some(source), true, errors);
    }
    // A `.sublime-color-scheme` with no scheme under it is a scheme itself.
    if custom_path(name).is_some_and(|path| path.is_file()) {
        return (name.to_string(), None, true, errors);
    }
    errors.push(format!("no color scheme called `{name}`"));
    (DEFAULT.to_string(), Some(ColorScheme::default().base), true, errors)
}

/// The compiled-in scheme of this name, as the editor ships it.
fn shipped(name: &str) -> Option<Arc<Source>> {
    match name == DEFAULT {
        true => Some(ColorScheme::default().base),
        false => built_in(name).map(Arc::new),
    }
}

/// The user's `.tmTheme` of this name, read, and what was wrong with it.
/// `broken` when all of it was.
fn user_theme(name: &str, errors: &mut Vec<String>, broken: &mut bool) -> Option<Arc<Source>> {
    let path = Files::read().theme(name)?.path.clone();
    match Source::read_tmtheme(&path) {
        Ok((source, complaints)) => {
            errors.extend(complaints.into_iter().map(|c| format!("{}: {c}", path.display())));
            Some(Arc::new(source))
        }
        Err(err) => {
            *broken = true;
            errors.push(format!("{}: {err}", path.display()));
            None
        }
    }
}

/// The name a scheme's customization goes by: its own, or for a scheme as
/// shipped the one it is the original of.
fn custom_name_of(name: &str, laid: bool) -> &str {
    match laid {
        true => name,
        false => name.strip_suffix(ORIGINAL).unwrap_or(name),
    }
}

impl Source {
    /// A `.tmTheme` file, read by syntect, and what it could not read.
    fn read_tmtheme(path: &std::path::Path) -> Result<(Source, Vec<String>), String> {
        let theme = syntect::highlighting::ThemeSet::get_theme(path).map_err(|err| err.to_string())?;
        Ok((Source::from_theme(&theme), theme.warnings))
    }

    /// A theme syntect has read, said the way a `.sublime-color-scheme` says
    /// it: its settings are the globals, under Sublime's snake_case names.
    fn from_theme(theme: &Theme) -> Source {
        let s = &theme.settings;
        let hex = |c: syntect::highlighting::Color| Value::String(format!("#{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a));
        let mut globals = BTreeMap::new();
        for (name, color) in [
            ("foreground", s.foreground),
            ("background", s.background),
            ("caret", s.caret),
            ("line_highlight", s.line_highlight),
            ("misspelling", s.misspelling),
            ("minimap_border", s.minimap_border),
            ("accent", s.accent),
            ("bracket_contents_foreground", s.bracket_contents_foreground),
            ("brackets_foreground", s.brackets_foreground),
            ("brackets_background", s.brackets_background),
            ("tags_foreground", s.tags_foreground),
            ("highlight", s.highlight),
            ("find_highlight", s.find_highlight),
            ("find_highlight_foreground", s.find_highlight_foreground),
            ("gutter", s.gutter),
            ("gutter_foreground", s.gutter_foreground),
            ("gutter_foreground_highlight", s.gutter_foreground_highlight),
            ("selection", s.selection),
            ("selection_foreground", s.selection_foreground),
            ("selection_border", s.selection_border),
            ("inactive_selection", s.inactive_selection),
            ("inactive_selection_foreground", s.inactive_selection_foreground),
            ("inactive_selection_border", s.inactive_selection_border),
            ("implicit_selection_foreground", s.implicit_selection_foreground),
            ("guide", s.guide),
            ("active_guide", s.active_guide),
            ("stack_guide", s.stack_guide),
            ("shadow", s.shadow),
            ("block_caret", s.block_caret),
            ("block_caret_border", s.block_caret_border),
            ("block_caret_underline", s.block_caret_underline),
            ("fold_marker", s.fold_marker),
            ("invisibles", s.invisibles),
            ("rulers", s.rulers),
            ("line_diff_added", s.line_diff_added),
            ("line_diff_modified", s.line_diff_modified),
            ("line_diff_deleted", s.line_diff_deleted),
            ("scroll_highlight", s.scroll_highlight),
            ("scroll_selected_highlight", s.scroll_selected_highlight),
        ] {
            if let Some(color) = color {
                globals.insert(name.to_string(), hex(color));
            }
        }
        for (name, option) in [
            ("bracket_contents_options", &s.bracket_contents_options),
            ("brackets_options", &s.brackets_options),
            ("tags_options", &s.tags_options),
        ] {
            let word = match option {
                Some(UnderlineOption::None) => "",
                Some(UnderlineOption::Underline) => "underline",
                Some(UnderlineOption::StippledUnderline) => "stippled_underline",
                Some(UnderlineOption::SquigglyUnderline) => "squiggly_underline",
                None => continue,
            };
            globals.insert(name.to_string(), Value::String(word.to_string()));
        }
        for (name, corners) in [
            ("block_caret_corner_style", &s.block_caret_corner_style),
            ("selection_corner_style", &s.selection_corner_style),
        ] {
            let word = match corners {
                Some(CornerStyle::Round) => "round",
                Some(CornerStyle::Cut) => "cut",
                Some(CornerStyle::Square) => "square",
                None => continue,
            };
            globals.insert(name.to_string(), Value::String(word.to_string()));
        }
        for (name, pixels) in [
            ("shadow_width", s.shadow_width),
            ("block_caret_corner_radius", s.block_caret_corner_radius),
            ("selection_border_width", s.selection_border_width),
            ("selection_corner_radius", s.selection_corner_radius),
            ("line_diff_width", s.line_diff_width),
        ] {
            if let Some(pixels) = pixels {
                globals.insert(name.to_string(), serde_json::json!(pixels));
            }
        }
        let rules = theme
            .scopes
            .iter()
            .map(|item| Stated {
                selector: item.scope.clone(),
                scope: String::new(),
                foreground: item.style.foreground.map(hex),
                background: item.style.background.map(|c| hex(c).as_str().unwrap_or_default().to_string()),
                selection_foreground: item.selection_foreground.map(|c| hex(c).as_str().unwrap_or_default().to_string()),
                font_style: item.style.font_style.map(font_style_text),
                foreground_adjust: None,
            })
            .collect();
        Source { variables: BTreeMap::new(), globals, rules }
    }

    /// This, with a `.sublime-color-scheme` laid over it as Sublime lays a
    /// customization: variables and globals merged, rules appended.
    fn with(&self, file: &SchemeFile, label: &str, errors: &mut Vec<String>) -> Source {
        let mut out = self.clone();
        out.variables.extend(file.variables.clone());
        out.globals.extend(file.globals.clone());
        for rule in &file.rules {
            match rule.scope.parse() {
                Ok(selector) => out.rules.push(Stated {
                    selector,
                    scope: rule.scope.clone(),
                    foreground: rule.foreground.clone(),
                    background: rule.background.clone(),
                    selection_foreground: rule.selection_foreground.clone(),
                    font_style: rule.font_style.clone(),
                    foreground_adjust: rule.foreground_adjust.clone(),
                }),
                Err(err) => errors.push(format!("{label}: `{}`: {err}", rule.scope)),
            }
        }
        out
    }
}

fn font_style_text(style: FontStyle) -> String {
    let mut words = Vec::new();
    for (flag, word) in [
        (FontStyle::BOLD, "bold"),
        (FontStyle::ITALIC, "italic"),
        (FontStyle::UNDERLINE, "underline"),
        (FontStyle::STIPPLED_UNDERLINE, "stippled_underline"),
        (FontStyle::SQUIGGLY_UNDERLINE, "squiggly_underline"),
        (FontStyle::GLOW, "glow"),
    ] {
        if style.contains(flag) {
            words.push(word);
        }
    }
    words.join(" ")
}

impl SchemeFile {
    /// The `.sublime-color-scheme` of this name, and what is wrong with it.
    /// No file is nothing laid over, and nothing to say.
    fn read(name: &str) -> (SchemeFile, Vec<String>) {
        let Some(path) = custom_path(name) else {
            return (SchemeFile::default(), Vec::new());
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return (SchemeFile::default(), Vec::new());
            }
            Err(err) => return (SchemeFile::default(), vec![format!("{}: {err}", path.display())]),
        };
        match super::jsonc::from_str(&text) {
            Ok(file) => (file, Vec::new()),
            Err(err) => (SchemeFile::default(), vec![format!("{}: {err}", path.display())]),
        }
    }

    /// Give the rule for exactly `scope` this foreground, or add one.
    fn set_foreground(&mut self, scope: &str, [r, g, b, _]: [u8; 4]) {
        let hex = Value::String(format!("#{r:02x}{g:02x}{b:02x}"));
        match self.rules.iter_mut().rev().find(|rule| rule.scope.trim() == scope) {
            Some(rule) => rule.foreground = Some(hex),
            None => self.rules.push(RuleFile {
                scope: scope.to_string(),
                foreground: Some(hex),
                ..RuleFile::default()
            }),
        }
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map(|text| text + "\n")
            .map_err(|err| err.to_string())
    }

    /// Write it as the `.sublime-color-scheme` of this name, and hand back what
    /// was written so our own write is recognised as ours.
    pub fn save(&self, name: &str) -> Result<(PathBuf, String), String> {
        let path = custom_path(name).ok_or("no config directory")?;
        // One that does not parse is the user's to mend, not ours to replace.
        if let Ok(held) = std::fs::read_to_string(&path)
            && !super::jsonc::strip(&held).trim().is_empty()
            && let Err(err) = super::jsonc::from_str::<SchemeFile>(&held)
        {
            return Err(format!("not written: {err}"));
        }
        let text = super::write_user(Some(path.clone()), &self.to_json()?)?;
        Ok((path, text))
    }
}

/// Where the `.sublime-color-scheme` of this name lives: the file there is, or
/// where one would go. Never out of the folder, whatever the settings say.
pub fn custom_path(name: &str) -> Option<PathBuf> {
    let is_plain = |part: &str| !part.is_empty() && !part.starts_with('.') && !part.contains(['\\', ':']);
    if !name.split('/').all(is_plain) {
        return None;
    }
    match Files::read().custom(name) {
        Some(file) => Some(file.path.clone()),
        None => Some(dir()?.join(format!("{name}.{EXTENSION}"))),
    }
}

/// What the scheme in force has said about each scope stack it was asked about,
/// kept for the scheme it was worked out under (`key`) and dropped when that moves.
#[derive(Default)]
pub struct StackColors {
    key: Option<u64>,
    styles: HashMap<Box<[Scope]>, Style>,
}

impl StackColors {
    /// Past this many stacks the memo starts again rather than growing with
    /// every construct a long session has ever coloured.
    const MAX: usize = 1 << 14;
}

/// A scheme's identity as one number: which one, and when it was read.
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
fn built_in(name: &str) -> Option<Source> {
    match OWN.iter().find(|(n, ..)| *n == name) {
        Some((_, under, text)) => {
            let layer: SchemeFile = super::jsonc::from_str(text).unwrap_or_default();
            Some(compiled(under)?.with(&layer, name, &mut Vec::new()))
        }
        None => compiled(name),
    }
}

/// A scheme out of `SCHEMES`, as its author wrote it.
fn compiled(name: &str) -> Option<Source> {
    let (_, bytes) = SCHEMES.iter().find(|(n, _)| *n == name)?;
    Some(Source::from_theme(&syntect::dumps::from_binary(bytes)))
}

/// The editor's own schemes: one of `SCHEMES` with a layer laid over it as a
/// customization would be, under a name of its own so the one under it stays
/// as its author wrote it. A reset on the settings page comes back to the layer.
const OWN: &[(&str, &str, &str)] = &[
    (DEFAULT, "Monokai Extended", include_str!("color_scheme/murci.sublime-color-scheme")),
    (DEFAULT_LIGHT, "Monokai Extended", include_str!("color_scheme/murci-light.sublime-color-scheme")),
];

/// Every scheme compiled in, the editor's own first.
fn built_in_names() -> impl Iterator<Item = &'static str> {
    OWN.iter().map(|(name, ..)| *name).chain(SCHEMES.iter().map(|(name, _)| *name))
}

/// Every scheme there is, the built-ins first and then the user's, each sorted
/// by name. The user's folder is read, and only when the switcher is opened.
pub fn list() -> Vec<Entry> {
    Files::read().entries()
}

/// The switcher's rows, given the names of the user's `.tmTheme` and
/// `.sublime-color-scheme` files. A scheme the user has changed — replaced or
/// customized — is offered twice: as shipped, and as changed.
fn entries(themes: &[String], customs: &[String]) -> Vec<Entry> {
    let has = |files: &[String], name: &str| files.iter().any(|n| n == name);
    let both = |out: &mut Vec<Entry>, caption: String, name: &str, changed: bool| match changed {
        true => {
            out.push(Entry { caption: caption.clone(), name: format!("{name}{ORIGINAL}") });
            out.push(Entry { caption: format!("{caption}{CUSTOMIZED}"), name: name.to_string() });
        }
        false => out.push(Entry { caption, name: name.to_string() }),
    };
    let mut out = Vec::new();
    for name in built_in_names() {
        both(&mut out, name.to_string(), name, has(themes, name) || has(customs, name));
    }
    let built_in = |name: &str| built_in_names().any(|n| n == name);
    let mut user = Vec::new();
    for name in themes.iter().filter(|name| !built_in(name)) {
        both(&mut user, format!("{USER_PREFIX}{name}"), name, has(customs, name));
    }
    // A `.sublime-color-scheme` is a scheme of its own unless there is a
    // scheme of its name for it to be laid over.
    for name in customs.iter().filter(|name| !built_in(name) && !has(themes, name)) {
        both(&mut user, format!("{USER_PREFIX}{name}"), name, false);
    }
    user.sort_by_key(|entry| entry.caption.to_lowercase());
    out.extend(user);
    out
}

/// Where the user's schemes live.
pub fn dir() -> Option<PathBuf> {
    super::dir().map(|d| d.join(DIR))
}

/// The user's scheme files, of the two kinds, each called by its path in the
/// folder without its extension: `solarized`, `light/solarized`.
///
/// A scheme goes by its file name alone wherever it is, and by that path where
/// another before it has the name. The path is always understood.
#[derive(Default)]
struct Files {
    themes: Vec<super::Sorted>,
    customs: Vec<super::Sorted>,
}

impl Files {
    fn read() -> Files {
        dir().map(|dir| Files::of(&dir)).unwrap_or_default()
    }

    fn of(dir: &std::path::Path) -> Files {
        let of_kind = |extension: &str| {
            let mut files = super::sorted_in(dir, &[extension]);
            for file in &mut files {
                file.within.truncate(file.within.len() - extension.len() - 1);
            }
            files.dedup_by(|b, a| a.within == b.within);
            files
        };
        Files { themes: of_kind("tmTheme"), customs: of_kind(EXTENSION) }
    }

    /// The `.tmTheme` a name means.
    fn theme(&self, name: &str) -> Option<&super::Sorted> {
        match name.contains('/') {
            true => self.themes.iter().find(|file| file.within == name),
            false => self.themes.iter().find(|file| stem(&file.within) == name),
        }
    }

    fn name_of_theme<'a>(&self, file: &'a super::Sorted) -> &'a str {
        let name = stem(&file.within);
        match self.theme(name).is_some_and(|first| first.within == file.within) {
            true => name,
            false => &file.within,
        }
    }

    /// The `.sublime-color-scheme` a name means: the one beside its `.tmTheme`,
    /// or one of its file name that is beside no other's.
    fn custom(&self, name: &str) -> Option<&super::Sorted> {
        let theme = self.theme(name);
        let name = theme.map_or(name, |file| self.name_of_theme(file));
        let beside = theme.map_or(name, |file| &file.within);
        self.customs.iter().find(|file| file.within == beside).or_else(|| {
            let is_free = |file: &&super::Sorted| self.themes.iter().all(|theme| theme.within != file.within);
            self.customs.iter().filter(is_free).find(|file| stem(&file.within) == name)
        })
    }

    fn name_of_custom<'a>(&'a self, file: &'a super::Sorted) -> &'a str {
        if let Some(theme) = self.themes.iter().find(|theme| theme.within == file.within) {
            return self.name_of_theme(theme);
        }
        let name = stem(&file.within);
        match self.custom(name).is_some_and(|first| first.within == file.within) {
            true => name,
            false => &file.within,
        }
    }

    /// The switcher's rows: see [`entries`].
    fn entries(&self) -> Vec<Entry> {
        let themes: Vec<String> = self.themes.iter().map(|file| self.name_of_theme(file).to_string()).collect();
        let customs: Vec<String> = self.customs.iter().map(|file| self.name_of_custom(file).to_string()).collect();
        entries(&themes, &customs)
    }
}

/// What a file is called without the folders it is in.
fn stem(within: &str) -> &str {
    within.rsplit_once('/').map_or(within, |(_, name)| name)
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
         its licence is the first section below. Those of the crates this \n\
         program is made of are the last.\n\n",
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

    fn stack(text: &str) -> Box<[Scope]> {
        Box::from(stack_of(text))
    }

    /// A customization wins over the scheme's own rule for the same scope, as
    /// in Sublime, and a variable is a colour.
    #[test]
    fn a_customization_is_laid_over_the_scheme() {
        let string = stack("source.rust string.quoted.double.rust");
        let plain = ColorScheme::default();
        let mut custom: SchemeFile = crate::user::jsonc::from_str(
            r##"{
                // a comment, as Sublime allows
                "variables": { "green": "#00ff00" },
                "globals": { "caret": "var(green)" },
                "rules": [{ "scope": "string", "foreground": "var(green)", "font_style": "bold" }]
            }"##,
        )
        .unwrap();
        let (scheme, errors) = ColorScheme::from_source(DEFAULT.into(), plain.base.clone(), custom.clone(), false, true, 1);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(scheme.of_scopes(&string).fg, Color32::from_rgb(0, 255, 0));
        assert!(scheme.of_scopes(&string).font.bold);
        assert_eq!(scheme.globals().caret, Color32::from_rgb(0, 255, 0));
        // The wheel replaces the rule for exactly its scope and adds one for
        // any other, keeping what it does not understand.
        custom.set_foreground("string", [1, 2, 3, 255]);
        custom.set_foreground("string.quoted.double.rust", [4, 5, 6, 128]);
        assert_eq!(custom.rules.len(), 2);
        assert_eq!(custom.rules[0].foreground, Some(Value::String("#010203".into())));
        assert_eq!(custom.rules[1].foreground, Some(Value::String("#040506".into())));
        let again: SchemeFile = crate::user::jsonc::from_str(&custom.to_json().unwrap()).unwrap();
        assert_eq!(again, custom);
        assert_eq!(again.rules[0].font_style.as_deref(), Some("bold"));
        let broken = SchemeFile {
            rules: vec![RuleFile {
                scope: "string".into(),
                foreground: Some(Value::String("var(nope)".into())),
                ..RuleFile::default()
            }],
            ..SchemeFile::default()
        };
        let (bad, errors) = ColorScheme::from_source(DEFAULT.into(), plain.base.clone(), broken, false, true, 2);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(bad.of_scopes(&string), plain.of_scopes(&string));
    }

    /// A global said to be what the scheme says anyway is not written down.
    #[test]
    fn a_global_the_scheme_already_says_is_not_an_opinion() {
        let plain = ColorScheme::default();
        let own = plain.own_globals()["caret"].clone();
        let (same, _) = plain.with_global("caret", Some(own), 1);
        assert!(same.custom.globals.is_empty());
        let (moved, _) = plain.with_global("caret", Some(Value::String("#123456".into())), 2);
        assert_eq!(moved.globals().caret, Color32::from_rgb(0x12, 0x34, 0x56));
        let (back, _) = moved.with_global("caret", None, 3);
        assert_eq!(back.globals(), plain.globals());
    }

    /// A scheme of the user's own is its file: putting a global back puts back
    /// what the file said, never takes it out of the file.
    #[test]
    fn putting_back_a_global_of_the_users_own_scheme_keeps_the_file() {
        let file: SchemeFile = crate::user::jsonc::from_str(
            r##"{ "variables": { "c": "#00ff00" }, "globals": { "caret": "var(c)", "background": "#101010" } }"##,
        )
        .unwrap();
        let base = Arc::new(Source::default().with(&file, "", &mut Vec::new()));
        let (mine, errors) = ColorScheme::from_source("mine".into(), base, file.clone(), true, true, 0);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(mine.globals().caret, Color32::from_rgb(0, 255, 0));
        let (moved, _) = mine.with_global("caret", Some(Value::String("#123456".into())), 1);
        assert_eq!(moved.globals().caret, Color32::from_rgb(0x12, 0x34, 0x56));
        let (back, _) = moved.with_global("caret", None, 2);
        assert_eq!(back.custom, file, "the file is what it was");
        let (untouched, _) = mine.with_global("gutter", None, 3);
        assert_eq!(untouched.custom, file);
    }

    /// A user's `.tmTheme` keeps every rule, whatever font style or colour
    /// syntect's loader would have dropped it over, and its globals arrive
    /// under Sublime's names.
    #[test]
    fn a_tmtheme_keeps_what_sublime_would_draw() {
        let path = crate::testing::temp_root().join("a_tmtheme_keeps_what_sublime_would_draw.tmTheme");
        std::fs::write(
            &path,
            r##"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>settings</key><array>
    <dict><key>settings</key><dict>
      <key>background</key><string>#101010</string>
      <key>lineHighlight</key><string>#202020</string>
    </dict></dict>
    <dict><key>scope</key><string>comment</string><key>settings</key><dict>
      <key>foreground</key><string>rgb(0, 128, 0)</string>
      <key>fontStyle</key><string>italic stippled_underline</string>
    </dict></dict>
    <dict><key>scope</key><string>string</string><key>settings</key><dict>
      <key>fontStyle</key><string>glow</string>
    </dict></dict>
  </array>
  <key>gutterSettings</key><dict><key>background</key><string>#303030</string></dict>
</dict></plist>"##,
        )
        .unwrap();
        let (source, complaints) = Source::read_tmtheme(&path).unwrap();
        assert!(complaints.is_empty(), "{complaints:?}");
        let (scheme, errors) = ColorScheme::from_source("t".into(), Arc::new(source), SchemeFile::default(), false, true, 0);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(scheme.globals().line_highlight, Color32::from_rgb(0x20, 0x20, 0x20));
        assert_eq!(scheme.globals().gutter, Color32::from_rgb(0x30, 0x30, 0x30));
        let comment = scheme.of_scopes(&stack("source.x comment.line"));
        assert_eq!(comment.fg, Color32::from_rgb(0, 128, 0));
        assert!(comment.font.italic);
        assert_eq!(comment.font.underline, Underline::Stippled);
        assert!(scheme.of_scopes(&stack("source.x string")).font.glow);
    }

    /// A `foreground_adjust` reaches a hashed foreground too, and a colour it
    /// makes translucent is flattened onto the page like any other.
    #[test]
    fn an_adjusted_foreground_is_flattened_hashed_or_not() {
        let file: SchemeFile = crate::user::jsonc::from_str(
            r##"{
                "globals": { "background": "#000000", "foreground": "#ffffff" },
                "rules": [
                    { "scope": "variable", "foreground": ["#ff0000", "#ff0000"] },
                    { "scope": "source", "background": "#000000", "foreground_adjust": "alpha(0.5)" }
                ]
            }"##,
        )
        .unwrap();
        let (scheme, errors) = ColorScheme::from_source("t".into(), Arc::new(Source::default()), file, false, true, 0);
        assert!(errors.is_empty(), "{errors:?}");
        let plain = scheme.of_scopes(&stack("source.x"));
        assert_eq!(plain.fg, Color32::from_rgb(0x80, 0x80, 0x80));
        let hashed = scheme.of_scopes(&stack("source.x variable"));
        assert!(hashed.hashed.is_some());
        assert_eq!(scheme.hashed(&hashed, "name"), Color32::from_rgb(0x80, 0, 0));
    }

    /// The shapes and the marks a scheme says, and what is wrong in them said.
    #[test]
    fn corners_and_widths_are_the_schemes() {
        let text = r##"{ "globals": { "selection_corner_style": "cut", "selection_corner_radius": "2", "block_caret_corner_style": "round",
            "line_diff_width": 90, "line_diff_added": "#010203", "bracket_contents_options": "stippled_underline bold",
            "guide": "#111111", "block_caret_corner_radius": "wide" } }"##;
        let custom: SchemeFile = crate::user::jsonc::from_str(text).unwrap();
        let (scheme, errors) = ColorScheme::from_source("x".into(), Arc::new(Source::default()), custom, false, true, 0);
        let g = scheme.globals();
        assert_eq!((g.selection_corner_style, g.selection_corner_radius), (Corner::Cut, 2.0));
        assert_eq!((g.block_caret_corner_style, g.line_diff_width), (Corner::Round, 8.0));
        assert_eq!(g.line_diff_added, Color32::from_rgb(1, 2, 3));
        assert_eq!((g.bracket_contents_options.underline, g.bracket_contents_options.bold), (Underline::Stippled, true));
        assert_eq!(g.stack_guide, g.guide, "nothing is said of the blocks around");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("block_caret_corner_radius"));
    }

    /// What Sublime Text itself answers for the probe schemes, recorded by
    /// `make oracle` (`tools/sublime-oracle/murci_scheme_oracle.py`).
    #[test]
    fn the_probe_schemes_resolve_as_sublime_resolves_them() {
        let probes = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/sublime-oracle/probes");
        let answers: Value =
            serde_json::from_str(&std::fs::read_to_string(probes.join("scheme-answers.json")).unwrap()).unwrap();
        let color = |v: &Value| crate::user::colors::parse(v.as_str().unwrap()).unwrap();
        // What Sublime reports for a global this editor answers differently,
        // on purpose: an unfocused selection stays the selection, and a
        // selection border, or the guides around the active one, are drawn
        // only where the scheme asks for them.
        let ours = [
            "background", "foreground", "caret", "block_caret", "line_highlight", "invisibles",
            "misspelling", "gutter", "gutter_foreground", "gutter_foreground_highlight", "selection",
            "find_highlight", "find_highlight_foreground", "highlight", "scroll_highlight",
            "scroll_selected_highlight", "guide", "active_guide", "block_caret_border", "rulers", "shadow",
        ];
        let mut checked = 0;
        for (file, answer) in answers.as_object().unwrap() {
            let text = std::fs::read_to_string(probes.join(file)).unwrap();
            let custom: SchemeFile = crate::user::jsonc::from_str(&text).unwrap();
            let (scheme, errors) =
                ColorScheme::from_source(file.clone(), Arc::new(Source::default()), custom, false, true, 0);
            // Sublime draws a colour it cannot read as transparent, which is
            // invisible text; here it is reported and the rule says nothing.
            let refused = ["probe.l_set_frac", "probe.l_mul", "probe.s_mul"];
            assert_eq!(
                errors.len(),
                refused.iter().filter(|scope| errors.iter().any(|e| e.contains(*scope))).count(),
                "{file}: {errors:?}"
            );
            let written = scheme.globals_written();
            for name in ours {
                assert_eq!(
                    color(&written[name]),
                    color(&answer["globals"][name]),
                    "{file}: global `{name}`"
                );
                checked += 1;
            }
            for (scopes, st) in answer["scopes"].as_object().unwrap() {
                if refused.contains(&scopes.as_str()) {
                    continue;
                }
                let style = scheme.of_scopes(&stack(scopes));
                assert_eq!(style.fg, color(&st["foreground"]), "{file}: `{scopes}` foreground");
                assert_eq!(style.bg, st.get("background").map(color), "{file}: `{scopes}` background");
                assert_eq!(
                    style.selection_fg,
                    st.get("selection_foreground").map(color),
                    "{file}: `{scopes}` selection_foreground"
                );
                let flag = |key: &str| st.get(key).and_then(Value::as_bool).unwrap_or(false);
                assert_eq!(style.font.bold, flag("bold"), "{file}: `{scopes}` bold");
                assert_eq!(style.font.italic, flag("italic"), "{file}: `{scopes}` italic");
                assert_eq!(style.font.glow, flag("glow"), "{file}: `{scopes}` glow");
                let underline = match style.font.underline {
                    Underline::None => None,
                    Underline::Plain => Some("underline"),
                    Underline::Stippled => Some("stippled_underline"),
                    Underline::Squiggly => Some("squiggly_underline"),
                };
                for key in ["underline", "stippled_underline", "squiggly_underline"] {
                    assert_eq!(underline == Some(key), flag(key), "{file}: `{scopes}` {key}");
                }
                checked += 1;
            }
        }
        assert!(checked > 100, "only {checked} answers were compared");
    }

    /// A scheme the user changed is offered as shipped and as changed; one
    /// they did not is offered once, and their own schemes are theirs alone.
    #[test]
    fn a_changed_scheme_is_offered_as_shipped_and_as_changed() {
        let names = |themes: &[&str], customs: &[&str]| {
            let owned = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            entries(&owned(themes), &owned(customs))
                .into_iter()
                .map(|entry| (entry.caption, entry.name))
                .collect::<Vec<_>>()
        };
        let pair = |caption: &str, name: &str| (caption.to_string(), name.to_string());
        let rows = names(&["Dracula", "mine", "solo"], &["Nord", "mine", "own"]);
        for (caption, name) in [
            pair("Nord", "Nord (original)"),
            pair("Nord (User)", "Nord"),
            pair("Dracula", "Dracula (original)"),
            pair("Dracula (User)", "Dracula"),
            pair("TwoDark", "TwoDark"),
            pair("user: mine", "mine (original)"),
            pair("user: mine (User)", "mine"),
            pair("user: solo", "solo"),
            pair("user: own", "own"),
        ] {
            assert!(rows.contains(&(caption.clone(), name.clone())), "{caption} → {name} in {rows:?}");
        }
        assert!(!rows.iter().any(|(c, _)| c == "user: Dracula" || c == "user: Nord"), "{rows:?}");
        assert!(!rows.iter().any(|(_, n)| n == "TwoDark (original)"), "nothing changed, nothing doubled");
    }

    /// The original of a scheme lays no customization over it, and a change
    /// made to it is a change to the customized scheme.
    #[test]
    fn a_change_to_the_original_is_made_to_the_customized_scheme() {
        let (original, errors) = ColorScheme::load("Nord (original)", 0, None);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(original.name, "Nord (original)");
        assert_eq!(original.custom_name(), "Nord");
        let (changed, _) = original.with_rule("string", [1, 2, 3, 255], 1);
        assert_eq!(changed.name, "Nord");
        assert_eq!(changed.of_scopes(&stack_of("string")).fg, Color32::from_rgb(1, 2, 3));
        let (unknown, errors) = ColorScheme::load("no such (original)", 0, None);
        assert_eq!(unknown.name, DEFAULT);
        assert!(!errors.is_empty());
    }

    /// A scheme is its name, whatever folder it was sorted into and whatever
    /// case its extension is in; and its path where another has the name.
    #[test]
    fn schemes_are_found_in_folders_of_the_users() {
        let root = crate::testing::temp_path("sorted-schemes");
        for file in [
            "b.tmTheme", "dark/deep/a.tmtheme", "dark/b.tmTheme", ".git/c.tmTheme", "dark/note.md",
            // Of the one beside it, of the one of its name, and of nobody.
            "dark/b.sublime-color-scheme", "mine/a.sublime-color-scheme", "own.sublime-color-scheme", "mine/own.sublime-color-scheme",
            "mine/Dracula.sublime-color-scheme",
        ] {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), "").unwrap();
        }
        let files = Files::of(&root);
        let at = |found: Option<&crate::user::Sorted>| found.map(|file| file.path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"));
        for (name, theme, custom) in [
            ("b", Some("b.tmTheme"), None),
            ("dark/b", Some("dark/b.tmTheme"), Some("dark/b.sublime-color-scheme")),
            ("a", Some("dark/deep/a.tmtheme"), Some("mine/a.sublime-color-scheme")),
            ("dark/deep/a", Some("dark/deep/a.tmtheme"), Some("mine/a.sublime-color-scheme")),
            ("own", None, Some("own.sublime-color-scheme")),
            ("mine/own", None, Some("mine/own.sublime-color-scheme")),
            ("Dracula", None, Some("mine/Dracula.sublime-color-scheme")),
            ("c", None, None),
            ("A", None, None),
            ("../b", None, None),
        ] {
            assert_eq!((at(files.theme(name)).as_deref(), at(files.custom(name)).as_deref()), (theme, custom), "{name}");
        }
        let mine: Vec<_> = files.entries().into_iter().filter(|entry| entry.caption.starts_with(USER_PREFIX) || entry.name.starts_with("Dracula")).map(|entry| entry.name).collect();
        assert_eq!(mine, ["Dracula (original)", "Dracula", "a (original)", "a", "b", "dark/b (original)", "dark/b", "mine/own", "own"]);
        assert!(Files::of(&root.join("none")).entries().iter().all(|entry| !entry.caption.starts_with(USER_PREFIX)));
    }

    #[test]
    fn a_scheme_path_stays_in_the_folder() {
        for name in ["", "/", "/x", "x/", "../x", "a/../../x", "a\\b", "C:/x", ".hidden", "a/.hidden"] {
            assert_eq!(custom_path(name), None, "{name}");
        }
    }

    /// The default has to be a scheme that exists, or the editor comes up
    /// grey and says so about itself.
    #[test]
    fn the_default_scheme_is_one_of_the_built_ins() {
        assert!(built_in(DEFAULT).is_some());
        let (scheme, errors) = ColorScheme::load(DEFAULT, 0, None);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(scheme.name, DEFAULT);
    }

    /// The default wears the editor's own page, and it is the scheme's own
    /// answer — what a reset on the settings page goes back to.
    #[test]
    fn the_default_scheme_wears_the_editors_page() {
        for (name, under, text) in OWN {
            let layer: SchemeFile = crate::user::jsonc::from_str(text).unwrap();
            let mut errors = Vec::new();
            compiled(under).unwrap().with(&layer, name, &mut errors);
            assert!(errors.is_empty(), "{name}: {errors:?}");
        }
        let scheme = ColorScheme::default();
        assert_eq!(scheme.globals().background, Color32::from_rgb(0x1e, 0x20, 0x24));
        assert_eq!(scheme.globals().gutter, Color32::from_rgb(0x1b, 0x1d, 0x21));
        assert_eq!(scheme.own_globals()["gutter"], Value::String("#1b1d21".into()));
        // The old marks: a box behind a matched bracket and nothing under it,
        // a plain line under a matched tag, and matches filled.
        assert_eq!(scheme.globals().brackets_background, Color32::from_rgb(0x40, 0x50, 0x60));
        assert_eq!(scheme.globals().brackets_options, globals::Marks::default());
        assert_eq!(scheme.globals().tags_options.underline, Underline::Plain);
        assert_eq!(scheme.globals().find_highlight, Color32::from_rgb(0x5c, 0x4a, 0x1e));
        assert_eq!(scheme.globals().find_highlight_foreground.a(), 0);
        assert_eq!(scheme.globals().selection_border.a(), 0, "no line round a selection");
        // And the scheme under it is left as its author wrote it.
        let (under, _) = ColorScheme::load(OWN[0].1, 0, None);
        assert_ne!(under.globals().background, scheme.globals().background);
    }

    /// Whatever the scheme under the light default colors can be read on its
    /// page: a rule that comes in with a refresh and is not answered for here
    /// is a color made for a dark one.
    #[test]
    fn the_light_default_can_be_read() {
        let light = |c: Color32| {
            let [r, g, b] = [c.r(), c.g(), c.b()].map(|v| match v as f32 / 255.0 {
                v if v <= 0.03928 => v / 12.92,
                v => ((v + 0.055) / 1.055).powf(2.4),
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let contrast = |a: Color32, b: Color32| light(a).max(light(b)) / light(a).min(light(b));
        let (scheme, errors) = ColorScheme::load(DEFAULT_LIGHT, 0, None);
        assert!(errors.is_empty(), "{errors:?}");
        let globals = scheme.globals();
        for number in [globals.gutter_foreground, globals.gutter_foreground_highlight] {
            assert!(contrast(number, globals.gutter) >= 4.5);
        }
        for rule in &scheme.base.rules {
            for selector in &rule.selector.selectors {
                let style = scheme.of_scopes(selector.path.as_slice());
                let page = style.bg.unwrap_or(globals.background);
                assert!(contrast(style.fg, page) >= 4.5, "{:?} is {:?} on {page:?}", selector.path, style.fg);
            }
        }
    }

    /// Sublime's own licence is compiled in, and it is the primary set's: the
    /// refresh that stages definitions used to delete it.
    #[test]
    fn sublimes_own_licence_travels_with_its_definitions() {
        let text = acknowledgements();
        assert!(
            text.contains("Syntax definitions (Sublime Text)"),
            "no section for the set that answers for most files"
        );
        assert!(
            text.contains("Permission to copy, use, modify, sell and distribute"),
            "the section is there and the licence text is not"
        );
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

    #[test]
    fn a_name_nothing_answers_to_is_reported_not_obeyed() {
        let (scheme, errors) = ColorScheme::load("no such scheme", 0, None);
        assert_eq!(scheme.name, DEFAULT);
        assert_eq!(errors.len(), 1);
    }

    /// A patch is green and red, and neither this file nor any other in the
    /// editor says the word `diff`.
    #[test]
    fn a_patch_is_green_and_red_because_the_scheme_says_so() {
        let (scheme, _) = ColorScheme::load(DEFAULT, 0, None);
        let stacks = [
            stack("source.diff"),
            stack("source.diff markup.inserted.diff"),
            stack("source.diff markup.deleted.diff"),
        ];
        let painted = scheme.palette(&mut StackColors::default(), &stacks);
        let (added, gone) = (painted[1].fg, painted[2].fg);
        assert_eq!(painted[0].fg, scheme.globals().foreground, "plain diff text is the foreground");
        assert!(added.g() > added.r(), "an added line is green: {added:?}");
        assert!(gone.r() > gone.g(), "a removed line is red: {gone:?}");
    }

    /// Every scheme offered loads cleanly, can be read — its text stands off
    /// its page — and colours something.
    #[test]
    fn every_scheme_offered_is_one_you_could_read() {
        let code = [
            stack("source.rust"),
            stack("source.rust keyword.control"),
            stack("source.rust string.quoted.double"),
            stack("source.rust comment.line"),
        ];
        let luminance = |c: Color32| {
            let [r, g, b, _] = c.to_srgba_unmultiplied();
            0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32
        };
        for entry in list() {
            let (scheme, errors) = ColorScheme::load(&entry.name, 0, None);
            assert!(errors.is_empty(), "{}: {errors:?}", entry.name);
            let globals = scheme.globals();
            assert!(
                (luminance(globals.foreground) - luminance(globals.background)).abs() > 60.0,
                "{}: text {:?} on {:?}",
                entry.name,
                globals.foreground,
                globals.background
            );
            let painted = scheme.palette(&mut StackColors::default(), &code);
            assert!(
                painted.iter().filter(|s| s.fg != globals.foreground).count() >= 2,
                "{}: colours nothing",
                entry.name
            );
        }
    }

    #[test]
    fn the_key_says_which_scheme_and_when() {
        let (first, _) = ColorScheme::load(DEFAULT, 7, None);
        let (again, _) = ColorScheme::load(DEFAULT, 7, None);
        assert_eq!(first.key, again.key, "one scheme, one column");
        let (later, _) = ColorScheme::load(DEFAULT, 8, None);
        assert_ne!(first.key, later.key, "a re-read is not the same colours");
        let (other, _) = ColorScheme::load("Nord", 7, None);
        assert_ne!(first.key, other.key, "two schemes are two columns");
    }

    #[test]
    fn the_acknowledgements_name_what_is_shipped() {
        let text = acknowledgements();
        assert!(text.contains("## Syntax definitions"));
        assert!(text.contains("## Colour schemes"));
        assert!(text.contains("sublimehq/Packages"));
        assert!(text.contains("## Crates") && text.contains("syntect "));
        assert!(text.matches("```text").count() > 4, "{text}");
    }

    /// The interface's own scopes are ones a scheme can answer.
    #[test]
    fn the_named_scopes_are_answered() {
        let (scheme, _) = ColorScheme::load("TwoDark", 0, None);
        for scope in NAMED {
            assert!(scheme.of_named(scope).is_some(), "{scope} has no colour");
        }
        let (default, _) = ColorScheme::load(DEFAULT, 0, None);
        assert!(
            NAMED.iter().filter(|s| default.of_named(s).is_some()).count() > NAMED.len() / 2,
            "the scheme we come up in answers hardly any of them"
        );
        assert_eq!(scheme.of_named("nothing.at.all"), None);
    }
}
