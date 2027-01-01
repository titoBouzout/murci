//! The palette: a list of named things, fuzzily searched, one of them picked.
//!
//! It started as the command palette and is now the shape *any* "pick one by
//! name" question takes — commands, colour schemes, and whatever comes next.
//! There is no menu bar, so this is the editor's one way of offering a list
//! too long to point at, and growing a second widget that looked almost like
//! it would have been two things to keep in step.
//!
//! What varies between them is only the rows: the query, the pick, the
//! scoring, the keys and the drawing are all the same, and `ui::palette`
//! knows nothing about what a row *is* beyond its caption and the action it
//! resolves to. Adding a new kind of palette is a `Kind`, a way to build its
//! rows, and a way to turn a row into an `Action` — never a new widget.
//!
//! The rows are built once, when it opens, rather than on every frame: the
//! command catalogue is a constant and a folder of colour schemes is a
//! listing, and neither belongs in a frame.
//!
//! It lives in `Window` because a palette is opened over a window, and two
//! windows may each have one up with different half-typed queries in them.

use crate::keymap::Command;
use crate::state::action::Action;
use crate::state::haystack::composed;

/// Which question this palette is asking.
///
/// Not `Copy`: the git kinds carry the operation waiting on the answer and the
/// paths it was asked about, because "type a commit message" is not a question
/// on its own — it is the middle of a commit.
#[derive(Clone, PartialEq, Debug)]
pub enum Kind {
    Command,
    ColorScheme,
    /// The font text is drawn with, of those installed.
    Font,
    /// What the titles of the windows say.
    WindowTitle,
    /// The language servers of a language.
    Servers(crate::syntax::Language),
    /// What to colour *this* file with, and — the other question with the same
    /// list of answers — what to colour every file with its extension with.
    /// Both were a menu hanging off the status bar's syntax button, which meant
    /// three hundred definitions offered as a menu with a filter field of its
    /// own bolted above them: a palette wearing a menu's clothes. So the button
    /// opens the palette, and the pin is a row in the catalogue like everything
    /// else. The extension rides along because the field says which one it is —
    /// "open every .rs as…" is the whole question.
    Syntax,
    SyntaxPin(String),
    Folder,
    /// Go to a line. The one kind with nothing to list: the answer is the
    /// number the user types, so there is no row to pick and the query *is*
    /// the pick. It is still the palette rather than a box of its own, because
    /// "a field over the middle of the window that Escape puts away" is a thing
    /// this editor already has exactly one of.
    Line,
    /// The symbols of the file being read, as the language server names them.
    Symbol,
    /// Where a name is used across the project, as the server answered.
    ///
    /// A list of places is a list to pick from, and a list to pick from is this
    /// widget — never a second one that looks like it. References in particular
    /// is the answer that is routinely dozens of rows across a dozen files,
    /// which is what a fuzzy filter over `path:line` is *for*: a popup holding
    /// them is a document you scroll looking for the file you meant.
    Locations,
    /// Everything the servers complain about, wherever it is.
    Problems,
    /// A git operation waiting on something to be typed: the commit message,
    /// the branch to check out, the URL to clone. The same field as the line
    /// number — what is typed *is* the answer — with the half-finished
    /// operation riding along, so submitting it is the operation running.
    GitText {
        op: crate::git::Op,
        paths: Vec<std::path::PathBuf>,
    },
    /// The same, for the operations answered by picking a branch out of the
    /// repository's own list rather than by typing.
    GitBranch,
    /// A name being typed over the one the caret is on. The same field as the
    /// line number — what is typed *is* the answer — with the place being
    /// renamed riding along, because the answer has to go back to the exact
    /// character the server was asked about and the caret may have moved by
    /// the time it is typed.
    ///
    /// It opens on the name that is there, so the common rename — a word with
    /// a letter changed — is a keystroke and Enter rather than a word typed
    /// out again.
    Rename { view: crate::state::tab::TabId, at: usize },
    /// What can be done about the text here, as the server offered it: a list
    /// to pick from, and therefore this widget.
    Actions,
    /// What the project declares under what is typed, asked of the server of
    /// `view`'s file, and of the others running, as it is typed.
    ProjectSymbol {
        view: crate::state::tab::TabId,
        asked: Vec<SymbolsOf>,
    },
    /// The user's tools, to run on these files.
    Tools { paths: Vec<std::path::PathBuf> },
    /// A file by name, and where in it (`anything::split`). `generation` is the
    /// number the answers for `walked`, the name asked about, come under.
    Anything { generation: u64, walked: String },
    /// An encoding to read this view's file again in, or to save it in.
    Encoding { view: crate::state::tab::TabId, reopen: bool },
}

/// One server's part in a list of what is declared.
#[derive(Clone, Debug, PartialEq)]
pub struct SymbolsOf {
    pub by: crate::workers::lsp::Key,
    /// The query last put to it: one typed meanwhile is asked once that answer
    /// lands.
    pub sent: String,
    pub declared: Vec<crate::workers::lsp::Declared>,
}

impl Kind {
    /// What the empty text field says it wants.
    pub fn hint(&self) -> String {
        match self {
            Kind::Command => "run a command".to_string(),
            Kind::ColorScheme => "pick the colours of the code".to_string(),
            Kind::Font => "pick the font of the text".to_string(),
            Kind::WindowTitle => "what the title of a window says".to_string(),
            Kind::Servers(language) => format!("the language servers of {}", language.name()),
            Kind::Syntax => "colour this file with…".to_string(),
            Kind::SyntaxPin(key) => format!("open every {key} as…"),
            Kind::Folder => "open a folder you have worked in".to_string(),
            Kind::Line => "go to line".to_string(),
            Kind::Symbol => "go to a symbol in this file".to_string(),
            Kind::Locations => "go to one of these".to_string(),
            Kind::Problems => "go to a problem".to_string(),
            // The operation says what it is waiting for, so a field asking for
            // a commit message and one asking for a URL are the same widget
            // with the operation's own words in it.
            Kind::GitText { op, .. } => match op.missing() {
                Some(crate::git::Need::Text(prompt)) => prompt.to_string(),
                // A commit is written in a buffer rather than a field, so it
                // never reaches here; anything else with nothing left to ask
                // is a field that has already been answered.
                _ => "git".to_string(),
            },
            Kind::GitBranch => "pick a branch".to_string(),
            Kind::Rename { .. } => "rename it to…".to_string(),
            Kind::Actions => "what to do here".to_string(),
            Kind::ProjectSymbol { .. } => "go to a symbol in the project".to_string(),
            Kind::Tools { .. } => "run a tool on this".to_string(),
            Kind::Anything { .. } => "a file, then :line, @symbol or #text".to_string(),
            Kind::Encoding { reopen: true, .. } => "read the file again as…".to_string(),
            Kind::Encoding { reopen: false, .. } => "save the file as…".to_string(),
        }
    }

