//! The settings window: every file the editor keeps that is a list of
//! *answers*, as one page.
//!
//! `settings.json` (what the application does), `editor.json` (what the code
//! is drawn like), `theme.json` (every gap in the interface), `colors.json`
//! (every colour of it), `lsp.json` (what the language server is asked),
//! `language-tool.json` (how prose is checked), `git.json` (the argv the Git
//! menu runs), `find.json` (what a walk goes past) and `external.json` (where
//! what is downloaded comes from). One page, because they
//! are one question asked eight ways, with the list down the left saying where
//! you are in it and scrolling you to the part you meant.
//!
//! **Nothing here is a list of settings.** Every row comes out of the `DOCS`
//! table the file is *written* from — the name, and the one line saying what
//! it does — and the widget comes out of the value's own type: a bool is a
//! checkbox, a number is a drag, a colour is the editor's own wheel. So a
//! preference added tomorrow is a line in that table and appears here with no
//! code written for it, and the caption it appears under is the caption the
//! file documents it with. The only tables here are the handful of answers a
//! type cannot give: which strings are a fixed set of choices, and what a
//! number's limits are.
//!
//! **Every answer, and only answers.** What is left out is what an input
//! *means* and what a menu *holds* — `keymap.json`, `mousemap.json`, the two
//! the sidebar has of its own, and `menus/`. Each of those is a shape rather
//! than a value: a chord is a grammar and a menu is a tree, and a page of
//! checkboxes is not what either wants. They are opened by name from the
//! palette, which is where every command with no chord is reached. Everything
//! else the editor keeps an answer in is here — a setting that is not on this
//! page is a setting nobody can find.
//!
//! A change is applied the instant it is made — that is the whole point of
//! previewing — so the editor beside the window is what the setting does.
//! `AppState::sync_settings` writes it back a moment later like every other
//! preference the editor changes at runtime, and Cancel puts back the answers
//! *this window* moved. See `state::settings_page`.
//!
//! **A search narrows both columns at once.** The box at the top of the list
//! matches every word of what is typed, in any order: fuzzily against what a
//! row is called — the palette's own scorer, so "wrdwrp" finds Word Wrap —
//! and as a plain word against the line saying what it does, because any three
//! letters are a subsequence of a sentence and fuzzy there would match
//! everything. A heading is a name too, and one that matches keeps everything
//! under it. A section nothing matched
//! is not on the page and not in the list either, so the list never names a
//! part the page is not showing. Escape clears the search before it closes the
//! window.
//!
//! Cost is what is on screen: the sections whose rectangles the scroll area is
//! not showing are skipped and their height left as a gap, so a page of a
//! hundred and sixty rows lays out the dozen you are looking at. The heights
//! are remembered with the search they were measured under, because a search
//! changes what a section holds.

use egui::{Id, RichText};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::keymap::command::{Command, Target};
use crate::state::action::Action;
use crate::state::settings_page::Group;
use crate::state::AppState;
use crate::user::colors::{Colors, Shade};
use crate::user::settings::SAID_BY_SYNTAX;

/// One of the four files, as the page shows it: which struct it is part of,
/// what it is called, the table it is documented by, and where its headings
/// start.
struct File {
    group: Group,
    /// What it is, which is what a heading says: the file it happens to be
    /// kept in follows in brackets, because that is the answer to a different
    /// question — where to go and edit this by hand.
    title: &'static str,
    name: &'static str,
    docs: &'static [(&'static str, &'static str)],
    sections: &'static [(&'static str, &'static str)],
}

const FILES: &[File] = &[
    File {
        group: Group::Settings,
        title: "Application",
        name: "settings.json",
        docs: crate::user::settings::APP_DOCS,
        sections: crate::user::settings::APP_SECTIONS,
    },
    File {
        group: Group::Settings,
        title: "Editor",
        name: "editor.json",
        docs: crate::user::settings::EDITOR_DOCS,
        sections: crate::user::settings::EDITOR_SECTIONS,
    },
    File {
        group: Group::Theme,
        title: "Layout",
        name: "theme.json",
        docs: crate::user::theme::DOCS,
        sections: crate::user::theme::SECTIONS,
    },
    File {
        group: Group::Colors(Shade::Dark),
        title: "Window Colors",
        name: "colors.json",
        docs: Colors::DOCS,
        sections: crate::user::colors::SECTIONS,
    },
    File {
        group: Group::Colors(Shade::Light),
        title: "Window Colors (Light)",
        name: "colors-light.json",
        docs: Colors::DOCS,
        sections: crate::user::colors::SECTIONS,
    },
    File {
        group: Group::ColorScheme,
        title: "Color Scheme",
        name: "<scheme>.sublime-color-scheme",
        docs: crate::user::color_scheme::Globals::DOCS,
        sections: crate::user::color_scheme::SECTIONS,
    },
    File {
        group: Group::Lsp,
        title: "Language Servers",
        name: "lsp.json",
        docs: crate::user::lsp::DOCS,
        sections: crate::user::lsp::SECTIONS,
    },
    File {
        group: Group::LanguageTool,
        title: "Prose Checker",
        name: "language-tool.json",
        docs: crate::user::language_tool::DOCS,
        sections: crate::user::language_tool::SECTIONS,
    },
    File {
        group: Group::Git,
        title: "Git",
        name: "git.json",
        docs: crate::user::git::DOCS,
        sections: crate::user::git::SECTIONS,
    },
    File {
        group: Group::Find,
        title: "Find in Files",
        name: "find.json",
        docs: crate::user::find::DOCS,
        sections: crate::user::find::SECTIONS,
    },
    File {
        group: Group::Format,
        title: "Formatting",
        name: "format.json",
        docs: crate::user::format::DOCS,
        sections: crate::user::format::SECTIONS,
    },
    File {
        group: Group::External,
        title: "External Downloads",
        name: "external.json",
        docs: crate::user::external::DOCS,
        sections: crate::user::external::SECTIONS,
    },
];

/// What a value is edited with, where its own type does not say.
///
/// A `bool` is a checkbox and a number is a drag without anybody deciding; a
/// *string* is where the type stops answering, because "left" is one of two
/// and a web search is a sentence. So the only entries here are the strings
/// that are a fixed set, the two numbers that may be absent, and the one map
/// nothing but the status bar should be writing.
enum Kind {
    /// Which servers each language has.
    Servers,
    Bool,
    /// A whole number, and a fractional one — the same widget, different steps.
    Int,
    Float,
    /// A line of text, committed as it is typed.
    Text,
    /// The same, committed when the field is left: naming a font rebuilds the
    /// glyph atlas, and doing that once per keystroke would be a rebuild for
    /// every prefix of the name.
    TextOnBlur,
    /// One of a fixed set. The empty caption's value is `null` in the file,
    /// which is how `display_server` says "whatever the session runs".
    Choice(&'static [(&'static str, &'static str)]),
    /// Four numbers: top, right, bottom, left, as `theme.json` writes them.
    Edges,
    /// A number that may be absent — `popup_width` is `null` until a popup is
    /// dragged wider.
    MaybeFloat,
    /// A colour, opened with the editor's own wheel.
    Color,
    /// A list of strings, one to a line: the names a walk goes past, the
    /// arguments a git command is run with, the rules the prose checker is to
    /// keep quiet about. A line each rather than a line of commas, because an
    /// entry may hold a space — `--pretty=format:%h %s` is one argument — and
    /// a separator that can appear inside an entry is not a separator.
    Lines,
    /// The same box, a whole number to a line: what an empty list's type
    /// cannot say it holds.
    Numbers,
    /// Not shown at all: a shape a row cannot hold, set from somewhere the
    /// user is already pointing at the thing it is about.
    Skip,
}

fn kind(group: Group, name: &str, value: &Value) -> Kind {
    if matches!(group, Group::Colors(_)) {
        return Kind::Color;
    }
    // A scheme's globals are colours, but for the two lists of marks and a
    // width, which their values' own types say.
    if group == Group::ColorScheme
        && value.as_str().is_some_and(|v| crate::user::colors::parse(v).is_some())
    {
        return Kind::Color;
    }
    match name {
        // Set from the status bar's syntax menu, pointing at the file it is
        // about — a map of extension to syntax name is a list this page has
        // nowhere to put and no list of syntaxes to offer.
        "syntax_by_extension" => Kind::Skip,
        // Its answers are rows, one syntax at a time: the one picked over the list.
        "by_syntax" => Kind::Skip,
        "appearance" => Kind::Choice(&[("dark", "Dark"), ("light", "Light"), ("system", "Follow the System")]),
        "tree_order" => Kind::Choice(&[("name", "Name"), ("extension", "Extension"), ("modified", "Date, Newest First")]),
        "sidebar_side" => Kind::Choice(&[("left", "Left"), ("right", "Right")]),
        "background_tasks" => Kind::Choice(&[("never", "Never"), ("slow", "When They Take a Moment"), ("always", "Always")]),
        "caret_style" => Kind::Choice(&[
            ("thin", "Thin"),
            ("line", "Line"),
            ("block", "Block"),
            ("underline", "Underline"),
        ]),
        "new_line_ending" => Kind::Choice(&[("lf", "LF (Linux)"), ("crlf", "CRLF (Windows)"), ("cr", "CR (Classic Mac)")]),
        "binary_files" => Kind::Choice(&[
            ("desktop", "Open With Default App"),
            ("open", "Open Here"),
            ("refuse", "Do Not Open"),
        ]),
        "display_server" => Kind::Choice(&[
            ("", "Automatic"),
            ("wayland", "Wayland"),
            ("x11", "X11"),
        ]),
        // What to say to each language server: a map of maps, in whatever
        // shape that server's own documentation describes. Not a row, and
        // inventing a widget for it would be inventing a vocabulary the editor
        // does not have — it is edited in the file, which the heading names.
        "servers" => Kind::Skip,
        "use" => Kind::Servers,
        // The formatters: a list of entries, each of them a name, two lists of
        // what it answers for, a list of files that have to exist and an argv.
        // A row cannot hold that, and a widget invented for it would be a
        // second grammar for a file whose whole point is that a person reads
        // it end to end. Edited in the file, which the heading names.
        "formatters" => Kind::Skip,
        // A list of names and argvs, edited in the file like the formatters.
        "tools" => Kind::Skip,
        // Pairs of a selector and characters, edited in the file.
        "complete_triggers" => Kind::Skip,
        "font" | "font_fallback" => Kind::TextOnBlur,
        // A list of words a half-typed one fails to parse as, and the row
        // shows what the scheme made of it: committed when the field is left.
        "brackets_options" | "tags_options" | "bracket_contents_options" => Kind::TextOnBlur,
        // The prose checker's server is trimmed of its trailing slashes the
        // moment it is applied, so a field committed per keystroke could never
        // be typed past `http:/`.
        "server" => Kind::TextOnBlur,
        "popup_width" | "popup_height" => Kind::MaybeFloat,
        "rulers" => Kind::Numbers,
        _ => match value {
            Value::Bool(_) => Kind::Bool,
            Value::Number(n) if n.is_f64() => Kind::Float,
            Value::Number(_) => Kind::Int,
            Value::String(_) => Kind::Text,
            // Four numbers are a margin — and only in the file that has
            // margins: four strings in `git.json` are four arguments.
            Value::Array(items)
                if group == Group::Theme
                    && items.len() == 4
                    && items.iter().all(Value::is_number) =>
            {
                Kind::Edges
            }
            Value::Array(items) if items.iter().all(Value::is_string) => Kind::Lines,
            // A value with no type to read: nothing sensible to draw, and
            // drawing something would be inventing an answer.
            _ => Kind::Skip,
        },
    }
}

/// How far a number may be dragged: as far as the editor takes it, which is found
/// by handing the code that limits it numbers past any limit. `None` where it
/// takes them all.
fn range(group: Group, name: &str) -> Option<(f64, f64)> {
    static KNOWN: std::sync::Mutex<BTreeMap<Group, Ranges>> = std::sync::Mutex::new(BTreeMap::new());
    if group == Group::ColorScheme {
        return built_in_defaults(group).get(name).filter(|value| value.is_number()).map(|_| crate::user::color_scheme::width_range(name));
    }
    let mut known = KNOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    known.entry(group).or_insert_with(|| ranges(group)).get(name).copied()
}

/// The least and the most of each number of a file.
type Ranges = BTreeMap<String, (f64, f64)>;

fn ranges(group: Group) -> Ranges {
    // From the largest there is: a field takes only what its type holds.
    const HUGE: [u32; 3] = [u32::MAX, u16::MAX as u32, u8::MAX as u32];
    let number = |value: &Value, at: f64| match value.is_f64() {
        true => Value::from(at),
        false => Value::from(at as i64),
    };
    let Some(defaults) = built_in_defaults(group).as_object() else { return BTreeMap::new() };
    let (mut least, mut most) = (serde_json::Map::new(), serde_json::Map::new());
    for (name, value) in defaults {
        let filled = |at: f64| match value {
            Value::Number(_) => Some(number(value, at)),
            // The sides of an edge, which share their limits.
            Value::Array(sides) if !sides.is_empty() && sides.iter().all(Value::is_number) => Some(sides.iter().map(|side| number(side, at)).collect()),
            _ => None,
        };
        let taken = |filled: &Value| clamped(group, Value::Object([(name.clone(), filled.clone())].into_iter().collect())).is_some();
        let Some(huge) = HUGE.iter().filter_map(|at| filled(f64::from(*at))).find(taken) else { continue };
        let Some(tiny) = [-1e6, 0.0].into_iter().filter_map(filled).find(taken) else { continue };
        most.insert(name.clone(), huge);
        least.insert(name.clone(), tiny);
    }
    // All of them at once, so that one kept above another has the least of both.
    let (Some(floor), Some(ceiling)) = (clamped(group, least.into()), clamped(group, most.clone().into())) else { return BTreeMap::new() };
    let first = |value: Option<&Value>| value.and_then(|value| value.get(0).unwrap_or(value).as_f64());
    most.iter()
        .filter_map(|(name, asked)| {
            let (min, max) = (first(floor.get(name))?, first(ceiling.get(name))?);
            (first(Some(asked)) != Some(max)).then(|| (name.clone(), (min.max(0.0), max)))
        })
        .collect()
}

/// These answers as the editor would take them, or `None` where their types do not.
fn clamped(group: Group, answers: Value) -> Option<Value> {
    fn through<T: serde::de::DeserializeOwned + serde::Serialize>(answers: Value, clamped: impl Fn(T) -> T) -> Option<Value> {
        serde_json::to_value(clamped(serde_json::from_value(answers).ok()?)).ok()
    }
    use crate::user::{find::Find, format::Format, language_tool::LanguageTool, lsp::Lsp, settings::Settings, theme::Metrics};
    match group {
        Group::Settings => through(answers, Settings::clamped),
        Group::Theme => through(answers, Metrics::clamped),
        Group::Lsp => through(answers, Lsp::clamped),
        Group::LanguageTool => through(answers, LanguageTool::clamped),
        Group::Find => through(answers, Find::clamped),
        Group::Format => through(answers, Format::clamped),
        Group::Colors(_) | Group::Git | Group::External | Group::ColorScheme => None,
    }
}

/// What a row goes back to: the editor's own answers, serialised once for the
/// life of the process, and for the scheme's globals what the scheme alone says.
fn defaults(state: &AppState, group: Group) -> &Value {
    match group {
        Group::ColorScheme => state.scheme().own_globals(),
        _ => built_in_defaults(group),
    }
}

fn built_in_defaults(group: Group) -> &'static Value {
    use std::sync::OnceLock;
    static SETTINGS: OnceLock<Value> = OnceLock::new();
    static THEME: OnceLock<Value> = OnceLock::new();
    static COLORS: [OnceLock<Value>; Shade::ALL.len()] = [const { OnceLock::new() }; Shade::ALL.len()];
    static LSP: OnceLock<Value> = OnceLock::new();
    static PROSE: OnceLock<Value> = OnceLock::new();
    static GIT: OnceLock<Value> = OnceLock::new();
    static FIND: OnceLock<Value> = OnceLock::new();
    static FORMAT: OnceLock<Value> = OnceLock::new();
    static EXTERNAL: OnceLock<Value> = OnceLock::new();
    static SCHEME: OnceLock<Value> = OnceLock::new();
    match group {
        Group::Settings => SETTINGS.get_or_init(|| {
            serde_json::to_value(crate::user::settings::Settings::default()).unwrap_or_default()
        }),
        Group::Theme => THEME.get_or_init(|| {
            serde_json::to_value(crate::user::theme::Metrics::default()).unwrap_or_default()
        }),
        Group::Colors(shade) => COLORS[shade as usize].get_or_init(|| {
            serde_json::to_value(Colors::built_in(shade)).unwrap_or_default()
        }),
        Group::Lsp => LSP.get_or_init(|| {
            serde_json::to_value(crate::user::lsp::Lsp::default()).unwrap_or_default()
        }),
        Group::LanguageTool => PROSE.get_or_init(|| {
            serde_json::to_value(crate::user::language_tool::LanguageTool::default())
                .unwrap_or_default()
        }),
        Group::Git => GIT.get_or_init(|| {
            serde_json::to_value(crate::user::git::Git::default()).unwrap_or_default()
        }),
        Group::Find => FIND.get_or_init(|| {
            serde_json::to_value(crate::user::find::Find::default()).unwrap_or_default()
        }),
        Group::Format => FORMAT.get_or_init(|| {
            serde_json::to_value(crate::user::format::Format::default()).unwrap_or_default()
        }),
        Group::External => EXTERNAL.get_or_init(|| {
            serde_json::to_value(crate::user::external::External::default()).unwrap_or_default()
        }),
        Group::ColorScheme => SCHEME.get_or_init(|| {
            crate::user::color_scheme::ColorScheme::default().own_globals().clone()
        }),
    }
}

/// Where the page keeps what only the page needs: where each heading is, which
/// one the list is pointing at, and which one was asked for.
///
/// In egui's memory rather than in `AppState`, for the reason the colour
/// wheel's conversion is: it is a fact about a widget on a screen, not about
/// the editor, and it is worked out by the frame that draws it.
fn key(win: u64, what: &str) -> Id {
    Id::unique(("settings-page", win, what))
}

/// Every heading and where it starts, from the last frame that laid the page
/// out: what the list down the left scrolls to, and what says which section is
/// on screen.
type Marks = Vec<(String, f32, f32)>;

/// What decides which rows there are: the search, and the syntax picked.
type LaidOutFor = (String, Option<String>);

/// What the search box holds, which is the only thing that decides what the
/// list and the page are showing. In egui's memory with the rest of this
/// window's shape: a search is about the window it was typed in, and the
/// window next door is looking for something else — or for nothing.
fn needle(ctx: &egui::Context, win: u64) -> String {
    ctx.data(|d| d.get_temp::<String>(key(win, "filter"))).unwrap_or_default()
}

/// The syntax whose answers the page is showing, or `None` for every file's.
fn picked_syntax(ctx: &egui::Context, win: u64) -> Option<String> {
    ctx.data(|d| d.get_temp::<Option<String>>(key(win, "syntax"))).flatten()
}

/// The syntaxes to pick from: those with an answer of their own, and those of
/// the open files, which are what somebody has a mind to set.
fn syntaxes_offered(state: &AppState) -> std::collections::BTreeSet<&str> {
    let said = state.settings().by_syntax.keys().map(String::as_str);
    said.chain(state.docs.values().filter_map(|doc| doc.syntax.as_deref())).collect()
}

/// Which files the page is about: all, or those of one syntax.
fn syntax_choice(state: &AppState, ui: &mut egui::Ui, win: u64, picked: Option<&str>) {
    const ALL: &str = "All Files";
    let width = ui.available_width();
    let mut now = None;
    let choice = ui.scope(|ui| {
        field_look(state, ui);
        egui::ComboBox::from_id_salt(key(win, "syntaxes")).width(width).truncate().selected_text(picked.unwrap_or(ALL)).show_ui(ui, |ui| {
            let offered = syntaxes_offered(state).into_iter().map(Some);
            for syntax in std::iter::once(None).chain(offered) {
                if ui.selectable_label(syntax == picked, syntax.unwrap_or(ALL)).clicked() {
                    now = Some(syntax.map(str::to_string));
                }
            }
        })
    });
    super::tooltip::on(state, &choice.inner.response, "Which files these settings are for: all, or those of one syntax. Open a file to have its syntax here.");
    if let Some(syntax) = now {
        ui.ctx().data_mut(|d| d.insert_temp(key(win, "syntax"), syntax));
        let search = needle(ui.ctx(), win);
        search_for(ui.ctx(), win, search);
    }
}

/// Put `text` in the search box, and the page back at its top: what it was
/// scrolled to, or asked to scroll to, was a place on a page that is gone.
fn search_for(ctx: &egui::Context, win: u64, text: String) {
    ctx.data_mut(|d| {
        d.insert_temp(key(win, "filter"), text);
        d.remove_temp::<String>(key(win, "wanted"));
        d.remove_temp::<String>(key(win, "picked"));
        d.insert_temp(key(win, "top"), true);
    });
}

/// The heading being read, `top` points down a page `height` of which shows:
/// the last to start above a line that is the top of the view, and that slides
/// to its foot over the end of the page, whose headings never reach the top.
fn reading(marks: &Marks, top: f32, height: f32) -> Option<&str> {
    let range = (marks.last().map(|(_, y, tall)| y + tall)? - height).max(0.0);
    let slide = range.min(height);
    let left = (range - top).max(0.0);
    let line = match left < slide {
        true => top + height * (1.0 - left / slide),
        false => top,
    };
    let after = marks.partition_point(|(_, y, _)| *y <= line + 1.0);
    marks.get(after.saturating_sub(1)).map(|(id, _, _)| id.as_str())
}

/// Whether the page is still where picking this heading in the list left it.
fn rests_on(marks: &Marks, id: &str, top: f32, height: f32) -> bool {
    let Some((_, end, tall)) = marks.last() else { return false };
    let range = (end + tall - height).max(0.0);
    marks.iter().any(|(mark, y, _)| mark == id && (y.min(range) - top.min(range)).abs() < 1.5)
}

/// How wide a field that holds words is, and one that holds a number, against
/// the size of the text in them.
const WORDS: f32 = 22.0;
const NUMBER: f32 = 6.0;

/// How tall a field is, the same way.
const FIELD: f32 = 2.0;

/// One look for every field in this window, whatever its widget: the same
/// text, height, fill and outline.
fn field_look(state: &AppState, ui: &mut egui::Ui) {
    let theme = state.theme();
    let size = state.ui_font_size();
    let style = ui.style_mut();
    for text in [egui::TextStyle::Body, egui::TextStyle::Button] {
        style.text_styles.insert(text, egui::FontId::proportional(size));
    }
    style.drag_value_text_style = egui::TextStyle::Button;
    style.spacing.interact_size = egui::vec2(size * NUMBER, size * FIELD);
    style.spacing.combo_width = size * WORDS;
    let visuals = &mut style.visuals;
    visuals.extreme_bg_color = theme.chrome;
    let line = |color| egui::Stroke::new(theme.metrics.border.max(1.0), color);
    for (widget, color) in [
        (&mut visuals.widgets.inactive, theme.text_dim.gamma_multiply(0.6)),
        (&mut visuals.widgets.hovered, theme.text_dim),
        (&mut visuals.widgets.active, theme.accent),
        (&mut visuals.widgets.open, theme.accent),
    ] {
        widget.bg_stroke = line(color);
        widget.bg_fill = theme.chrome;
        widget.weak_bg_fill = theme.chrome;
        widget.expansion = 0.0;
    }
}