    /// Whether what was typed is the answer rather than a way of narrowing a
    /// list of answers. Enter means something different in the two cases, and
    /// so does an empty list — one is "nothing by that name", the other is a
    /// field waiting to be filled in.
    pub fn takes_the_query(&self) -> bool {
        matches!(self, Kind::Line | Kind::GitText { .. } | Kind::Rename { .. })
    }

    /// What Enter does with the query, for the kinds where the query is the
    /// answer. `None` when what is typed is not one yet — an empty field, or
    /// something that is not a number — and then Enter does nothing at all
    /// rather than closing the palette on a half-typed line number.
    pub fn submit(&self, query: &str) -> Option<Action> {
        match self {
            // Through the command, so Go To Line from the field, from a chord
            // with a number baked into it, and from a menu are one code path —
            // including the negative line that counts back from the end.
            Kind::Line => Some(Action::RunCommand(Command::GotoLine(
                query.trim().parse::<isize>().ok()?,
            ))),
            // The operation with the gap filled in, run against the same paths
            // it was asked about. Already confirmed: whatever it wanted to ask
            // was asked before the field went up.
            Kind::GitText { op, paths } => match query.trim().is_empty() {
                true => None,
                false => Some(Action::GitRun {
                    op: op.with_text(query),
                    paths: paths.clone(),
                    confirmed: true,
                }),
            },
            // Back to the character the server was asked about, which is not
            // wherever the caret is now: the palette took the keyboard, and a
            // click behind it may have moved the caret since.
            Kind::Rename { view, at } => match query.trim().is_empty() {
                true => None,
                false => Some(Action::LspRenameTo {
                    view: *view,
                    at: *at,
                    name: query.trim().to_string(),
                }),
            },
            _ => None,
        }
    }
}

/// What a row wears in front of its caption. What it is, not how it looks:
/// which glyph and colour stand for it is the interface's to say.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    /// The protocol's `SymbolKind`.
    Symbol(u32),
    Problem(crate::state::document::Severity),
}

/// One offer: what it is called, and what picking it does.
pub struct Row {
    pub caption: String,
    pub value: Value,
    /// `None` for most rows: a command has no icon, because a list of forty
    /// identical icons is forty pixels of nothing.
    pub mark: Option<Mark>,
    /// How deeply nested the symbol was — a method inside a class is one in.
    /// Zero for everything else.
    pub depth: usize,
    /// How many characters at the front of the caption are *about* the row
    /// rather than part of its name — `ST: `, `bat: `, `user: ` in front of a
    /// syntax. Drawn in the dim, so three hundred rows all beginning the same
    /// way do not draw the eye off the names; still part of the caption, so
    /// `bat` is a query like any other. Zero for every other kind of row.
    pub prefix: usize,
}

impl Row {
    /// A row that is just a name and what picking it does.
    fn plain(caption: String, value: Value) -> Row {
        Row {
            caption,
            value,
            mark: None,
            depth: 0,
            prefix: 0,
        }
    }
}



pub enum Value {
    Command(Command),
    /// The name a scheme is stored under, which is not always its caption —
    /// the user's are shown `user: name` and stored as `name`.
    Scheme(String),
    /// What `font` is set to: a family, or nothing for the built-in one.
    Font(String),
    /// What `window_title` is set to.
    WindowTitle(String),
    Server { language: crate::syntax::Language, pick: crate::workers::lsp::Pick, missing: bool },
    /// A folder out of `folders.json` — every root this editor has ever been
    /// pointed at. Picking one shows it beside the roots already there rather
    /// than replacing them, which is what *Promote* means everywhere else.
    Folder(std::path::PathBuf),
    /// A branch, and the half-finished operation waiting on it. Picking one is
    /// the operation running — the same thing typing into a `GitText` field
    /// does, which is why both end up as one `GitRun`.
    Git {
        op: crate::git::Op,
        paths: Vec<std::path::PathBuf>,
        branch: String,
    },
    /// One of the things a server offered to do about the text here. What it
    /// *is* stays with the worker — an offer is given back rather than
    /// understood — so a row is the request its list came on and its number in
    /// that list, and nothing else.
    Offer {
        view: crate::state::tab::TabId,
        answer: u64,
        index: usize,
    },
    /// A file, to go to with what follows its name in the query.
    File(std::path::PathBuf),
    /// One of the user's tools, and the files it runs on.
    Tool { name: String, paths: Vec<std::path::PathBuf> },
    /// A place in a file, as a language server named it. Picking one goes
    /// there and marks the name it landed on.
    Place {
        path: std::path::PathBuf,
        line: usize,
        character: usize,
        end_line: usize,
        end_character: usize,
        /// The root of the server that named this place, where one did. A
        /// definition can be in a dependency under no folder on the sidebar,
        /// and that server is the only thing that knows about the file.
        from: Option<std::path::PathBuf>,
    },
}

impl Value {
    /// A place the server rooted at `from` named, and no more than where it is.
    fn at(loc: &crate::workers::lsp::Loc, from: Option<&std::path::Path>) -> Value {
        Value::Place {
            path: loc.path.clone(),
            line: loc.line,
            character: loc.character,
            end_line: loc.line,
            end_character: loc.character,
            from: from.map(std::path::Path::to_path_buf),
        }
    }
}

impl Row {
    pub fn action(&self) -> Action {
        match &self.value {
            Value::Command(command) => Action::RunCommand(command.clone()),
            Value::Scheme(name) => Action::SetColorScheme(name.clone()),
            Value::Font(name) => Action::SetFont(name.clone()),
            Value::WindowTitle(title) => Action::SetWindowTitle(title.clone()),
            Value::Server { language, pick, missing } => Action::PickLanguageServer { language: *language, pick: pick.clone(), missing: *missing },
            Value::Folder(path) => Action::AddTreeRoot(path.clone()),
            Value::Git { op, paths, branch } => Action::GitRun {
                op: op.with_text(branch),
                paths: paths.clone(),
                confirmed: true,
            },
            Value::File(path) => Action::OpenPath(path.clone()),
            Value::Tool { name, paths } => Action::RunTool { name: name.clone(), paths: paths.clone() },
            Value::Offer { view, answer, index } => Action::LspInvoke {
                view: *view,
                answer: *answer,
                index: *index,
            },
            Value::Place {
                path,
                line,
                character,
                end_line,
                end_character,
                from,
            } => Action::GotoSymbol {
                path: path.clone(),
                line: *line,
                character: *character,
                end_line: *end_line,
                end_character: *end_character,
                from: from.clone(),
            },
        }
    }
}