/// The rows one heading covers: from the field it starts at to the field the
/// next heading starts at. Worked out rather than written down, so the
/// sections table stays one line per heading and cannot fall out of step with
/// the order of the file.
fn section_docs(file: &File, index: usize) -> &'static [(&'static str, &'static str)] {
    let at = file.sections[index].0;
    let start = file.docs.iter().position(|(name, _)| *name == at).unwrap_or(0);
    let end = file
        .sections
        .get(index + 1)
        .and_then(|(next, _)| file.docs.iter().position(|(name, _)| name == next))
        .unwrap_or(file.docs.len());
    &file.docs[start..end]
}

/// Whether one word of a search is looking for this: fuzzily in what it is
/// *called*, plainly in what it *does*.
///
/// The name is matched by the palette's own scorer — `ui::palette::score`, the
/// same subsequence match the command palette finds "sav as" with — so
/// "wrdwrp" and "wwrap" still find Word Wrap, and a letter missed on the way
/// past does not empty the page. What a row is called is a couple of words
/// long, which is the length a subsequence match says something about.
///
/// The line saying what it does is matched literally, and deliberately: it is
/// a sentence, and any three letters are a subsequence of a sentence — fuzzy
/// there would leave most of the page matching most of what is typed, which is
/// not a search. So the description answers to the word, and the name answers
/// to the shape of it.
fn hits(word: &str, name: &str, doc: &str) -> bool {
    crate::state::palette::score(word, &format!("{} {name}", title_case(name))).is_some()
        || doc.to_lowercase().contains(word)
}

/// Whether a search is looking for this row: every word of it, each in the
/// name or in the description. Words rather than the whole phrase, so "wrap
/// long" finds `word_wrap` and "sidebar colour" finds the colour of the
/// sidebar without the two having to be typed in the order the text happens to
/// run.
fn wanted_by(needle: &str, row: &(&str, &str)) -> bool {
    let (name, doc) = row;
    needle.split_whitespace().all(|word| hits(word, name, doc))
}

/// Which sections of a file a search leaves, and which of their rows: the
/// index of the heading, and the rows under it that are still to be drawn.
///
/// A heading that matches keeps everything under it — asking for "Minimap"
/// means the minimap, not the two of its settings that happen to spell it —
/// and otherwise the rows answer for themselves. A section nothing matched is
/// not in the list at all, and neither is a file none of whose sections are.
///
/// Bounded by the tables, which are a hundred and sixty rows compiled in, not
/// by anything the user has: this runs twice a frame in one window and touches
/// no allocation the search box is empty for.
fn shown(
    file: &File,
    needle: &str,
    syntax: Option<&str>,
    values: &Value,
) -> Vec<(usize, Vec<&'static (&'static str, &'static str)>)> {
    let mut out = Vec::new();
    for index in 0..file.sections.len() {
        let (_, heading) = file.sections[index];
        // A heading is a name too, and is matched as one: "mnmp" finds the
        // minimap's section as it finds the minimap's settings.
        let whole = !needle.is_empty()
            && needle
                .split_whitespace()
                .all(|word| crate::state::palette::score(word, heading).is_some());
        let rows: Vec<_> = section_docs(file, index)
            .iter()
            .filter(|row| match values.get(row.0) {
                // A value the page has no widget for is not a row, so it is
                // not something a search can land on either.
                Some(value) => !matches!(kind(file.group, row.0, value), Kind::Skip),
                None => false,
            })
            .filter(|row| syntax.is_none() || file.group == Group::Settings && SAID_BY_SYNTAX.contains(&row.0))
            .filter(|row| needle.is_empty() || whole || wanted_by(needle, row))
            .collect();
        if !rows.is_empty() {
            out.push((index, rows));
        }
    }
    out
}

/// What the files say right now, which is what lets every row be built from
/// the tables rather than written out by hand.
struct Live<'a> {
    files: [Arc<Value>; 10],
    scheme: &'a Value,
}

impl<'a> Live<'a> {
    fn of(state: &'a AppState, ctx: &egui::Context, syntax: Option<&str>) -> Live<'a> {
        Live {
            files: [
                written(ctx, state.settings_for(syntax)),
                written(ctx, state.metrics()),
                written(ctx, &*state.lsp_settings),
                written(ctx, &*state.language_tool),
                written(ctx, &*state.git_settings),
                written(ctx, &*state.find_settings),
                written(ctx, &*state.format_settings),
                written(ctx, &*state.external),
                written_as(ctx, Shade::Dark, state.theme().colors(Shade::Dark)),
                written_as(ctx, Shade::Light, state.theme().colors(Shade::Light)),
            ],
            scheme: state.scheme().globals_written(),
        }
    }

    fn get(&self, group: Group) -> &Value {
        match group {
            Group::Settings => &self.files[0],
            Group::Theme => &self.files[1],
            Group::Lsp => &self.files[2],
            Group::LanguageTool => &self.files[3],
            Group::Git => &self.files[4],
            Group::Find => &self.files[5],
            Group::Format => &self.files[6],
            Group::External => &self.files[7],
            Group::Colors(shade) => &self.files[8 + shade as usize],
            Group::ColorScheme => self.scheme,
        }
    }
}

/// One file's answers as JSON, from the last frame while they are the same
/// answers. Kept in egui's memory, one of each kind.
fn written<T>(ctx: &egui::Context, answers: &T) -> Arc<Value>
where
    T: Clone + PartialEq + serde::Serialize + Send + Sync + 'static,
{
    written_as(ctx, (), answers)
}

/// The same for a kind there are several of. egui tells the rest apart by type.
fn written_as<T>(ctx: &egui::Context, which: impl std::hash::Hash + std::fmt::Debug, answers: &T) -> Arc<Value>
where
    T: Clone + PartialEq + serde::Serialize + Send + Sync + 'static,
{
    let id = Id::unique(("settings-written", which));
    let last: Option<Arc<(T, Arc<Value>)>> = ctx.data(|d| d.get_temp(id));
    if let Some(last) = last.filter(|last| last.0 == *answers) {
        return last.1.clone();
    }
    let value = Arc::new(serde_json::to_value(answers).unwrap_or_default());
    ctx.data_mut(|d| d.insert_temp(id, Arc::new((answers.clone(), value.clone()))));
    value
}

pub fn ui(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let win = state.win().id.0;

    // What is being searched for, which decides what the list and the page are
    // showing. Read before anything is drawn, because both of them are built
    // from it.
    let mut search = needle(ui.ctx(), win).to_lowercase();
    let syntax = picked_syntax(ui.ctx(), win);
    let syntax = syntax.as_deref();

    // Escape closes the window, which asks before throwing anything away —
    // `close_window` is the judge of that, here as everywhere else. Not while
    // that question is up: Escape is the dialog's own then, and taking it
    // first would be the window asking itself the same thing again for as
    // long as the key was pressed.
    //
    // While a search is on it clears the search instead: the window is showing
    // a part of itself, and the key that says "never mind" means the narrowing
    // first and the window after — the same order Escape is answered in
    // anywhere else something is open on top of something else.
    if state.win().dialog.is_none()
        && ui
            .ctx()
            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        match search.is_empty() {
            true => actions.push(Action::CloseWindow(state.win().id)),
            false => {
                search.clear();
                search_for(ui.ctx(), win, String::new());
            }
        }
    }

    // Zoom, from whatever `keymap.json` and `mousemap.json` bind it to —
    // Ctrl and the wheel, Ctrl+plus, Ctrl+0. The maps are dispatched here like
    // anywhere else so the gesture is the user's to rebind, and only what the
    // *program* or any window answers is kept: everything else in those files is
    // about a document or about a window's tabs, and this window has neither.
    actions.extend(
        state
            .keymaps
            .get(crate::keymap::Layer::Main)
            .dispatch_only(state, ui.ctx(), &crate::keymap::command::Target::None, |action| {
                matches!(
                    action,
                    Action::AdjustZoom(_)
                        | Action::SetZoom(_)
                        | Action::CloseWindow(_)
                        | Action::ToggleFullscreen(_)
                        | Action::MinimizeWindow(_)
                        | Action::MaximizeWindow(_)
                        | Action::Quit
                )
            }),
    );

    // The title bar. There is no other one: `window_decorations` off means the
    // editor draws its own, and in a window with no tabs there is no tab strip
    // to be it — so this window has a strip of its own with the same three
    // buttons in the same corner, and blank bar to drag it by. With the
    // desktop's decorations on it is the desktop's job and this is not drawn.
    if !state.settings().window_decorations {
        egui::Panel::top(Id::unique(("settings-title", win)))
            .exact_size(metrics.tabbar_height)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(theme.tabbar))
            .show(ui, |ui| {
                let full = ui.max_rect();
                // The tab bar's padding, so the buttons are where its own are.
                let bar = full - super::tabbar_padding(ui, metrics).margin();
                let has_buttons = super::sidebar::window_buttons_shown(state);
                if has_buttons {
                    actions.extend(super::tabbar::window_buttons(state, ui, bar));
                }
                // What it is, and blank bar out to the buttons to drag it by —
                // the same gesture the tab bar's blank is, because it is the
                // same thing: a window with nowhere to grab cannot be moved.
                let blank = egui::Rect::from_min_max(full.left_top(), egui::Pos2::new(if has_buttons { super::tabbar::window_buttons_rect(state, bar).left() } else { full.right() }, full.bottom()));
                let response =
                    ui.interact(blank, ui.scope_id().with("settings_drag"), egui::Sense::click_and_drag());
                if response.drag_started_by(egui::PointerButton::Primary) {
                    actions.push(Action::DragWindow(state.win().id));
                }
                if response.double_clicked() {
                    actions.push(Action::MaximizeWindow(state.win().id));
                }
                super::ink::caption(
                    ui.painter(),
                    egui::Pos2::new(blank.left() + metrics.tab_padding.left.max(super::sidebar::corner_room(state, ui.ctx())), bar.center().y),
                    egui::Align::Min,
                    "Settings",
                    &egui::FontId::proportional(state.ui_font_size()),
                    theme.text,
                );
            });
    }

    // The three buttons, along the bottom, where a page of settings puts them.
    // Save and Cancel at the trailing edge — the pair is read as one thing —
    // and Defaults at the other end, away from them, because it is not one of
    // the two answers to the question "am I done".
    egui::Panel::bottom(Id::unique(("settings-buttons", win)))
        .frame(
            egui::Frame::NONE
                .fill(theme.chrome)
                .inner_margin(metrics.dialog_padding)
                .stroke(egui::Stroke::NONE),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let reset = ui.button("Reset to Defaults");
                super::tooltip::on(state, &reset, "Reset every setting except zoom and font size. Cancel undoes it.");
                if reset.clicked() {
                    actions.extend(Command::ResetSettings.to_action_for(state, &Target::None));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new("Save")
                                .min_size(egui::vec2(metrics.dialog_button_width, 0.0)),
                        )
                        .clicked()
                    {
                        actions.extend(Command::SaveSettings.to_action_for(state, &Target::None));
                    }
                    let cancel = ui.add(egui::Button::new("Cancel").min_size(egui::vec2(metrics.dialog_button_width, 0.0)));
                    super::tooltip::on(state, &cancel, "Undo every change made in this window");
                    if cancel.clicked() {
                        actions.extend(Command::DiscardSettings.to_action_for(state, &Target::None));
                    }
                    // What Save is going to do that the editing did not: the
                    // two settings that cannot be previewed, and the restart
                    // they cost. Said here, beside the button that does it,
                    // rather than in a dialog after the fact.
                    let pending = state
                        .win()
                        .settings
                        .as_ref()
                        .is_some_and(|page| !page.pending.is_empty());
                    if pending {
                        crate::ui::words::label(ui, 
                            RichText::new("Save will restart the editor to apply some changes")
                                .color(theme.text_dim),
                        );
                    }
                });
            });
        });

    // The list. Every heading in the four files, under the file it is in, and
    // a click on one scrolls the page to it.
    //
    // The heights are remembered with the search they were laid out under: a
    // search changes which rows a section holds, so a height measured before
    // it is a height of something else, and skipping a section by it would
    // leave a gap where the rows are.
    let marks: Marks = ui
        .ctx()
        .data(|d| d.get_temp::<(LaidOutFor, Marks)>(key(win, "marks")))
        .filter(|((search_was, syntax_was), _)| *search_was == search && syntax_was.as_deref() == syntax)
        .map(|(_, marks)| marks)
        .unwrap_or_default();
    let showing: Option<String> = ui.ctx().data(|d| d.get_temp(key(win, "showing")));
    let width = list_width(state, ui.ctx(), win);
    let values = Live::of(state, ui.ctx(), syntax);
    egui::Panel::left(Id::unique(("settings-list", win)))
        .exact_size(width)
        // Fixed, and no rule down its edge: the list has a colour of its own,
        // which is what divides it from the page — the same argument the
        // sidebar makes, and the same reason egui's own handle is turned off
        // rather than left to draw a line nobody asked for.
        .resizable(false)
        .show_separator_line(false)
        // The page's own padding rather than the sidebar's: this list and the
        // page beside it are two columns of one thing, so they start at the
        // same distance from the top of the window and their headings stand
        // the same distance in from their own edge.
        .frame(
            egui::Frame::NONE
                .fill(theme.sidebar)
                .inner_margin(metrics.dialog_padding),
        )
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            // The box you narrow all of it with, at the top of the list it
            // narrows — not in the title bar, which the desktop draws unless
            // the editor was told to draw its own, so a field up there would
            // be a field half the installs do not have. Here it is above the
            // thing it is about, in both.
            let mut typed = needle(ui.ctx(), win);
            // The keyboard starts here, once, and from before the field reads
            // the frame the window opens on.
            let field = key(win, "search");
            if !ui.ctx().data(|d| d.get_temp::<bool>(key(win, "greeted")).unwrap_or(false)) {
                ui.ctx().data_mut(|d| d.insert_temp(key(win, "greeted"), true));
                ui.memory_mut(|mem| mem.request_focus(field));
            }
            let edit = ui
                .scope(|ui| {
                    field_look(state, ui);
                    crate::ui::caret::text_edit(
                        state,
                        ui,
                        egui::TextEdit::singleline(&mut typed)
                            .id(field)
                            .desired_width(f32::INFINITY)
                            .align(egui::Align2::LEFT_CENTER)
                            // Room for the cross, there or not, so the text
                            // does not move when it comes.
                            .suffix(egui::Atom::custom(egui::IdSalt::new("clear"), egui::Vec2::splat(state.ui_font_size())))
                            .hint_text("Search settings"),
                    )
                })
                .inner;
            if edit.changed() {
                search_for(ui.ctx(), win, typed.clone());
            }
            if !typed.is_empty() {
                let side = edit.rect.height();
                let end = egui::Rect::from_min_max(egui::pos2(edit.rect.right() - side, edit.rect.top()), edit.rect.max);
                let clear = super::button::icon_at(state, ui, end, key(win, "clear"), super::icon::CLOSE, "Clear search")
                    .on_hover_cursor(egui::CursorIcon::Default);
                if clear.clicked() {
                    search_for(ui.ctx(), win, String::new());
                    edit.request_focus();
                }
            }
            ui.add_space(metrics.dialog_padding.top);
            syntax_choice(state, ui, win, syntax);
            ui.add_space(metrics.dialog_padding.top);
            egui::ScrollArea::vertical()
                .id_salt(("settings-list-scroll", win))
                .show(ui, |ui| {
                    // Plainly top-down, never *justified*. A justified layout
                    // is not only about how wide a widget is: egui hands the
                    // flag to the text layout as well, and a justified galley
                    // spreads its glyphs to fill the line — which is a heading
                    // whose letters are further apart than the ones under it,
                    // and further apart again on the longer rows. The rows are
                    // the width of the list because `entry` allocates that
                    // width itself.
                    ui.vertical(|ui| {
                        // Only the headings a search left, and only the files
                        // that still have one: a list naming sections the page
                        // beside it is not showing is a list that scrolls to
                        // nowhere.
                        let mut first = true;
                        for file in FILES {
                            let sections = shown(file, &search, syntax, values.get(file.group));
                            if sections.is_empty() {
                                continue;
                            }
                            category(state, ui, file, first);
                            first = false;
                            for (index, _) in sections {
                                let (field, heading) = file.sections[index];
                                let id = section_id(file, field);
                                let here = showing.as_deref() == Some(id.as_str());
                                let row = entry(state, ui, heading, here);
                                // Brought into the list's view when the page
                                // moves on to it, and only then: the list can
                                // still be scrolled by hand.
                                let followed = key(win, "followed");
                                if here && ui.ctx().data(|d| d.get_temp::<String>(followed)).as_ref() != Some(&id) {
                                    ui.ctx().data_mut(|d| d.insert_temp(followed, id.clone()));
                                    let near = row.rect.expand2(egui::vec2(0.0, row.rect.height() * 2.0));
                                    let glide = match state.settings().smooth_scrolling {
                                        true => egui::style::ScrollAnimation::default(),
                                        false => egui::style::ScrollAnimation::none(),
                                    };
                                    ui.scroll_to_rect_animation(near, None, glide);
                                }
                                if row.clicked() {
                                    ui.ctx().data_mut(|d| {
                                        d.insert_temp(key(win, "wanted"), id.clone())
                                    });
                                }
                            }
                        }
                    });
                });
        });

    let page = egui::CentralPanel::no_frame()
        .frame(
            // No margin at the right: the scrollbar belongs at the edge of the
            // window, and a margin here would move the bar in with the words
            // rather than keeping the words clear of the bar. What the content
            // keeps clear of it is set inside the scroll area, below.
            egui::Frame::NONE.fill(theme.bg).inner_margin(egui::Margin {
                right: 0,
                ..metrics.dialog_padding.margin()
            }),
        )
        .show(ui, |ui| actions.extend(page(state, ui, win, &marks, (&search, syntax), &values)));

    // The edge between the list and the page, dragged like the sidebar's — the
    // same strip of pointer, the same cursor, drawing nothing, because the two
    // colours are what divides them. After the page, so a scroll area ending
    // at that edge cannot eat the drag, and only down the page's own height,
    // so it is not lying across the title bar and the buttons. What it leaves
    // behind is this window's alone: how wide its list is says nothing about
    // the editor, so it is not `theme.json`'s `sidebar_width` and never writes
    // to it.
    grip(ui, win, width, page.response.rect.y_range());

    // The dialog the close button raises, over the page like anywhere else.
    actions.extend(super::dialog::ui(state, ui));
    // And the window's own edges, which are what resizes a window the desktop
    // draws no frame around. Last in the frame, like everywhere else, so the
    // few points at the edge belong to the window rather than to whatever is
    // drawn under them.
    actions.extend(super::edges(state, ui));
    actions
}

/// How narrow and how wide the list down the left may be dragged.
const LIST_RANGE: egui::Rangef = egui::Rangef { min: 150.0, max: 520.0 };

/// How wide it is now. The editor's own idea of how wide a list of names is
/// until this window is told otherwise, and after that whatever it was dragged
/// to — kept in egui's memory, with the window, because it is a fact about
/// this window's shape and not about the editor. `theme.json` is untouched:
/// dragging this must not move the sidebar in the window next door.
fn list_width(state: &AppState, ctx: &egui::Context, win: u64) -> f32 {
    ctx.data(|d| d.get_temp::<f32>(key(win, "width")))
        .unwrap_or(state.metrics().sidebar_width)
        .clamp(LIST_RANGE.min, LIST_RANGE.max)
}

/// The strip you grab to drag that edge: the same width and the same cursor
/// the sidebar's is, so the gesture is the one the editor already teaches.
fn grip(ui: &egui::Ui, win: u64, width: f32, y: egui::Rangef) {
    let rect = ui.ctx().content_rect();
    let grab = ui.style().interaction.resize_grab_radius_side;
    let handle = egui::Rect::from_x_y_ranges(
        egui::Rangef::new(rect.left() + width - grab, rect.left() + width + grab),
        y,
    );
    let response = ui.interact(handle, Id::unique(("settings-list-grip", win)), egui::Sense::drag());
    if response.hovered() || response.dragged() {
        // Which way it can still go, so the cursor never points at a direction
        // the width is already at the end of.
        ui.ctx().set_cursor_icon(match width {
            w if w <= LIST_RANGE.min => egui::CursorIcon::ResizeEast,
            w if w >= LIST_RANGE.max => egui::CursorIcon::ResizeWest,
            _ => egui::CursorIcon::ResizeHorizontal,
        });
    }
    if response.dragged()
        && let Some(at) = response.interact_pointer_pos()
    {
        let now = (at.x - rect.left()).clamp(LIST_RANGE.min, LIST_RANGE.max);
        ui.ctx().data_mut(|d| d.insert_temp(key(win, "width"), now));
    }
}

/// One of the four files, in the list down the left: what it is called, and
/// the line under it saying what it is for. Not a row you can pick — the
/// headings under it are — so it is drawn as text rather than as a button.
fn category(state: &AppState, ui: &mut egui::Ui, file: &File, first: bool) {
    let size = state.ui_font_size();
    // The air belongs *between* two files, not above the first one: a list
    // that starts lower than the page beside it is a list that looks like it
    // was hung a little wrong. So the top of the first heading is the panel's
    // own padding and nothing else.
    if !first {
        ui.add_space(size * 1.6);
    }
    crate::ui::words::label(ui, file_heading(state, file, size * 1.25));
    ui.add_space(size * 0.4);
}

/// A file's heading, as one line: what it is, then the file it is kept in, in
/// brackets and a shade quieter.
///
/// One line rather than two. A title with a subtitle under it is two rows for
/// one thing, four times over in a list of a dozen headings — and the file
/// name is not a second fact about the file, it is where to go and edit this
/// by hand, which is worth saying beside the name and not underneath it.
fn file_heading(state: &AppState, file: &File, size: f32) -> egui::text::LayoutJob {
    let theme = state.theme();
    let mut job = egui::text::LayoutJob::default();
    job.append(
        file.title,
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::proportional(size),
            color: theme.text,
            ..Default::default()
        },
    );
    // The scheme's file is named after whichever scheme is in force.
    let name = match file.group {
        Group::ColorScheme => format!("{}.{}", state.scheme().custom_name(), crate::user::color_scheme::EXTENSION),
        _ => file.name.to_string(),
    };
    job.append(
        &format!(" ({name})"),
        0.0,
        egui::TextFormat {
            // Smaller, but not the small that has to be leaned in for: this is
            // the answer to "which file is this" and is read as often as the
            // title beside it.
            font_id: egui::FontId::proportional(size * 0.8),
            color: theme.text_dim,
            ..Default::default()
        },
    );
    job
}