pub struct Palette {
    /// The listing Go To Anything asks about names, which lives as long as the
    /// palette does.
    pub files: Option<crossbeam_channel::Sender<crate::workers::anything::Ask>>,
    pub kind: Kind,
    /// Everything it can offer, built when it was opened. Bounded by the
    /// catalogue or by one folder listing — never by the project.
    ///
    /// Private, with `matches` below: the two have to agree, and the only way
    /// to be sure of that is for there to be no way to set one of them.
    rows: Vec<Row>,
    /// What has been typed. Empty when it has just been opened.
    query: String,
    /// Which rows the query matches, best first — the list actually drawn.
    ///
    /// Derived from `rows` and `query`, and worked out where they are set
    /// rather than where they are read: this used to be scored and sorted in
    /// the widget, so three hundred captions were run through the matcher and
    /// sorted sixty times a second for a query nobody was typing. Every row of
    /// every palette is a `(score, index)` here, and a frame reads it.
    matches: Vec<(i32, usize)>,
    /// Which of the *matching* rows is picked, counted from the top of the
    /// matches rather than of the rows: what moves when you press Down.
    pub selected: usize,
    /// What this palette is *showing* rather than what it has been told, for
    /// the kinds that answer the moment a row is picked out: the colour
    /// schemes, where the only way to know whether one suits the file you are
    /// reading is to see the file in it. Walking the list applies each scheme
    /// as you land on it, in every window, so one pass down the list is that
    /// scheme over every file type you have open; nothing is written to
    /// `editor.json` until Enter or a click, and closing it unanswered puts
    /// every window back to the scheme its own settings name.
    ///
    /// It holds the name so the drawing can tell whether the row under the
    /// pick is already on screen and ask for a load only when it is not —
    /// otherwise every frame would read a scheme and recolour every window.
    ///
    /// `None` on every other kind: a palette that changes nothing until it is
    /// answered.
    pub preview: Option<String>,
}

/// A place as a row says it, down to the column: two on one line are two rows.
fn written_at(path: &std::path::Path, (line, column): (usize, usize), folders: &[std::path::PathBuf]) -> String {
    format!("{}:{}:{}", shown(path, folders).display(), line + 1, column + 1)
}

/// A path as it reads under the deepest of `folders` that holds it.
fn shown<'a>(path: &'a std::path::Path, folders: &[std::path::PathBuf]) -> &'a std::path::Path {
    folders
        .iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path)
}

/// How well `query` matches `text`, or `None` when it does not.
///
/// A subsequence match, case-insensitively: the letters of the query in order,
/// not necessarily together. Runs of adjacent characters and matches at the
/// start of a word score higher, which is what makes "sav as" find "Save As…"
/// ahead of "Show Search Panel"; in a path, so does the name over the folders.
///
/// The best way to lay the letters out, not the first: "main" is the file in
/// `m/a/i/main.rs`. Cost is the length of the query times that of the text,
/// and only for a text that has the letters at all.
pub fn score(query: &str, text: &str) -> Option<i32> {
    lay_out(&composed(query), &composed(text), |_| {})
}

/// Which letters of `text`, by character of it [`composed`], `query` was matched
/// with to score what it does. In order, and none when it does not match.
pub fn letters(query: &str, text: &str) -> Vec<usize> {
    let (query, text) = (&*composed(query), &*composed(text));
    let mut rows: Vec<Vec<i32>> = Vec::new();
    if lay_out(query, text, |ending| rows.push(ending.to_vec())).is_none() {
        return Vec::new();
    }
    let text: Vec<char> = text.chars().collect();
    let name = name_at(&text);
    let Some(last) = rows.pop() else { return Vec::new() };
    let best = last.iter().max().copied().unwrap_or(NEVER);
    let Some(mut at) = last.iter().position(|score| *score == best) else { return Vec::new() };
    let mut found = vec![at];
    let mut score = best;
    // Back from the last letter to the one before it that led to this score.
    while let Some(before) = rows.pop() {
        let left = score - worth(&text, name, at);
        at = match at.checked_sub(1) {
            Some(beside) if before[beside] + BESIDE == left => beside,
            _ => match before[..at].iter().position(|score| *score == left) {
                Some(earlier) => earlier,
                None => return Vec::new(),
            },
        };
        score = before[at];
        found.push(at);
    }
    found.reverse();
    found
}

/// What a letter right after the one before it is worth more.
const BESIDE: i32 = 8;
const NEVER: i32 = i32::MIN / 2;

/// Of a path, where its name starts.
fn name_at(letters: &[char]) -> usize {
    letters.iter().rposition(|c| matches!(c, '/' | '\\')).map_or(usize::MAX, |at| at + 1)
}

/// What a letter matched at this place counts for.
fn worth(letters: &[char], name: usize, at: usize) -> i32 {
    let c = letters[at];
    let starts_word = match at.checked_sub(1).map(|before| letters[before]) {
        None => true,
        Some(before) => {
            matches!(before, ' ' | '_' | ':' | '/' | '\\' | '-' | '.' | '(')
                || before.is_lowercase() && c.is_uppercase()
        }
    };
    1 + if starts_word { 6 } else { 0 } + if at >= name { 2 } else { 0 }
}

/// What a name typed to its last letter counts for.
const WHOLE: i32 = 32;

/// The score. `each` is told, a letter
/// of the query at a time, the best score with it at each place.
fn lay_out(query: &str, text: &str, mut each: impl FnMut(&[i32])) -> Option<i32> {
    let wanted: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).map(folded).collect();
    if wanted.is_empty() {
        return Some(0);
    }
    let mut left = wanted.iter().peekable();
    for c in text.chars() {
        left.next_if(|w| **w == folded(c));
    }
    if left.peek().is_some() {
        return None;
    }

    let letters: Vec<char> = text.chars().collect();
    let name = name_at(&letters);
    // The best score with the letters so far laid out and the last of them at
    // each place.
    let mut ending: Vec<i32> = letters
        .iter()
        .enumerate()
        .map(|(at, c)| if folded(*c) == wanted[0] { worth(&letters, name, at) } else { NEVER })
        .collect();
    each(&ending);
    for want in &wanted[1..] {
        // The best that ended before `at`, and what ended right before it.
        let (mut best, mut beside) = (NEVER, NEVER);
        for (at, slot) in ending.iter_mut().enumerate() {
            let was = *slot;
            *slot = match folded(letters[at]) == *want {
                true => (best.max(beside + BESIDE) + worth(&letters, name, at)).max(NEVER),
                false => NEVER,
            };
            best = best.max(was);
            beside = was;
        }
        each(&ending);
    }
    let score = ending.into_iter().max().filter(|score| *score > NEVER / 2)?;
    // Typed whole, a name is the one meant: `abc.c` over `abc.cpp`.
    let after_folders = |of: &[char]| of.iter().rposition(|c| matches!(c, '/' | '\\')).map_or(0, |at| at + 1);
    let own = letters[after_folders(&letters)..].iter().filter(|c| !c.is_whitespace()).map(|c| folded(*c));
    let whole = if own.eq(wanted[after_folders(&wanted)..].iter().copied()) { WHOLE } else { 0 };
    // A short name matched by the same query is the better answer: "Cut" over
    // "Close Other Tabs" for "cut".
    Some(score + whole - (letters.len() as i32) / 8)
}