/// One heading under it. No box and no mark: the one you are looking at is the
/// one drawn in the colour text is, and the rest are dim — which is the whole
/// of what "you are here" has to say in a list this short. Indented, so the
/// two levels read as two levels without a second colour or a rule.
fn entry(state: &AppState, ui: &mut egui::Ui, caption: &str, here: bool) -> egui::Response {
    let theme = state.theme();
    let metrics = &theme.metrics;
    let size = state.ui_font_size();
    // The whole row, edge to edge: a click anywhere along it is a click on the
    // heading it names. A caption-sized target in a column of empty space is a
    // row you have to aim at.
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), metrics.row_height.max(size * 1.8)),
        egui::Sense::click(),
    );
    if !ui.is_rect_visible(rect) {
        return response;
    }
    // Nothing behind it while it is only being read — the one you are in is
    // said by the colour of the words. Under the pointer there is a wash, so
    // the row you would land on is the row that lights up, in the hover every
    // list here has.
    if response.hovered() {
        ui.painter().rect_filled(rect, metrics.rounding(metrics.row_rounding), theme.chrome_active);
    }
    let color = match here {
        true => theme.text,
        false => theme.text_dim,
    };
    // One step in from the heading it hangs under — the same step the file
    // tree indents a level by, which is what that number is for. The band
    // behind it still runs the width of the list: what is indented is the
    // word, not what answers the click.
    super::ink::caption(
        ui.painter(),
        egui::Pos2::new(rect.left() + metrics.row_indent, rect.center().y),
        egui::Align::Min,
        caption,
        &egui::FontId::proportional(size * 1.1),
        color,
    );
    response
}

/// A heading's name, which is what the list scrolls to: the file it is in and
/// the field it starts at, because two files may well both have a "Sidebar".
fn section_id(file: &File, field: &str) -> String {
    format!("{}#{field}", file.name)
}

/// The page itself: four files, one after the other, each under its headings.
fn page(
    state: &AppState,
    ui: &mut egui::Ui,
    win: u64,
    marks: &Marks,
    (search, syntax): (&str, Option<&str>),
    values: &Live,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();

    // Where the list asked to be taken. Resolvable only once the page has been
    // laid out once — before that nothing knows where anything is — so it
    // waits in memory rather than being lost. A search that has just changed
    // takes it back to the top instead, whatever it was on.
    let wanted: Option<String> = ui.ctx().data(|d| d.get_temp(key(win, "wanted")));
    let retyped: bool = ui.ctx().data(|d| d.get_temp(key(win, "top"))).unwrap_or(false);
    let offset = match retyped {
        true => Some(0.0),
        false => wanted
            .as_ref()
            .and_then(|id| marks.iter().find(|(name, _, _)| name == id))
            .map(|(_, top, _)| *top),
    };
    if offset.is_some() {
        ui.ctx().data_mut(|d| {
            d.remove_temp::<String>(key(win, "wanted"));
            d.remove_temp::<bool>(key(win, "top"));
            if let Some(id) = wanted.filter(|_| !retyped) {
                d.insert_temp(key(win, "picked"), id);
            }
        });
    }

    // The bar stands *beside* the page rather than over it.
    //
    // egui's scroll bars float by default: they allocate no width at all and
    // are painted on top of the right edge of the content, growing wider under
    // the pointer — which is exactly where this page puts the thing each row
    // is edited with, so the bar came up under the hand every time it reached
    // for one. Told not to float, the scroll area keeps the width for itself
    // and lays the content out to the left of it, with the page's own air
    // between the two. Set on this `Ui`, so it is this page's answer and not
    // a change to how anything else in the editor scrolls.
    ui.spacing_mut().scroll.floating = false;
    ui.spacing_mut().scroll.bar_inner_margin = theme.metrics.dialog_padding.right;

    let mut area = egui::ScrollArea::vertical().id_salt(("settings-page", win));
    if let Some(offset) = offset {
        area = area.vertical_scroll_offset(offset);
    }

    let mut next: Marks = Vec::new();
    let viewport = area.show_viewport(ui, |ui, viewport| {
        // The area has already kept the bar's width to itself, so what is
        // available here is the page and nothing else.
        ui.set_min_width(ui.available_width());
        let top = ui.cursor().top();
        // Whether anything has been laid out yet: the first heading on the
        // page starts at the panel's own padding, the same distance from the
        // top as it is from the left, and every gap after that is the space
        // *under* the section before it.
        let mut first = true;
        // Nothing at all matched: say so where the rows would have been,
        // rather than leaving a blank page that reads like a window that has
        // not finished loading.
        if FILES.iter().all(|file| shown(file, search, syntax, values.get(file.group)).is_empty()) {
            crate::ui::words::label(ui, 
                RichText::new(format!("No settings match \u{201c}{search}\u{201d}"))
                    .size(state.ui_font_size())
                    .color(theme.text_dim),
            );
        }
        for file in FILES {
            // Only the sections a search left, and only the rows under them it
            // left — which is the whole of what the search does to the page.
            for (nth, (index, rows)) in
                shown(file, search, syntax, values.get(file.group)).into_iter().enumerate()
            {
                let (at, heading) = file.sections[index];
                let id = section_id(file, at);
                let y = ui.cursor().top() - top;
                // Off screen, and known from the last frame to be: leave the
                // gap it took and lay out none of it. This is what keeps a
                // page of a hundred and sixty rows costing the dozen that are
                // being read.
                let was = marks
                    .iter()
                    .find(|(mark, _, _)| *mark == id)
                    .map(|(_, _, height)| *height)
                    .filter(|height| *height > 0.0);
                if let Some(height) = was
                    && (y > viewport.bottom() || y + height < viewport.top())
                {
                    next.push((id, y, height));
                    ui.add_space(height);
                    continue;
                }
                next.push((id, y, 0.0));
                let size = state.ui_font_size();
                // The file this section is in, said once where the file
                // starts: a title, what it is for, and a rule under the pair.
                // Every heading used to carry the file's name under it, which
                // was the same four words fifteen times over — the list down
                // the left already says which file you are in. Where the file
                // starts is the first section a search left it, not the first
                // it has.
                if nth == 0 {
                    if !first {
                        ui.add_space(size * 2.0);
                    }
                    crate::ui::words::label(ui, file_heading(state, file, size * 1.6));
                    ui.add_space(size * 0.5);
                    rule(state, ui);
                } else {
                    // Between two sections, a hairline: what tells a run of
                    // rows from the run under it without a second colour or a
                    // box around either.
                    ui.add_space(size * 1.6);
                    rule(state, ui);
                }
                first = false;
                ui.add_space(size * 1.2);
                crate::ui::words::label(ui, 
                    RichText::new(heading).strong().size(size * 1.25).color(theme.text),
                );
                ui.add_space(size * 0.8);
                for (name, doc) in rows {
                    actions.extend(row(state, ui, file, (name, doc), syntax, values.get(file.group)));
                }
            }
            // A section's height is where the next one starts, and the last
            // one's is where the file ends.
            let end = ui.cursor().top() - top;
            close_heights(&mut next, end);
        }
        viewport
    }).inner;
    // Which heading the list points at: the one picked there while the page
    // rests on it, and otherwise the one being read.
    let picked: Option<String> = ui.ctx().data(|d| d.get_temp(key(win, "picked")));
    let picked = picked.filter(|id| rests_on(&next, id, viewport.top(), viewport.height()));
    let showing = picked.clone().or_else(|| reading(&next, viewport.top(), viewport.height()).map(str::to_owned));
    ui.ctx().data_mut(|d| {
        if picked.is_none() {
            d.remove_temp::<String>(key(win, "picked"));
        }
        d.insert_temp::<(LaidOutFor, Marks)>(key(win, "marks"), ((search.to_string(), syntax.map(str::to_string)), next));
    });
    if let Some(showing) = showing
        && ui.ctx().data(|d| d.get_temp::<String>(key(win, "showing"))).as_ref() != Some(&showing)
    {
        ui.ctx().data_mut(|d| d.insert_temp(key(win, "showing"), showing));
        // The list was drawn before the page, pointing at the last one.
        ui.ctx().request_repaint();
    }
    actions
}

/// The hairline between one section and the next, in the colour every other
/// rule in the editor is drawn in — `ui.separator()` would be egui's own idea
/// of both the colour and the space around it.
fn rule(state: &AppState, ui: &mut egui::Ui) {
    let metrics = &state.theme().metrics;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), metrics.border.max(1.0)),
        egui::Sense::hover(),
    );
    ui.painter().rect_filled(rect, 0.0, state.theme().border);
}

/// Fill in every height that is still zero, from where the section after it
/// starts — and the last one from where the file ends.
fn close_heights(marks: &mut Marks, end: f32) {
    for index in 0..marks.len() {
        if marks[index].2 > 0.0 {
            continue;
        }
        let next = marks.get(index + 1).map(|(_, y, _)| *y).unwrap_or(end);
        marks[index].2 = (next - marks[index].1).max(0.0);
    }
}

/// One setting: its name, what it is now, and the line saying what it does.
fn row(
    state: &AppState,
    ui: &mut egui::Ui,
    file: &File,
    (name, doc): (&str, &str),
    syntax: Option<&str>,
    values: &Value,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let Some(value) = values.get(name) else {
        return actions;
    };
    let group = file.group;
    let kind = kind(group, name, value);
    if matches!(kind, Kind::Skip) {
        return actions;
    }
    let default = defaults(state, group).get(name);
    // The two that cannot be previewed are shown as what Save will make them,
    // not as what the editor is doing — otherwise the checkbox would spring
    // back the moment it was clicked.
    let pending = state
        .win()
        .settings
        .as_ref()
        .and_then(|page| page.pending.get(name))
        .cloned();
    let shown = pending.clone().unwrap_or_else(|| value.clone());
    let say = |value: Option<&Value>| match syntax {
        Some(syntax) => Some(Action::SetSettingIn { syntax: syntax.to_string(), name: name.to_string(), value: value.cloned() }),
        None => value.or(default).map(|value| Action::SetSetting { group, name: name.to_string(), value: value.clone() }),
    };

    let size = state.ui_font_size();
    ui.push_id(("row", file.name, name, syntax), |ui| {
        field_look(state, ui);
        ui.horizontal(|ui| {
            // Read as a caption, then spelled as the file spells it. Both,
            // because they answer different questions: "Word Wrap" is what
            // the setting is, and `word_wrap` is what to search the file for
            // when you go to edit it by hand — and this page and that file are
            // the same four files.
            crate::ui::words::label(ui, RichText::new(title_case(name)).size(size).color(theme.text).strong());
            crate::ui::words::label(ui, RichText::new(name).size(size * 0.9).color(theme.text_dim));
            if let Some(syntax) = syntax.filter(|syntax| state.settings().said_in(syntax, name).is_some()) {
                crate::ui::words::label(ui, RichText::new(format!("set for {syntax}")).size(size * 0.9).color(theme.accent));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Back to what the editor ships with. On every row, whatever
                // the row says: a mark that appears only on the settings that
                // have been moved is a column that is empty on a fresh install
                // and looks like a mark that belongs to something else. It is
                // live only where there is something to undo, and says which
                // of the two it is.
                let moved = match syntax {
                    Some(syntax) => state.settings().is_moved_in(syntax, name),
                    None => default.is_some_and(|d| *d != shown),
                };
                let restore = ui
                    .add_enabled(
                        moved,
                        egui::Button::new(super::ink::atom(
                            super::icon::RESET,
                            egui::FontId::proportional(metrics.icon_size),
                            match moved {
                                true => theme.text,
                                false => theme.text_dim.gamma_multiply(0.5),
                            },
                        ))
                        .frame(false),
                    );
                super::tooltip::on(state, &restore, if moved { "Reset to default" } else { "Already the default" });
                if restore.clicked() {
                    actions.extend(say(None));
                }
                if let Some(value) = widget(state, ui, group, &kind, name, &shown) {
                    actions.extend(say(Some(&value)));
                }
            });
        });
        // The line that says what it does, at the size of everything else: it
        // is the half of the row that is worth reading, and it was being drawn
        // at egui's `small`, which is under three quarters of a chrome already
        // eleven points tall.
        // With room between the lines: this is the only prose in the window
        // that runs to two and three lines, and set solid it reads as a block
        // rather than as sentences. Half a line again, which is what a
        // paragraph of text is set at anywhere it is meant to be read.
        crate::ui::words::label(ui, 
            RichText::new(doc)
                .size(size * 0.95)
                .line_height(Some(size * 1.5))
                .color(theme.text_dim),
        );
        if pending.is_some() {
            crate::ui::words::label(ui, 
                RichText::new("Takes effect on Save, which restarts the editor")
                    .size(size * 0.95)
                    .line_height(Some(size * 1.5))
                    .color(theme.warning),
            );
        }
        ui.add_space(size * 0.9);
    });
    actions
}

/// A field name as a caption: `trim_trailing_whitespace_on_save` reads
/// "Trim Trailing Whitespace on Save".
///
/// Worked out rather than written down, because a table of a hundred and sixty
/// captions is a hundred and sixty more things to keep in step with the files
/// — and the rule is short: words split on the underscore, each one capitalised
/// except the little ones that are never capitalised in the middle of a title,
/// with the handful of names that are not words spelled the way they are said.
fn title_case(name: &str) -> String {
    // Never capitalised unless they start the title: articles, conjunctions
    // and the short prepositions.
    const SMALL: &[&str] = &["a", "an", "and", "at", "by", "for", "in", "of", "on", "the", "to"];
    // And the ones that are not words at all.
    const SPELLED: &[(&str, &str)] = &[
        ("ui", "UI"),
        ("lsp", "LSP"),
        ("ms", "(ms)"),
        ("api", "API"),
        ("eof", "EOF"),
        ("jsdoc", "JSDoc"),
        ("typescript", "TypeScript"),
        ("bg", "Background"),
    ];
    let mut out = String::with_capacity(name.len() + 4);
    for (index, word) in name.split('_').enumerate() {
        if index > 0 {
            out.push(' ');
        }
        if let Some((_, spelled)) = SPELLED.iter().find(|(from, _)| *from == word) {
            out.push_str(spelled);
            continue;
        }
        if index > 0 && SMALL.contains(&word) {
            out.push_str(word);
            continue;
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

/// The widget for one value, and what it now says when it was moved.
fn widget(
    state: &AppState,
    ui: &mut egui::Ui,
    group: Group,
    kind: &Kind,
    name: &str,
    value: &Value,
) -> Option<Value> {
    match kind {
        Kind::Bool => {
            let mut on = value.as_bool().unwrap_or(false);
            ui.checkbox(&mut on, "")
                .changed()
                .then_some(Value::Bool(on))
        }
        Kind::Int => {
            let mut number = value.as_f64().unwrap_or(0.0);
            let (min, max) = range(group, name).unwrap_or((0.0, u32::MAX as f64));
            let response = crate::ui::caret::ringed(ui, |ui| {
                ui.add(egui::DragValue::new(&mut number).speed(1.0).range(min..=max).max_decimals(0))
            });
            response
                .changed()
                .then(|| Value::from(number.round() as i64))
        }
        Kind::Float => {
            let mut number = value.as_f64().unwrap_or(0.0);
            let (min, max) = range(group, name).unwrap_or((0.0, 4000.0));
            // A step that suits the size of the thing: a scale of 0.85 and a
            // width of 800 are both numbers, and one speed for both would make
            // one of them impossible to land on.
            let speed = match number.abs() < 5.0 {
                true => 0.01,
                false => 0.25,
            };
            crate::ui::caret::ringed(ui, |ui| ui.add(egui::DragValue::new(&mut number).speed(speed).range(min..=max)))
                .changed()
                .then(|| Value::from(number))
        }
        Kind::Text => {
            let mut text = value.as_str().unwrap_or_default().to_string();
            crate::ui::caret::text_edit(
                state,
                ui,
                egui::TextEdit::singleline(&mut text).desired_width(state.ui_font_size() * WORDS).align(egui::Align2::LEFT_CENTER),
            )
                .changed()
                .then_some(Value::String(text))
        }
        Kind::TextOnBlur => {
            // The one setting whose every keystroke would cost a font atlas.
            let live = value.as_str().unwrap_or_default().to_string();
            let id = ui.scope_id().with("blur");
            when_left(state, ui, id, live, |text| egui::TextEdit::singleline(text)).map(Value::String)
        }
        Kind::Choice(options) => {
            let now = match value {
                Value::String(text) => text.as_str(),
                // `null` is the empty choice: "whatever the session runs".
                _ => "",
            };
            let caption = options
                .iter()
                .find(|(value, _)| *value == now)
                .map(|(_, caption)| *caption)
                .unwrap_or(now);
            let mut picked = None;
            egui::ComboBox::from_id_salt(ui.scope_id().with("choice"))
                .selected_text(caption)
                .show_ui(ui, |ui| {
                    for (value, caption) in *options {
                        if ui.selectable_label(*value == now, *caption).clicked() {
                            picked = Some(match value.is_empty() {
                                true => Value::Null,
                                false => Value::String((*value).to_string()),
                            });
                        }
                    }
                });
            picked
        }
        Kind::Edges => {
            let mut edges: Vec<f64> = value
                .as_array()
                .map(|items| items.iter().map(|v| v.as_f64().unwrap_or(0.0)).collect())
                .unwrap_or_else(|| vec![0.0; 4]);
            let mut changed = false;
            let (min, max) = range(group, name).unwrap_or((0.0, 4000.0));
            // The order `theme.json` writes them in, which is the order CSS
            // writes them in, labelled so nobody has to remember which is
            // which. Backwards, each number before its letter: the row fills
            // from its right end.
            for (index, side) in ["T", "R", "B", "L"].iter().enumerate().rev() {
                changed |= crate::ui::caret::ringed(ui, |ui| ui.add(egui::DragValue::new(&mut edges[index])
                            .speed(0.25)
                            .range(min..=max)))
                    .changed();
                crate::ui::words::label(ui, 
                    RichText::new(*side)
                        .size(state.ui_font_size() * 0.9)
                        .color(state.theme().text_dim),
                );
            }
            changed.then(|| Value::from(edges))
        }
        Kind::MaybeFloat => {
            let mut set = value.is_number();
            let mut number = value.as_f64().unwrap_or(0.0);
            let mut changed = false;
            let (min, max) = range(group, name).unwrap_or((0.0, 4000.0));
            if set {
                changed |= crate::ui::caret::ringed(ui, |ui| ui.add(egui::DragValue::new(&mut number).speed(1.0).range(min..=max))).changed();
            }
            let on = ui.checkbox(&mut set, "");
            super::tooltip::on(state, &on, "Off, no value is set");
            if on.changed() {
                return Some(match set {
                    true => Value::from(number.max(1.0)),
                    false => Value::Null,
                });
            }
            changed.then(|| Value::from(number))
        }
        Kind::Color => color(state, ui, value),
        Kind::Lines => lines(state, ui, value, false),
        Kind::Numbers => lines(state, ui, value, true),
        Kind::Servers => servers(state, ui),
        Kind::Skip => None,
    }
}

/// The servers of each language somebody chose them for, and of the open files:
/// a box a language, whose list says which are used.
fn servers(state: &AppState, ui: &mut egui::Ui) -> Option<Value> {
    use crate::syntax::Language;
    use crate::workers::lsp::{choices, picked, Pick};
    let config = &state.lsp_settings;
    let said = config.chosen.keys().map(|name| Language::called(name));
    let open = state.docs.values().map(|doc| doc.spoken()).filter(|language| state.servers.serves(*language));
    let languages: BTreeMap<&str, Language> = said.chain(open).map(|language| (language.name(), language)).collect();
    if languages.is_empty() {
        crate::ui::words::label(ui, RichText::new("Open a file to choose the servers of its language").color(state.theme().text_dim));
    }
    let mut now = None;
    // Against the right edge, where every other answer is.
    ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
        for language in languages.into_values() {
            let names = config.chosen_for(language);
            let caption = match names {
                None => format!("{}: Automatic", language.name()),
                Some(names) if names.is_empty() => format!("{}: None", language.name()),
                Some(names) => format!("{}: {}", language.name(), names.join(", ")),
            };
            egui::ComboBox::from_id_salt(ui.scope_id().with(language.lsp_id())).width(state.ui_font_size() * WORDS).truncate().selected_text(caption).show_ui(ui, |ui| {
                let mut offer = |ui: &mut egui::Ui, is_used: bool, caption: &str, pick: Pick| {
                    if ui.selectable_label(is_used, caption).clicked() {
                        now = serde_json::to_value(picked(config, language, &pick)).ok();
                    }
                };
                offer(ui, names.is_none(), "Automatic", Pick::Automatic);
                offer(ui, names.is_some_and(Vec::is_empty), "None", Pick::Nothing);
                for choice in choices(config, language) {
                    offer(ui, choice.picked, &choice.name, Pick::Server(choice.name.clone()));
                }
            });
        }
    });
    now
}

/// A field whose text is held in egui's memory while it is typed in, and handed
/// over when it is left: by a click, by Enter where it is one line, by Escape.
fn when_left(
    state: &AppState,
    ui: &mut egui::Ui,
    id: Id,
    live: String,
    field: impl for<'t> FnOnce(&'t mut String) -> egui::TextEdit<'t>,
) -> Option<String> {
    let mut text = ui.ctx().data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| live.clone());
    crate::ui::caret::text_edit(state, ui, field(&mut text).id(id).desired_width(state.ui_font_size() * WORDS).align(egui::Align2::LEFT_CENTER));
    // Asked of the memory: a window that lost the keyboard has not left its field.
    if ui.ctx().memory(|mem| mem.has_focus(id)) {
        ui.ctx().data_mut(|d| d.insert_temp(id, text));
        return None;
    }
    ui.ctx().data_mut(|d| d.remove_temp::<String>(id))?;
    (text != live).then_some(text)
}

/// A list of strings, or of whole numbers, one to a line, handed over when the
/// box is left. A line that is not a number is dropped from a list of them.
///
/// On blur rather than per keystroke for the reason the font's field is: the
/// half-typed state of a list is a list — an entry deleted down to nothing is
/// an empty entry, and applying that would put an empty argument in front of
/// git. So it is held in egui's memory while it is being typed in, and what
/// comes out of it drops the blank lines.
fn lines(state: &AppState, ui: &mut egui::Ui, value: &Value, numbers: bool) -> Option<Value> {
    let id = ui.scope_id().with("lines");
    let live: Vec<String> = value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| match item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    // As tall as it has to be, up to a handful of rows: a list of twenty
    // ignored rules is not worth twenty rows of page.
    let rows = live.len().clamp(1, 6);
    let text = when_left(state, ui, id, live.join("\n"), |text| egui::TextEdit::multiline(text).desired_rows(rows))?;
    let now: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    if numbers {
        let now: Vec<u64> = now.iter().filter_map(|line| line.parse().ok()).collect();
        let was: Vec<u64> = live.iter().filter_map(|line| line.parse().ok()).collect();
        return (now != was).then(|| Value::from(now));
    }
    (now != live).then(|| Value::from(now))
}