fn folded(c: char) -> char {
    match c.is_ascii() {
        true => c.to_ascii_lowercase(),
        false => c.to_lowercase().next().unwrap_or(c),
    }
}

/// Rows with their captions as [`letters`] counts them: a disk may keep the
/// accents of a name apart from its letters.
fn written(mut rows: Vec<Row>) -> Vec<Row> {
    for row in rows.iter_mut().filter(|row| !row.caption.is_ascii()) {
        row.caption = composed(&row.caption).into_owned();
    }
    rows
}

/// What one server offers to do: the request it answered, and its name.
pub struct OffersOf<'a> {
    pub answer: u64,
    pub server: &'a str,
    pub offers: &'a [crate::workers::lsp::CodeAction],
}

impl Palette {
    /// The one door: whatever a palette is made of, its matches are worked out
    /// here, so a palette that exists has a list that agrees with it.
    fn new(kind: Kind, rows: Vec<Row>, query: String, selected: usize, preview: Option<String>) -> Palette {
        let mut palette = Palette { files: None, kind, rows: written(rows), query, selected, preview, matches: Vec::new() };
        palette.rescore();
        palette
    }

    /// What it can offer, in the order it was built.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// What has been typed.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// What Enter answers: the picked row, or what was typed when the field
    /// is the answer. `None` while there is nothing to answer with yet.
    pub fn answer(&self) -> Option<Action> {
        // The row is the file; the query says where in it, and no name at all
        // is the file in front of you.
        if let Kind::Anything { .. } = self.kind {
            let (name, rest) = crate::state::anything::split(&self.query);
            let picked = self.selected.min(self.matches.len().saturating_sub(1));
            let path = match name.is_empty() {
                true => None,
                false => match self.matches.get(picked).map(|(_, i)| &self.rows[*i].value) {
                    Some(Value::File(path)) => Some(path.clone()),
                    _ => return None,
                },
            };
            return Some(Action::GoAnywhere { path, rest });
        }
        match self.kind.takes_the_query() {
            true => self.kind.submit(self.query()),
            false => {
                let picked = self.selected.min(self.matches.len().saturating_sub(1));
                self.matches.get(picked).map(|(_, index)| self.rows()[*index].action())
            }
        }
    }

    /// The rows the query matches, best first: `(score, index into rows)`.
    pub fn matches(&self) -> &[(i32, usize)] {
        &self.matches
    }

    /// A new query is a new list, and the row that was picked is not in it:
    /// back to the top. The one place `query` moves, which is what keeps
    /// `matches` from ever describing a query nobody typed.
    pub fn set_query(&mut self, query: String) {
        if self.query == query {
            return;
        }
        self.query = query;
        self.selected = 0;
        self.rescore();
    }

    /// New rows under the same query: an answer arriving for what was typed.
    /// The pick stays where it was, as far as the new list reaches.
    pub fn set_rows(&mut self, rows: Vec<Row>) {
        self.rows = written(rows);
        self.rescore();
        self.selected = self.selected.min(self.matches.len().saturating_sub(1));
    }

    /// Score every row, keep the ones that match, best first — then by the
    /// order a menu would have shown them, so an empty query lists the rows as
    /// written rather than in a shuffle.
    ///
    /// Bounded by the rows this palette was opened with, and run when they or
    /// the query change: not per frame.
    /// What of the query the rows are matched with.
    fn wanted(&self) -> &str {
        match self.kind {
            Kind::Anything { .. } => crate::state::anything::split(&self.query).0,
            _ => self.query.as_str(),
        }
    }

    /// The letters of a row's caption that what was typed matched, by character.
    pub fn matched(&self, row: &Row) -> Vec<usize> {
        letters(self.wanted(), &row.caption)
    }

    fn rescore(&mut self) {
        let query = self.wanted();
        self.matches = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| score(query, &row.caption).map(|score| (score, index)))
            .collect();
        self.matches.sort_by_key(|(score, index)| (-score, *index));
    }

    /// Every command by name, opened at a row: the last command run from the
    /// palette, so pressing the chord twice repeats what you did last time.
    /// `selected` is an index into the matches, and with an empty query every
    /// row matches, so the two numbers are the same one at this moment.
    pub fn commands(last: Option<&Command>) -> Palette {
        let rows: Vec<Row> = Command::catalogue()
            .into_iter()
            .map(|(caption, command)| Row::plain(caption, Value::Command(command)))
            .collect();
        let selected = last
            .and_then(|last| {
                rows.iter().position(|row| match &row.value {
                    Value::Command(command) => command == last,
                    _ => false,
                })
            })
            .unwrap_or(0);
        Palette::new(Kind::Command, rows, String::new(), selected, None)
    }

    /// Every color scheme there is, as listed off the UI thread, opened at the
    /// one in force — so the chord and Escape leave you exactly where you were.
    /// The built-in font, then every family installed. One set by hand to a
    /// file is a row of its own, so Enter at once changes nothing.
    pub fn fonts(families: Vec<String>, current: &str) -> Palette {
        let mut names = vec![String::new()];
        if !current.is_empty() && !families.iter().any(|name| name.eq_ignore_ascii_case(current)) {
            names.push(current.to_string());
        }
        names.extend(families);
        let selected = names.iter().position(|name| name.eq_ignore_ascii_case(current)).unwrap_or(0);
        let rows = names
            .into_iter()
            .map(|name| match name.is_empty() {
                true => Row::plain("Built-in Font".to_string(), Value::Font(name)),
                false => Row::plain(name.clone(), Value::Font(name)),
            })
            .collect();
        Palette::new(Kind::Font, rows, String::new(), selected, None)
    }

    /// The servers there are for a language, what is used now first said.
    pub fn servers(language: crate::syntax::Language, config: &crate::user::lsp::Lsp, here: &std::collections::HashSet<String>) -> Palette {
        use crate::workers::lsp::{choices, Pick};
        let said = config.chosen_for(language);
        let row = |caption: String, pick: Pick, missing: bool| Row::plain(caption, Value::Server { language, pick, missing });
        let mark = |is_used: bool| if is_used { ", in use" } else { "" };
        let mut rows = vec![
            row(format!("Automatic: the best one installed, and the linters of the project{}", mark(said.is_none())), Pick::Automatic, false),
            row(format!("None{}", mark(said.is_some_and(Vec::is_empty))), Pick::Nothing, false),
        ];
        let choices = choices(config, language);
        let selected = match said {
            None => 0,
            Some(_) => choices.iter().position(|choice| choice.picked).map_or(1, |at| at + rows.len()),
        };
        rows.extend(choices.into_iter().map(|choice| {
            let is_here = here.contains(&choice.name);
            let state = match (is_here, choice.can_install) {
                (true, _) => "",
                (false, true) => ", to install",
                (false, false) => ", not installed",
            };
            let about = if choice.about.is_empty() { String::new() } else { format!(" ({})", choice.about) };
            row(format!("{}{}{state}{about}", choice.name, mark(choice.picked)), Pick::Server(choice.name.clone()), !is_here && !choice.picked)
        }));
        Palette::new(Kind::Servers(language), rows, String::new(), selected, None)
    }

    /// The titles there are to choose from, and the user's own where it is none
    /// of them.
    pub fn window_titles(current: &str) -> Palette {
        use crate::state::window::TITLES;
        let row = |caption: &str, title: &str| Row::plain(caption.to_string(), Value::WindowTitle(title.to_string()));
        let mut rows: Vec<Row> = TITLES.iter().map(|(caption, title)| row(caption, title)).collect();
        let selected = TITLES.iter().position(|(_, title)| *title == current).unwrap_or(rows.len());
        if selected == rows.len() {
            rows.push(row(current, current));
        }
        Palette::new(Kind::WindowTitle, rows, String::new(), selected, None)
    }

    pub fn color_scheme(entries: Vec<crate::user::color_scheme::Entry>, current: &str) -> Palette {
        let rows: Vec<Row> = entries
            .into_iter()
            .map(|entry| Row::plain(entry.caption, Value::Scheme(entry.name)))
            .collect();
        // An original whose changes are gone is listed under the plain name.
        let stem = current.strip_suffix(crate::user::color_scheme::ORIGINAL);
        let at = |wanted: &str| rows.iter().position(|row| matches!(&row.value, Value::Scheme(name) if name == wanted));
        let selected = at(current).or_else(|| stem.and_then(at)).unwrap_or(0);
        // The one palette that shows you the answer as you walk past it.
        Palette::new(
            Kind::ColorScheme,
            rows,
            String::new(),
            selected,
            Some(current.to_string()),
        )
    }

    /// Every definition the highlight worker loaded, for whichever of the two
    /// questions about them: what colours this one file, or what colours every
    /// file with its extension from now on.
    ///
    /// One builder for both, because the answers are the same list and the only
    /// thing that differs is the command a row resolves to. `Automatic` is the
    /// way back — without it a file told once what it is could never be told to
    /// work it out again — so it is the first row and never scored away.
    ///
    /// Opened on whatever is in force, so Escape leaves you where you were.
    /// Built once, here: three hundred rows out of a list the worker already
    /// sorted, never in a frame.
    fn syntaxes(
        kind: Kind,
        names: &[crate::syntax::sublime::SyntaxName],
        current: Option<&str>,
        automatic: String,
        command: impl Fn(Option<String>) -> Command,
    ) -> Palette {
        let mut rows = vec![Row::plain(automatic, Value::Command(command(None)))];
        rows.extend(names.iter().map(|syntax| Row {
            caption: syntax.caption.to_string(),
            // The caption is what is read; the *name* is what is chosen. A pin
            // carrying "ST: JavaScript" would answer to nothing in the set.
            value: Value::Command(command(Some(syntax.name.to_string()))),
            mark: None,
            depth: 0,
            prefix: syntax.source.prefix().chars().count(),
        }));
        let selected = current
            .and_then(|current| {
                names.iter().position(|syntax| &*syntax.name == current).map(|at| at + 1)
            })
            .unwrap_or(0);
        Palette::new(kind, rows, String::new(), selected, None)
    }

    /// What colours this file, until it is closed.
    pub fn syntax(
        names: &[crate::syntax::sublime::SyntaxName],
        current: Option<&str>,
    ) -> Palette {
        Palette::syntaxes(
            Kind::Syntax,
            names,
            current,
            "Automatic".to_string(),
            Command::SetSyntax,
        )
    }

    /// What colours every file with this extension, from now on. `Automatic`
    /// says what it currently comes to, because the answer this question is
    /// asked about is one the user set weeks ago and has since forgotten.
    pub fn syntax_pin(
        names: &[crate::syntax::sublime::SyntaxName],
        key: &str,
        pinned: Option<&str>,
    ) -> Palette {
        let automatic = match pinned {
            Some(name) => format!("Automatic (now {name})"),
            None => "Automatic".to_string(),
        };
        Palette::syntaxes(
            Kind::SyntaxPin(key.to_string()),
            names,
            pinned,
            automatic,
            Command::PinSyntax,
        )
    }

    /// What a file declares, as the server listed it.
    ///
    /// The rows are in the server's order, which is the file's order, and that
    /// matters: with an empty query the palette is a table of contents you can
    /// read down, and a fuzzy query turns it into a search. `selected` opens on
    /// the symbol the caret is *inside* — the innermost one that starts at or
    /// before it — so the chord and Enter is "where am I", and the list opens
    /// showing you.
    ///
    /// Cost is one pass over the symbols of one file, once, when the answer
    /// arrives. Nothing here is per frame and nothing is per project.
    pub fn symbols(
        path: std::path::PathBuf,
        symbols: &[crate::workers::lsp::Symbol],
        caret: (usize, usize),
    ) -> Palette {
        // The one the caret is in, or between two the one above it.
        let selected = crate::workers::lsp::symbol_at(symbols, caret)
            .or_else(|| symbols.iter().rposition(|symbol| (symbol.line, symbol.character) <= caret))
            .unwrap_or(0);
        let rows: Vec<Row> = symbols
            .iter()
            .map(|symbol| {
                // The gloss the server offers goes after the name, where a
                // fuzzy query still reaches it: searching for a type and
                // finding what returns it is worth the room. The nesting is
                // `depth` and is drawn as an indent rather than written into
                // the caption — leading spaces in the text being searched are
                // spaces the query has to match past.
                let mut caption = symbol.name.clone();
                if !symbol.detail.trim().is_empty() {
                    caption.push_str("  ");
                    caption.push_str(symbol.detail.trim());
                }
                Row {
                    caption,
                    value: Value::Place {
                        path: path.clone(),
                        line: symbol.line,
                        character: symbol.character,
                        end_line: symbol.end_line,
                        end_character: symbol.end_character,
                        // A symbol is in the file the list was asked about,
                        // which is open and already announced to a server:
                        // there is nothing here to inherit.
                        from: None,
                    },
                    mark: Some(Mark::Symbol(symbol.kind)),
                    depth: symbol.depth,
                    prefix: 0,
                }
            })
            .collect();
        Palette::new(Kind::Symbol, rows, String::new(), selected, None)
    }

    /// The places a server answered with, one row each: the file it is in and
    /// the line and column in it, shortened against the folder it is in so the
    /// part that differs is at the front where the query reaches it.
    ///
    /// `folders` is every folder on show, and the deepest one holding a file
    /// is what that file is shortened against — an answer in a second folder
    /// in the sidebar is as much "in a folder" as one in the first, and
    /// shortening every row against one of them left the others full length.
    ///
    /// Cost is one pass over one answer, once, when it arrives — never a walk
    /// of the project, whatever the server had to read to find them.
    pub fn locations(
        locations: &[crate::workers::lsp::Loc],
        folders: &[std::path::PathBuf],
        from: Option<&std::path::Path>,
    ) -> Palette {
        let rows: Vec<Row> = locations
            .iter()
            .map(|loc| {
                Row::plain(
                    written_at(&loc.path, (loc.line, loc.character), folders),
                    Value::at(loc, from),
                )
            })
            .collect();
        Palette::new(Kind::Locations, rows, String::new(), 0, None)
    }

    /// Places with a name to each: what calls a function, what a type is made
    /// from.
    pub fn related(declared: &[crate::workers::lsp::Declared], folders: &[std::path::PathBuf], from: Option<&std::path::Path>) -> Palette {
        Palette::new(Kind::Locations, Palette::declared_rows(declared, folders, from), String::new(), 0, None)
    }

    /// What is wrong and where, in the order given: the first line of what the
    /// server said, who said it, and the place.
    pub fn problems<'a>(
        problems: impl Iterator<Item = (&'a std::path::Path, &'a crate::state::document::Diagnostic, Option<&'a std::path::Path>)>,
        folders: &[std::path::PathBuf],
    ) -> Palette {
        let rows = problems
            .map(|(path, item, from)| {
                let said = item.message.lines().next().unwrap_or_default();
                let source = item.source.as_ref().map(|source| format!("  {source}")).unwrap_or_default();
                Row {
                    mark: Some(Mark::Problem(item.severity)),
                    ..Row::plain(
                        format!("{said}{source}  {}", written_at(path, (item.line, item.start_u16), folders)),
                        Value::Place {
                            path: path.to_path_buf(),
                            line: item.line,
                            character: item.start_u16,
                            end_line: item.end_line,
                            end_character: item.end_u16,
                            from: from.map(|root| root.to_path_buf()),
                        },
                    )
                }
            })
            .collect();
        Palette::new(Kind::Problems, rows, String::new(), 0, None)
    }

    /// The encodings there are, opened on the one in force.
    pub fn encodings(view: crate::state::tab::TabId, reopen: bool, current: crate::state::encoding::Enc) -> Palette {
        let offered = || crate::state::encoding::offered(reopen);
        let rows = offered()
            .map(|enc| {
                let name = enc.name().to_string();
                let command = match reopen {
                    true => Command::ReopenWithEncoding(Some(name.clone())),
                    false => Command::SaveWithEncoding(Some(name.clone())),
                };
                let caption = enc.about().map_or(name.clone(), |about| format!("{name} ({about})"));
                Row::plain(caption, Value::Command(command))
            })
            .collect();
        let selected = offered().position(|enc| enc == current).unwrap_or(0);
        Palette::new(Kind::Encoding { view, reopen }, rows, String::new(), selected, None)
    }

    /// Go To Anything, opened on `query` and listing `rows` until a walk answers.
    pub fn anything(query: String, rows: Vec<Row>) -> Palette {
        Palette::new(Kind::Anything { generation: 0, walked: String::new() }, rows, query, 0, None)
    }

    /// A row per file, shortened against the folder it is in.
    pub fn file_rows(paths: &[std::path::PathBuf], folders: &[std::path::PathBuf]) -> Vec<Row> {
        paths
            .iter()
            .map(|path| Row::plain(shown(path, folders).display().to_string(), Value::File(path.clone())))
            .collect()
    }

    /// The user's tools by name, each to run on `paths`.
    pub fn tools<'a>(tools: impl Iterator<Item = &'a crate::user::settings::Tool>, paths: Vec<std::path::PathBuf>) -> Palette {
        let rows = tools
            .map(|tool| Row::plain(tool.name.clone(), Value::Tool { name: tool.name.clone(), paths: paths.clone() }))
            .collect();
        Palette::new(Kind::Tools { paths }, rows, String::new(), 0, None)
    }

    /// The field the project's symbols are asked for in, empty until the
    /// first answer.
    pub fn project_symbols(view: crate::state::tab::TabId) -> Palette {
        Palette::new(Kind::ProjectSymbol { view, asked: Vec::new() }, Vec::new(), String::new(), 0, None)
    }

    /// What the project declares, one row each: the name, what it is inside,
    /// and where, shortened against the folder it is in.
    pub fn declared_rows(
        declared: &[crate::workers::lsp::Declared],
        folders: &[std::path::PathBuf],
        from: Option<&std::path::Path>,
    ) -> Vec<Row> {
        declared
            .iter()
            .map(|item| {
                let mut caption = item.name.clone();
                if !item.container.is_empty() {
                    caption.push_str("  ");
                    caption.push_str(&item.container);
                }
                caption.push_str("  ");
                caption.push_str(&written_at(&item.loc.path, (item.loc.line, item.loc.character), folders));
                Row {
                    caption,
                    value: Value::at(&item.loc, from),
                    mark: Some(Mark::Symbol(item.kind)),
                    depth: 0,
                    prefix: 0,
                }
            })
            .collect()
    }

    /// What can be done about the text here, in the order the server offered
    /// it — which is the order it thinks best, and is not re-sorted, but for
    /// what it cannot do here, which is after everything it can.
    ///
    /// A kind is drawn in front of the title and dimmed, the way a syntax's
    /// source is: `quickfix: add missing import`. It is part of the caption so
    /// that typing `refactor` narrows to the refactors, and dim so that six
    /// rows beginning the same way do not read as six identical rows.
    ///
    /// Of several servers, each with its name on its rows.
    pub fn actions(view: crate::state::tab::TabId, lists: &[OffersOf]) -> Palette {
        // The server's own pick is where the list opens, so Enter on it is the
        // fix it would have chosen. Nothing preferred opens at the top, and
        // neither opens on one that cannot be done.
        let preferred = |row: &Row| {
            let Value::Offer { answer, index, .. } = &row.value else { return false };
            lists.iter().any(|list| list.answer == *answer && list.offers.get(*index).is_some_and(|offer| offer.preferred && offer.disabled.is_none()))
        };
        let rows = Palette::action_rows(view, lists);
        let selected = rows.iter().position(preferred).unwrap_or(0);
        Palette::new(Kind::Actions, rows, String::new(), selected, None)
    }

    pub fn action_rows(view: crate::state::tab::TabId, lists: &[OffersOf]) -> Vec<Row> {
        let several = lists.len() > 1;
        lists.iter().flat_map(|list| {
            let (can, cannot): (Vec<_>, Vec<_>) = list.offers.iter().enumerate().partition(|(_, offer)| offer.disabled.is_none());
            can.into_iter().chain(cannot).map(move |(index, offer)| {
                let prefix = match offer.kind.is_empty() {
                    true => String::new(),
                    false => format!("{}: ", offer.kind),
                };
                // A server that has already said why it cannot do this one
                // says so on the row, rather than the row doing nothing when
                // it is picked.
                let why = match &offer.disabled {
                    Some(reason) => format!(" — {reason}"),
                    None => String::new(),
                };
                let whose = if several { format!(" ({})", list.server) } else { String::new() };
                Row {
                    caption: format!("{prefix}{}{whose}{why}", offer.title),
                    value: Value::Offer { view, answer: list.answer, index },
                    mark: None,
                    depth: 0,
                    prefix: prefix.chars().count(),
                }
            })
        }).collect()
    }

    /// The field a rename is typed into, opened on the name that is there.
    ///
    /// Nothing to list: what is typed is the answer, exactly as with the line
    /// number. `at` is the character the server was asked about and the one it
    /// will be told to rename — not wherever the caret ends up while the field
    /// is up.
    pub fn rename(view: crate::state::tab::TabId, at: usize, name: String) -> Palette {
        Palette::new(Kind::Rename { view, at }, Vec::new(), name, 0, None)
    }

    /// The line-number field: a palette with nothing in it to list.
    ///
    /// Tested rather than obvious: the query is the answer here, and "Enter on
    /// an empty field does nothing" is the part that would otherwise be found
    /// by pressing it.
    pub fn line() -> Palette {
        Palette::new(Kind::Line, Vec::new(), String::new(), 0, None)
    }

    /// A field for a git operation to be finished in.
    pub fn git_text(
        op: crate::git::Op,
        paths: Vec<std::path::PathBuf>,
    ) -> Palette {
        Palette::new(Kind::GitText { op, paths }, Vec::new(), String::new(), 0, None)
    }

    /// The branches a repository has, as the operation waiting on one of them
    /// sees it. Bounded by the branches of one repository, built once when the
    /// answer arrives — never in a frame.
    pub fn git_branches(
        op: crate::git::Op,
        paths: Vec<std::path::PathBuf>,
        branches: &[String],
    ) -> Palette {
        let rows: Vec<Row> = branches
            .iter()
            .map(|branch| {
                Row::plain(
                    branch.clone(),
                    Value::Git {
                        op: op.clone(),
                        paths: paths.clone(),
                        branch: branch.clone(),
                    },
                )
            })
            .collect();
        Palette::new(Kind::GitBranch, rows, String::new(), 0, None)
    }

    /// Every folder this editor has ever been opened on, from `folders.json`.
    ///
    /// The list the sidebar used to hang off a button of its own; it is a list
    /// of names, so it belongs in the thing that finds names. Bounded by the
    /// file, which is a list of places you work rather than a listing of disk.
    pub fn folders(folders: &[std::path::PathBuf]) -> Palette {
        let rows: Vec<Row> = folders
            .iter()
            .map(|path| Row::plain(path.display().to_string(), Value::Folder(path.clone())))
            .collect();
        Palette::new(Kind::Folder, rows, String::new(), 0, None)
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_matches_however_its_accents_are_written() {
        let (one, two) = ("caf\u{e9}", "cafe\u{301}");
        assert_eq!(score(one, two), score(one, one));
        assert_eq!(score(two, one), score(one, one));
        assert!(score(one, one).is_some());
    }

    /// The letters are laid out where they score best, and the name of a file
    /// beats the folders it is in.
    #[test]
    fn the_best_reading_of_a_path_is_the_one_scored() {
        let of = |query: &str, text: &str| score(query, text).unwrap_or(i32::MIN);
        assert!(of("main", "m/a/i/main.rs") > of("main", "m/a/i/none.rs/x"));
        assert!(of("editor", "src/tabs/editor.rs") > of("editor", "editor/tabs/src.rs"));
        assert!(of("sb", "src/side_bar.rs") > of("sb", "src/absorb.rs"));
        assert!(of("ap", "openAnyPath") > of("ap", "wrapper"));
        assert_eq!(score("ba", "ab"), None);
        assert_eq!(score("", "ab"), Some(0));
    }

    /// Typed whole, a name comes before a longer one, wherever each is.
    #[test]
    fn a_name_typed_whole_is_the_one_meant() {
        for (query, meant, other) in [
            ("abc.c", "zeta/deep/abc.c", "abc.cpp"),
            ("src/abc.c", "lib/src/abc.c", "src/abc.cpp"),
            ("cut", "Cut", "Cut Files"),
            ("NEWFILE", "New File", "New File Here"),
        ] {
            assert!(score(query, meant) > score(query, other), "{query}");
        }
    }

    /// The letters said to match are the ones the score was given for.
    #[test]
    fn the_letters_shown_are_the_ones_scored() {
        assert_eq!(letters("main", "m/a/i/main.rs"), [6, 7, 8, 9]);
        assert_eq!(letters("sav as", "Save As…"), [0, 1, 2, 5, 6]);
        assert_eq!(letters("sb", "src/side_bar.rs"), [4, 9]);
        assert_eq!(letters("ÉT", "été"), [0, 1]);
        assert_eq!(letters("", "ab"), [0; 0]);
        assert_eq!(letters("ba", "ab"), [0; 0]);
        for (caption, _) in Command::catalogue() {
            for query in ["a", "se", "tog", "git c", "lnse"] {
                let found = letters(query, &caption);
                let read: String = found.iter().filter_map(|at| caption.chars().nth(*at)).map(folded).collect();
                let asked = if score(query, &caption).is_some() { query.replace(' ', "") } else { String::new() };
                assert_eq!(read, asked, "{query} in {caption}");
                assert!(found.is_sorted_by(|a, b| a < b));
            }
        }
    }

    /// Of a name whose accents are apart from their letters, as Macs keep them,
    /// what is marked is what was typed and no letter beside it.
    #[test]
    fn the_letters_of_a_name_are_marked_however_its_accents_are_kept() {
        let rows = || vec![Row::plain("cafe\u{301} \u{1112}\u{1161}\u{11ab}b.txt".into(), Value::Font(String::new()))];
        let mut late = Palette::new(Kind::Command, Vec::new(), "\u{e9}b".into(), 0, None);
        late.set_rows(rows());
        for palette in [Palette::new(Kind::Command, rows(), "e\u{301}b".into(), 0, None), late] {
            assert_eq!(palette.matches().len(), 1);
            let row = &palette.rows()[0];
            let marked: String = palette.matched(row).into_iter().map(|at| row.caption.chars().nth(at).unwrap()).collect();
            assert_eq!(marked, "\u{e9}b");
        }
    }

    /// The list a palette draws is worked out where its rows and its query are
    /// set, not where it is drawn: the widget used to score every caption and
    /// sort them on every frame the palette was open — three hundred of them
    /// for the syntax palette, sixty times a second, for a query nobody was
    /// typing.
    #[test]
    fn the_matches_are_worked_out_when_the_query_moves() {
        let mut palette = Palette::commands(None);
        let all = palette.matches().len();
        assert_eq!(all, palette.rows().len(), "an empty query matches everything");

        palette.set_query("save as".to_string());
        assert!(palette.matches().len() < all, "and a query does not");
        let best = palette.matches().first().expect("something matches");
        assert_eq!(palette.rows()[best.1].caption, "Save As…", "best first");

        // The same query is not a new question, and must not throw away the row
        // the user has walked down to.
        palette.selected = 3;
        palette.set_query("save as".to_string());
        assert_eq!(palette.selected, 3);
        palette.set_query("sav".to_string());
        assert_eq!(palette.selected, 0, "a different one is a different list");
    }
    use crate::workers::lsp::Symbol;

    fn symbol(name: &str, kind: u32, line: usize, depth: usize) -> Symbol {
        Symbol {
            name: name.to_string(),
            detail: String::new(),
            kind,
            line,
            character: 4,
            end_line: line,
            end_character: 4 + name.len(),
            whole: crate::workers::lsp::Span { line, character: 4, end_line: line, end_character: 4 + name.len() },
            depth,
        }
    }

    /// The field where what you type is the answer. An empty one, or one with
    /// something that is not a number in it, is not an answer yet — and Enter
    /// on it does nothing rather than closing the palette.
    #[test]
    fn the_line_field_answers_only_when_it_holds_a_number() {
        assert!(Kind::Line.takes_the_query());
        assert!(!Kind::Command.takes_the_query());
        assert!(Kind::Line.submit("").is_none());
        assert!(Kind::Line.submit("  ").is_none());
        assert!(Kind::Line.submit("fn main").is_none());
        assert!(matches!(
            Kind::Line.submit(" 42 "),
            Some(Action::RunCommand(Command::GotoLine(42)))
        ));
        // Negative counts back from the end, because `goto_line` does — the
        // field resolves the command rather than reimplementing it.
        assert!(matches!(
            Kind::Line.submit("-1"),
            Some(Action::RunCommand(Command::GotoLine(-1)))
        ));
    }

    /// The syntax list is `Automatic` and then every definition there is,
    /// opened on the one in force — so Escape leaves the file coloured the way
    /// it was, and a file that was never told what it is opens on the way back.
    #[test]
    fn the_syntax_list_opens_on_what_is_colouring_the_file() {
        use crate::syntax::sublime::{Source, SyntaxName};
        let names = [
            SyntaxName::new("JavaScript", Source::Sublime),
            SyntaxName::new("Zig", Source::Bat),
        ];
        let untold = Palette::syntax(&names, None);
        assert_eq!(untold.rows[0].caption, "Automatic");
        assert_eq!(untold.selected, 0);
        assert!(matches!(
            untold.rows[0].action(),
            Action::RunCommand(Command::SetSyntax(None))
        ));
        // Every other row is the definition *and* where it came from, with the
        // prefix marked off so it can be drawn dim — and still searched, since
        // it is part of the caption.
        assert_eq!(untold.rows[2].caption, "bat: Zig");
        assert_eq!(untold.rows[2].prefix, "bat: ".chars().count());
        assert!(untold.rows[2].caption.contains("bat"), "the source is searchable");

        let told = Palette::syntax(&names, Some("Zig"));
        assert_eq!(told.selected, 2, "the row it is being coloured with");
        // The chosen answer is the definition's name, never the caption: a
        // pin carrying "bat: Zig" would answer to nothing in the set.
        assert!(matches!(
            told.rows[2].action(),
            Action::RunCommand(Command::SetSyntax(Some(name))) if name == "Zig"
        ));

        // The same list for the other question, and `Automatic` says what it
        // currently comes to — the answer being changed here is one the user
        // set weeks ago.
        let pinned = Palette::syntax_pin(&names, ".js", Some("JavaScript"));
        assert_eq!(pinned.kind, Kind::SyntaxPin(".js".to_string()));
        assert_eq!(pinned.rows[0].caption, "Automatic (now JavaScript)");
        assert_eq!(pinned.selected, 1);
        assert!(matches!(
            pinned.rows[1].action(),
            Action::RunCommand(Command::PinSyntax(Some(name))) if name == "JavaScript"
        ));
        assert!(pinned.kind.hint().contains(".js"));
    }

    /// The symbol list opens on the symbol the caret is inside: the innermost
    /// one that begins at or before it, which in a list written in document
    /// order is simply the last one that does.
    #[test]
    fn the_symbol_list_opens_where_the_caret_is() {
        let path = std::path::PathBuf::from("/tmp/x.rs");
        let symbols = vec![
            symbol("Shape", 5, 0, 0),
            symbol("area", 6, 2, 1),
            symbol("perimeter", 6, 8, 1),
            symbol("main", 12, 20, 0),
        ];
        let at = |line: usize, col: usize| {
            Palette::symbols(path.clone(), &symbols, (line, col)).selected
        };
        assert_eq!(at(0, 0), 0, "on the class itself");
        assert_eq!(at(4, 0), 1, "inside the first method");
        assert_eq!(at(9, 0), 2, "inside the second");
        assert_eq!(at(25, 0), 3, "well into the function below");

        // The rows carry what they are, so the list can be drawn with the
        // right mark in the right colour, and the nesting is a number rather
        // than spaces in the caption a query would have to match past.
        let palette = Palette::symbols(path, &symbols, (0, 0));
        assert_eq!(palette.rows[1].caption, "area");
        assert_eq!(palette.rows[1].depth, 1);
        assert_eq!(palette.rows[1].mark, Some(Mark::Symbol(6)));
    }
}