/// A colour: the swatch, and the editor's own wheel under it.
///
/// The same wheel that hangs under a colour in a document — one picker in the
/// editor, not two — opened from the swatch and closed by clicking away from
/// it. What it hands back is written straight into the interface, so the
/// window around it changes colour while the hand is still on the square.
fn color(state: &AppState, ui: &mut egui::Ui, value: &Value) -> Option<Value> {
    let rgba = value
        .as_str()
        .and_then(crate::user::colors::parse)
        .unwrap_or(egui::Color32::BLACK)
        .to_srgba_unmultiplied();
    let metrics = &state.theme().metrics;
    let (rect, response) = ui.allocate_exact_size(ui.spacing().interact_size, egui::Sense::click());
    let color = egui::Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3]);
    let rounding = metrics.rounding(metrics.row_rounding);
    ui.painter().rect_filled(rect, rounding, color);
    ui.painter().rect_stroke(
        rect,
        rounding,
        ui.style().interact(&response).bg_stroke,
        egui::StrokeKind::Inside,
    );
    let mut picked = None;
    egui::Popup::from_toggle_button_response(&response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let width = metrics.picker_width;
            ui.set_max_width(width);
            picked = super::color::wheel(state, ui, ui.scope_id().with("wheel"), width, rgba);
        });
    picked.map(|rgba| {
        Value::String(crate::user::colors::to_hex(
            egui::Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3]),
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The files' answers as the page is handed them, the scheme's last.
    fn live(values: &[Value; 11]) -> Live<'_> {
        Live { files: std::array::from_fn(|at| Arc::new(values[at].clone())), scheme: &values[10] }
    }

    /// What a click away or Enter hands over is what was typed.
    #[test]
    fn a_field_left_hands_over_what_was_typed() {
        use egui::{Event, Key, Modifiers};
        let state = AppState::default();
        let id = Id::unique("a field");
        for enter in [false, true] {
            let ctx = egui::Context::default();
            let mut handed = Vec::new();
            for frame in 0..5 {
                let events = match frame {
                    2 => vec![Event::Text("b".into())],
                    3 if enter => vec![Event::Key {
                        key: Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }],
                    _ => Vec::new(),
                };
                let raw = egui::RawInput { events, ..Default::default() };
                crate::testing::frame(&ctx, raw, |ui| {
                    if frame == 0 {
                        ui.memory_mut(|mem| mem.request_focus(id));
                    }
                    if frame == 3 && !enter {
                        ui.memory_mut(|mem| mem.surrender_focus(id));
                    }
                    handed.extend(when_left(&state, ui, id, "a".into(), |text| egui::TextEdit::singleline(text)));
                });
            }
            assert_eq!(handed, ["ab"], "{enter}");
        }
    }

    /// What a search leaves: the row that is named, however it is spelled on
    /// the way past, the whole of a section whose heading is named, and
    /// nothing at all for a word no file has — which is the case the page has
    /// a sentence for rather than a blank.
    #[test]
    fn a_search_leaves_what_it_names() {
        let of = |group| built_in_defaults(group).clone();
        let values = [
            of(Group::Settings),
            of(Group::Theme),
            of(Group::Lsp),
            of(Group::LanguageTool),
            of(Group::Git),
            of(Group::Find),
            of(Group::Format),
            of(Group::External),
            of(Group::Colors(Shade::Dark)),
            of(Group::Colors(Shade::Light)),
            of(Group::ColorScheme),
        ];
        let said = live(&values);
        let all = |needle: &str| -> Vec<&'static str> {
            FILES
                .iter()
                .flat_map(|file| shown(file, needle, None, said.get(file.group)))
                .flat_map(|(_, rows)| rows)
                .map(|(name, _)| *name)
                .collect()
        };
        // Everything, when nothing is asked for.
        assert!(all("").len() > 100);
        // Spelled out, spelled short, and spelled with a letter missed: the
        // palette's own scorer answers for the name, so all three find it.
        for needle in ["wrap", "wordwrap", "wrdwrp"] {
            assert!(all(needle).contains(&"word_wrap"), "{needle} lost word_wrap");
        }
        // A word that is only in the line saying what it does, which is
        // matched as a word and not as a shape.
        assert!(all("blink").contains(&"caret_blink_ms"));
        // Two words, in neither the order nor the place they are written:
        // "long" is in the description and "wrap" in the name.
        assert!(all("wrap long").contains(&"word_wrap"));
        // A heading keeps what is under it: asking for the minimap gets its
        // settings, including the ones that do not spell it.
        assert!(all("minimap").len() > 1);
        // And a word nothing is called.
        assert!(all("xyzzy").is_empty());
    }

    /// With a syntax picked the page has what a syntax may say, what is set
    /// there is for its files only, and Cancel takes it back.
    #[test]
    fn a_syntax_has_the_rows_it_may_answer() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let rows = |state: &AppState, syntax: Option<&str>| -> Vec<&'static str> {
            let ctx = egui::Context::default();
            let said = Live::of(state, &ctx, syntax);
            FILES.iter().flat_map(|file| shown(file, "", syntax, said.get(file.group))).flat_map(|(_, rows)| rows).map(|(name, _)| *name).collect()
        };
        let (mut of_go, mut may) = (rows(&state, Some("Go")), SAID_BY_SYNTAX.to_vec());
        of_go.sort_unstable();
        may.sort_unstable();
        assert_eq!(of_go, may);
        assert!(rows(&state, None).contains(&"zoom"));
        assert!(syntaxes_offered(&state).contains("Markdown"), "it has answers");

        state.apply(Action::OpenSettings, &w);
        let headers = |state: &AppState| state.settings_for(Some("Markdown")).sticky_headers;
        for (syntax, name, value) in [("Go", "tab_width", 8.into()), ("Markdown", "sticky_headers", true.into())] {
            state.apply(Action::SetSettingIn { syntax: syntax.into(), name: name.into(), value: Some(value) }, &w);
        }
        assert_eq!((state.settings_for(Some("Go")).tab_width, state.settings().tab_width), (8, 4));
        assert!(headers(&state));
        state.apply(Action::CloseSettings { keep: false }, &w);
        assert_eq!(state.settings_for(Some("Go")).tab_width, 4);
        assert!(!headers(&state));
        assert_eq!(*state.settings(), Default::default());
    }

    /// Every file of ours that holds *answers* is on the page, and the ones
    /// that are not are named as what they are instead. The match has no
    /// wildcard, so a file of ours added tomorrow does not compile until
    /// somebody has said which of the two it is — a setting that is not on
    /// this page is a setting nobody can find.
    #[test]
    fn every_file_of_answers_is_on_the_page() {
        use crate::user::UserFile;
        for kind in [
            UserFile::Settings,
            UserFile::Theme,
            UserFile::Colors(Shade::Dark),
            UserFile::Colors(Shade::Light),
            UserFile::ColorScheme,
            UserFile::Syntaxes,
            UserFile::Keymap,
            UserFile::Menus,
            UserFile::LanguageTool,
            UserFile::Lsp,
            UserFile::Git,
            UserFile::Find,
            UserFile::Format,
            UserFile::External,
            UserFile::Folders,
        ] {
            let names: &[&str] = match kind {
                UserFile::Settings => &["settings.json", "editor.json"],
                UserFile::Theme => &["theme.json"],
                UserFile::Colors(Shade::Dark) => &["colors.json"],
                UserFile::Colors(Shade::Light) => &["colors-light.json"],
                UserFile::Lsp => &["lsp.json"],
                UserFile::LanguageTool => &["language-tool.json"],
                UserFile::Git => &["git.json"],
                UserFile::Find => &["find.json"],
                UserFile::Format => &["format.json"],
                UserFile::External => &["external.json"],
                // Its `globals`; its rules are scope selectors, which answer
                // for themselves and are written by the scope picker.
                UserFile::ColorScheme => &["<scheme>.sublime-color-scheme"],
                // Not answers. A chord is a grammar and a menu is a tree,
                // both of them written in a file and opened by name; and the
                // folders on offer are where you have been, not a preference
                // about anything. Nor is a definition of a language.
                UserFile::Keymap | UserFile::Menus | UserFile::Folders | UserFile::Syntaxes => &[],
            };
            for name in names {
                assert!(
                    FILES.iter().any(|file| file.name == *name),
                    "`{name}` is one of ours and is not on the settings page"
                );
            }
        }
    }

    /// Every setting in every one of these files is either drawn or
    /// deliberately left out — and the ones left out are named here, so a
    /// preference added tomorrow cannot go missing from the page by accident.
    #[test]
    fn every_setting_is_on_the_page_or_named_as_not() {
        let values = [
            serde_json::to_value(crate::user::settings::Settings::default()).unwrap(),
            serde_json::to_value(crate::user::theme::Metrics::default()).unwrap(),
            serde_json::to_value(crate::user::lsp::Lsp::default()).unwrap(),
            serde_json::to_value(crate::user::language_tool::LanguageTool::default()).unwrap(),
            serde_json::to_value(crate::user::git::Git::default()).unwrap(),
            serde_json::to_value(crate::user::find::Find::default()).unwrap(),
            serde_json::to_value(crate::user::format::Format::default()).unwrap(),
            serde_json::to_value(crate::user::external::External::default()).unwrap(),
            serde_json::to_value(Colors::built_in(Shade::Dark)).unwrap(),
            serde_json::to_value(Colors::built_in(Shade::Light)).unwrap(),
            crate::user::color_scheme::ColorScheme::default().globals_written().clone(),
        ];
        let said = live(&values);
        let mut skipped = Vec::new();
        for file in FILES {
            let values = said.get(file.group);
            for (name, _) in file.docs {
                let value = values.get(name).unwrap_or_else(|| {
                    panic!("`{name}` is documented in {} but is not a field", file.name)
                });
                if matches!(kind(file.group, name, value), Kind::Skip) {
                    skipped.push(*name);
                }
            }
        }
        assert_eq!(
            skipped,
            vec![
                "tools",
                "by_syntax",
                "syntax_by_extension",
                "complete_triggers",
                "servers",
                "formatters"
            ]
        );
    }

    #[test]
    fn answers_are_written_out_again_only_when_they_change() {
        let ctx = egui::Context::default();
        let mut state = AppState::default();
        let first = Live::of(&state, &ctx, None);
        let was: Vec<_> = first.files.to_vec();
        let same = Live::of(&state, &ctx, None);
        assert!(was.iter().zip(&same.files).all(|(a, b)| Arc::ptr_eq(a, b)));

        state.settings.word_wrap = !state.settings.word_wrap;
        let after = Live::of(&state, &ctx, None);
        assert_eq!(after.get(Group::Settings)["word_wrap"], Value::Bool(state.settings.word_wrap));
        assert_eq!(*after.get(Group::Settings), serde_json::to_value(state.settings()).unwrap());
        assert!(was.iter().zip(&after.files).skip(1).all(|(a, b)| Arc::ptr_eq(a, b)), "and the others are as they were");
    }

    /// The middle button says what pressing it would do, as in every window; a
    /// Mac draws its own.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_maximized_window_offers_to_restore() {
        let state = AppState::default();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let drawn = |maximized: bool| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.viewports.entry(egui::ViewportId::ROOT).or_default().maximized = Some(maximized);
            let out = crate::testing::frame(&ctx, raw, |ui| {
                super::ui(&state, ui);
            });
            let texts = out.shapes.into_iter().filter_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            });
            texts.collect()
        };
        for (maximized, wears, not) in [
            (false, crate::ui::icon::MAXIMIZE, crate::ui::icon::RESTORE),
            (true, crate::ui::icon::RESTORE, crate::ui::icon::MAXIMIZE),
        ] {
            let texts = drawn(maximized);
            assert!(texts.iter().any(|t| t == wears), "maximized {maximized}: {texts:?}");
            assert!(!texts.iter().any(|t| t == not), "maximized {maximized}: {texts:?}");
        }
    }

    /// Scrolling through the page points at every heading in turn, the ones
    /// too near its end to reach the top included, and picking one points at it.
    #[test]
    fn the_list_points_at_every_heading() {
        let marks: Marks = (0..12).map(|n| (n.to_string(), n as f32 * 50.0, 50.0)).collect();
        let height = 220.0;
        let mut seen: Vec<&str> = (0..=380).filter_map(|top| reading(&marks, top as f32, height)).collect();
        seen.dedup();
        assert_eq!(seen, marks.iter().map(|(id, _, _)| id.as_str()).collect::<Vec<_>>());
        // A page that fits is one being read from its top.
        assert_eq!(reading(&marks, 0.0, 900.0), Some("0"));
        assert_eq!(reading(&Marks::new(), 0.0, 900.0), None);
        assert!(rests_on(&marks, "3", 150.0, height));
        assert!(rests_on(&marks, "11", 380.0, height), "as far as the page goes");
        assert!(!rests_on(&marks, "3", 170.0, height));
    }

    /// Whatever its widget, a field has the same air above its text as below.
    #[test]
    fn the_text_of_a_field_is_in_its_middle() {
        let state = AppState::default();
        for scale in [1.0, 1.25, 2.0, 2.2, 2.75] {
            let ctx = egui::Context::default();
            crate::ui::icon::install(&ctx, &Default::default(), &[]);
            state.theme().apply(&ctx, false);
            ctx.set_pixels_per_point(scale);
            crate::testing::frame(&ctx, Default::default(), |_| {});
            let fields: [(&str, Kind, Value); 5] = [
                ("words", Kind::Text, "H".into()),
                ("words on leaving", Kind::TextOnBlur, "H".into()),
                ("one line", Kind::Lines, serde_json::json!(["H"])),
                ("number", Kind::Int, 8.into()),
                ("choice", Kind::Choice(&[("H", "H")]), "H".into()),
            ];
            for (what, kind, value) in &fields {
                let mut field = egui::Rect::NOTHING;
                let out = crate::testing::frame(&ctx, Default::default(), |ui| {
                    field_look(&state, ui);
                    field = ui.horizontal(|ui| widget(&state, ui, Group::Settings, kind, "any", value)).response.rect;
                });
                let ink = out.shapes.iter().find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) => Some(text.galley.mesh_bounds.translate(text.pos.to_vec2())),
                    _ => None,
                });
                let off = (ink.expect("text").center().y - field.center().y) * scale;
                assert!(off.abs() <= 1.05, "{what} at {scale}: {off} pixels off the middle");
            }
        }
    }

    /// A box for each language chosen for or open, inside the page and one under
    /// another.
    #[test]
    fn the_servers_of_each_language_are_a_box() {
        let mut state = AppState::default();
        let config = crate::user::lsp::Lsp { chosen: [("python".to_string(), vec!["ty".to_string(), "ruff".to_string()])].into(), ..Default::default() };
        state.lsp_settings = std::sync::Arc::new(config);
        let doc = state.docs.insert(crate::state::document::Document::new(Some("/a.go".into()), ropey::Rope::from_str("a")));
        state.docs[doc].language = crate::syntax::Language::Go;
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))), ..Default::default() };
        let out = crate::testing::frame(&ctx, raw, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| widget(&state, ui, Group::Lsp, &Kind::Servers, "use", &Value::Null));
            });
        });
        let boxes: Vec<(String, egui::Rect)> = out.shapes.iter().filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text().contains(": ") => Some((text.galley.text().to_string(), text.galley.rect.translate(text.pos.to_vec2()))),
            _ => None,
        }).collect();
        let captions: Vec<&str> = boxes.iter().map(|(caption, _)| caption.as_str()).collect();
        assert_eq!(captions, ["Go: Automatic", "Python: ty, ruff"]);
        assert!(boxes[0].1.bottom() <= boxes[1].1.top(), "{boxes:?}");
        assert!(boxes.iter().all(|(_, rect)| rect.left() > 450.0 && rect.right() < 900.0), "{boxes:?}");
    }

    /// The cross in the search box empties it and leaves the keyboard there.
    #[test]
    fn the_cross_clears_the_search() {
        let state = AppState::default();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let win = state.win().id.0;
        let frame = |events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))),
                events,
                ..Default::default()
            };
            crate::testing::frame(&ctx, raw, |ui| {
                super::ui(&state, ui);
            })
        };
        frame(Vec::new());
        assert!(ctx.read_response(key(win, "clear")).is_none(), "nothing to clear");
        search_for(&ctx, win, "wrap".into());
        frame(Vec::new());
        let out = frame(Vec::new());
        let cross = ctx.read_response(key(win, "clear")).expect("a cross").rect;
        let field = ctx.read_response(key(win, "search")).expect("the box").rect;
        assert!(field.contains_rect(cross), "{cross:?} is inside {field:?}");
        let typed = out.shapes.iter().find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == "wrap" => Some(text.galley.rect.translate(text.pos.to_vec2())),
            _ => None,
        });
        let off = typed.expect("what was typed").center().y - field.center().y;
        assert!(off.abs() <= 1.0, "the text is {off} points off the middle of the box");
        let pos = cross.center();
        for pressed in [true, false] {
            frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() },
            ]);
        }
        assert_eq!(needle(&ctx, win), "");
        assert!(ctx.memory(|mem| mem.has_focus(key(win, "search"))));
    }

    /// Moving down the page brings the heading it is on into the list's view.
    #[test]
    fn the_list_follows_the_page() {
        let state = AppState::default();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let win = state.win().id.0;
        let size = egui::vec2(900.0, 500.0);
        let frame = |time: f64, scroll: f32| {
            let mut events = vec![egui::Event::PointerMoved(egui::pos2(700.0, 250.0))];
            if scroll != 0.0 {
                events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, scroll),
                    source: egui::MouseWheelSource::Wheel,
                    phase: egui::TouchPhase::Move,
                    modifiers: Default::default(),
                });
            }
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                time: Some(time),
                events,
                ..Default::default()
            };
            crate::testing::frame(&ctx, raw, |ui| {
                super::ui(&state, ui);
            })
        };
        for step in 0..4 {
            frame(step as f64 * 0.1, 0.0);
        }
        frame(0.5, -1_000_000.0);
        let mut out = frame(0.6, 0.0);
        for step in 7..40 {
            out = frame(step as f64 * 0.1, 0.0);
        }
        let last = FILES.iter().flat_map(|file| shown(file, "", None, Live::of(&state, &ctx, None).get(file.group)).into_iter().map(move |(index, _)| (file, index))).last();
        let (file, index) = last.expect("a page with sections");
        let (field, heading) = file.sections[index];
        assert_eq!(ctx.data(|d| d.get_temp::<String>(key(win, "showing"))), Some(section_id(file, field)));
        let list = list_width(&state, &ctx, win);
        let seen = out.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Text(text) => {
                text.galley.text() == heading && text.pos.x < list && clipped.clip_rect.contains(text.pos)
            }
            _ => false,
        });
        assert!(seen, "`{heading}` is not in the list's view");
    }

    /// A field name reads as a caption, and is still the name in the file.
    #[test]
    fn a_field_name_reads_as_a_caption() {
        assert_eq!(title_case("word_wrap"), "Word Wrap");
        assert_eq!(
            title_case("trim_trailing_whitespace_on_save"),
            "Trim Trailing Whitespace on Save"
        );
        assert_eq!(title_case("ui_font_size"), "UI Font Size");
        assert_eq!(title_case("caret_blink_ms"), "Caret Blink (ms)");
        assert_eq!(title_case("bg"), "Background");
        // Nothing is dropped and nothing is empty: every name in the four
        // files comes out as something to read.
        for file in FILES {
            for (name, _) in file.docs {
                let caption = title_case(name);
                assert!(!caption.is_empty(), "`{name}` reads as nothing");
                assert!(
                    caption.starts_with(|c: char| c.is_uppercase()),
                    "`{name}` reads as `{caption}`"
                );
            }
        }
    }

    /// What any window answers this one does too; what is about a document it
    /// leaves alone.
    #[test]
    fn the_window_answers_the_chords_of_a_window() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        state.apply(Action::OpenSettings, &w);
        let ctx = egui::Context::default();
        let modifiers = egui::Modifiers { ctrl: cfg!(not(target_os = "macos")), mac_cmd: cfg!(target_os = "macos"), command: true, ..Default::default() };
        let struck = |struck: egui::Key| {
            let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
            let raw = egui::RawInput { events: vec![egui::Event::ModifiersChanged(modifiers), key(struck)], ..Default::default() };
            let mut actions = Vec::new();
            let _ = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(&state, ui));
            actions
        };
        assert!(struck(egui::Key::Q).iter().any(|action| matches!(action, Action::Quit)));
        assert!(!struck(egui::Key::N).iter().any(|action| matches!(action, Action::NewFile)));
    }

    /// A number's limits here are the limits the editor enforces. The page
    /// offering a value that is clamped away the moment it is applied is a
    /// drag that snaps back under the hand.
    #[test]
    fn the_ranges_are_the_editors() {
        for (group, name, wanted) in [
            (Group::Settings, "font_size", (6.0, 48.0)),
            (Group::Settings, "tab_width", (1.0, 16.0)),
            (Group::Settings, "font_weight", (*crate::user::settings::FONT_WEIGHT.start() as f64, *crate::user::settings::FONT_WEIGHT.end() as f64)),
            // Nothing is an answer of its own, below the least of the others.
            (Group::Settings, "caret_blink_ms", (0.0, 10_000.0)),
            (Group::Theme, "tab_padding", (0.0, 80.0)),
            (Group::Theme, "note_font_scale", (f64::from(0.4_f32), 1.0)),
            (Group::Format, "timeout_ms", (100.0, 120_000.0)),
            (Group::LanguageTool, "timeout_ms", (500.0, 120_000.0)),
            (Group::Find, "context_lines", (0.0, crate::user::find::MAX_CONTEXT as f64)),
            (Group::ColorScheme, "line_diff_width", (1.0, 8.0)),
        ] {
            assert_eq!(range(group, name), Some(wanted), "{name}");
        }
        // Whatever the rows can be dragged to stays.
        for group in [Group::Settings, Group::Theme, Group::Lsp, Group::LanguageTool, Group::Find, Group::Format] {
            let ranges = ranges(group);
            assert!(!ranges.is_empty(), "{group:?}");
            let farthest = |name: &String, max: f64| {
                let default = &built_in_defaults(group)[name];
                let is_float = default.get(0).unwrap_or(default).is_f64();
                let side = if is_float { Value::from(max) } else { Value::from(max as i64) };
                if default.is_array() { Value::from(vec![side; 4]) } else { side }
            };
            let all: serde_json::Map<String, Value> = ranges.iter().map(|(name, (_, max))| (name.clone(), farthest(name, *max))).collect();
            let kept = clamped(group, Value::Object(all)).unwrap();
            for (name, (min, max)) in ranges {
                assert!(min <= max, "{name}");
                let value = &kept[&name];
                assert_eq!(value.get(0).unwrap_or(value).as_f64(), Some(max), "{group:?} {name}");
            }
        }
    }
}
