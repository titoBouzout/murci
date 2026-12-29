//! The shelf: a row of controls under the tab bar, belonging to the tab under
//! it.
//!
//! A popup is *anchored* — it hangs off the character it is about, and what is
//! in it answers a question about that word. Everything else the editor wanted
//! to put in front of somebody is about the **tab**: an install waiting to be
//! started, a fetch that can be stopped, and — as they arrive — a file that
//! changed on disk, a search to type, a replacement to make. Those were popups
//! because `open_popup` was the only mechanism there was, which put a box over
//! the text and a decision on a word that had nothing to do with it.
//!
//! So they live here instead: one row, under the tab bar, over the tab it is
//! about. It covers nothing, it scrolls nowhere, and it goes when the view
//! does.
//!
//! Three things make it a thing to reuse rather than a fourth bespoke widget:
//!
//! - **Its buttons carry `Command`s**, not private code paths, so every one of
//!   them is bindable to a chord and reachable from the palette exactly like
//!   the menus are (see "everything is a command" in AGENTS.md).
//! - **The shelf is state, keyed by the view** — `AppState.shelves` — so
//!   raising one is synchronous, switching tabs and coming back finds it
//!   unchanged, and there is one place that says what is on screen.
//! - **`busy` is the one place "a job is running" is written down**, so the
//!   frame knows to say so without every kind carrying a `running` flag of its
//!   own — which is what the two popups this replaced both did, separately.
//!   A walk answering the find-files field says it there too, for the same
//!   reason: there is one answer to "is something happening behind this row".
//!
//! A shelf with nothing to type in takes no keyboard: the caret stays in the
//! text, and the row is something you glance at rather than something you are
//! now in. One with a [`Field`] — find files named is the first — takes it the
//! frame it goes up (`Field::grab`) and holds it while it is focused, which
//! costs nothing anywhere else: egui says which widget has the keyboard, and
//! while it is one of these, `keymap-field.json` is dispatched first and the
//! text's own keys are left to the field (`Keymap::dispatch_for`).
//!
//! Cost is the shelf: one row and the words on it. Nothing here walks tabs,
//! documents or matches.

use super::document::DocId;
use serde::{Deserialize, Serialize};

use super::needle::Matching;
use crate::keymap::command::Command;
use crate::syntax::Language;
use crate::workers::lsp::Plan;

/// What a shelf is about.
///
/// It is what says which shelf a reply belongs to, and — when there is more
/// than one kind — what a keystroke aimed at the shelf means: the same two
/// jobs [`crate::state::popup::PopupKind`] does for a popup.
pub enum Kind {
    /// A long-running job, reporting into the document under it. The output is
    /// the tab; the shelf is what can be done about it.
    ///
    /// `plan` is what the run button runs, and it is the plan the document is
    /// *showing* — so what happens is exactly what was read first. `None` when
    /// there is nothing we could safely run, and then there is no run button
    /// either: a shelf never offers something it cannot do.
    Job { job: Job, plan: Option<Plan> },
    /// Files whose path matches what is typed in the field. The tab under it
    /// is the answer — one path a line — and the row is the question.
    Files(Files),
    /// Text found *inside* the files and folders searched, and what it is to
    /// be replaced with. The other half of the same gesture: `Files` asks
    /// what a file is called, this asks what is in it.
    ///
    /// It is a shelf and not a sidebar panel because the answer is a document
    /// — a file's path, then its lines, editable and saved back to the files
    /// (`state::found`) — and a document
    /// belongs in a tab, under the row that asked for it. That is what the
    /// panel could never be: a list eighteen characters wide beside the text,
    /// holding lines of code that had to be cropped to fit it.
    Find(Find),
    /// Text found *in the document under the row*, and what it becomes. The
    /// same two boxes as [`Find`] asked of one buffer instead of a tree, which
    /// is why it is a kind and not a flag on that one: nothing here walks, so
    /// there is nothing to stop, no generation to match a reply against and no
    /// tab of hits — the answer is the text itself, banded where it is.
    ///
    /// It is the *view's* row, not the tab's answer: it goes up over the file
    /// being read, and closing it puts the carets back where they were before
    /// anybody typed in it.
    Buffer(Buffer),
}

/// The question a find-in-this-file shelf is asking.
///
/// What is typed is `Shelf::field` and `Shelf::replace`, for the reason
/// [`Files`] gives. This is everything else about it: how a match is decided,
/// what a replacement does with the capitals it lands on, and where the reader
/// was before the row went up.
#[derive(Clone)]
pub struct Buffer {
    pub how: Matching,
    /// Whether a replacement wears the capitals of the match it replaces
    /// rather than its own. See [`crate::state::needle::preserving`].
    pub preserve: bool,
    /// Where the reader was when the row went up: every caret, and the scroll.
    /// Escape is *put it back* — a find that moved the view three thousand
    /// lines away and then closed would have lost the place somebody was
    /// reading, and Escape is the key pressed to mean "I did not mean this".
    ///
    /// `None` once the search has been *accepted* — Enter, Next, a
    /// replacement. Typing in the field is a look, and a look is what Escape
    /// takes back; taking something up on purpose is not, and closing the row
    /// afterwards leaves the reader where the search took them.
    pub origin: Option<Origin>,
    /// The first match from where the reader was is still to be gone to: asked
    /// of the find worker (`AppState::seek`), cleared by its answer or by the
    /// search being taken up on purpose.
    pub seeking: bool,
    /// What waits for the worker's list: how long a pattern takes over a line
    /// cannot be known before it is asked, and the window does not wait for it.
    pub waiting: Option<Waiting>,
    /// The places searched, when it is what was selected and not the file.
    /// Offsets into the text, carried along with it (`AppState::origins_follow`).
    pub within: Option<crate::state::needle::Ranges>,
    /// What the find worker was asked last and has not answered: the job in
    /// flight. One that is no longer the question is asked over, and the
    /// worker gives it up.
    pub asked: Option<Asked>,
    /// The next list only says what a Replace All left: the status line keeps
    /// how many it replaced.
    pub replaced: bool,
}

/// What was asked of a search before its matches were known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    Step { forward: bool },
    ReplaceAll,
}

/// A question the find worker has: which text, what of it, and where a look
/// that goes with it starts.
#[derive(Clone, PartialEq, Eq)]
pub struct Asked {
    pub version: u64,
    pub query: crate::state::needle::Query,
    pub separators: String,
    pub from: Option<usize>,
}

impl Buffer {
    /// The question this row asks of what is typed in it.
    pub fn query(&self, text: &str) -> crate::state::needle::Query {
        crate::state::needle::Query {
            text: text.to_string(),
            how: self.how,
            within: self.within.clone(),
        }
    }
}

/// A place in a view, whole: every caret and where the text was scrolled to.
///
/// Every caret, because the third rule: a search started with five carets in
/// the text puts five carets back.
#[derive(Clone, Default)]
pub struct Origin {
    pub carets: Vec<crate::state::tab::Caret>,
    pub scroll_y: f64,
    pub scroll_row: usize,
    pub scroll_x: f32,
}

/// The question a find-in-files shelf is asking.
///
/// What is *typed* is not here — the query is `Shelf::field` and the
/// replacement is `Shelf::replace`, for the reason [`Files`] gives: a field is
/// the shelf's, and every shelf that grows one is read the same way.
#[derive(Clone)]
pub struct Find {
    pub how: Matching,
    /// Asked the other way round: the files that hold no match, by name.
    pub without: bool,
    pub reach: Reach,
    /// Whether a replacement wears the capitals of the match it lands on.
    pub preserve: bool,
    /// Which of the files there are looked in, as typed in the row's third box:
    /// globs as `.gitignore` writes them, `!` before one for those left out.
    pub include: String,
    /// Whether the lines around a match are shown with it.
    pub context: bool,
    /// How many, as typed on the row; `None` is `context_lines` in the settings.
    pub context_lines: Option<usize>,
    /// The folders and files looked through, empty meaning the folders the
    /// window shows — resolved when the search runs rather than remembered
    /// here, exactly as [`Files::roots`] is.
    pub roots: Vec<std::path::PathBuf>,
    /// Bumped per run and unique across the editor: hits carry it, and it is
    /// what finds the tab they belong to.
    pub generation: u64,
    /// How many matches have arrived for this run.
    pub found: usize,
    /// How many files they are in.
    pub files: usize,
    /// Which question the walk behind this shelf should still be answering.
    /// The walk reads it between files and stops the moment it is not the
    /// generation it was sent with — which is what Stop does.
    pub asked: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Where a walk that has stopped to ask whether to go on waits for the
    /// answer. Replaced per run, so the walk before it is woken and ends.
    pub resume: Option<crossbeam_channel::Sender<bool>>,
    /// Replace All was pressed before there were hits for this question, so it
    /// is asked again when the walk is done.
    pub then_replace: bool,
    /// What this run calls the buffers that have no file yet.
    pub unsaved: Vec<(std::path::PathBuf, DocId)>,
}

impl Find {
    /// The lines shown above and below a match, where the settings say `preferred`.
    pub fn around(&self, preferred: usize) -> usize {
        match self.context {
            true => self.context_lines.unwrap_or(preferred),
            false => 0,
        }
    }
}

/// The question a find-files shelf is asking.
///
/// `Clone`, because saying the row again from what it now holds is how every
/// change to it is made — a mode picked, a batch arrived — and copying five
/// fields by hand at four call sites is four places for them to drift.
///
/// What is *typed* is not here: it is `Shelf::field`, because the field is the
/// shelf's and every shelf that grows one will want it read the same way. This
/// is everything else about the search — how the words are matched, where it
/// starts, and which run the answers on screen belong to.
#[derive(Clone)]
pub struct Files {
    pub mode: Match,
    /// Whether the capitals in the query have to be the capitals in the path.
    /// Off by default: a name half remembered is remembered without them.
    pub case: bool,
    /// The folders walked, in the order they were picked — several, because
    /// several rows in the sidebar can be picked and "search these two" is one
    /// question with one answer. Empty means the folders the window shows, resolved
    /// at the moment the search runs rather than remembered here.
    pub roots: Vec<std::path::PathBuf>,
    /// Bumped per run, and unique across the editor: answers carry it, and it
    /// is what finds the tab an answer belongs to now that there is a tab per
    /// search rather than one for all of them.
    pub generation: u64,
    /// How many paths have arrived for this run.
    pub found: usize,
    /// Which question the walk behind this shelf should still be answering.
    ///
    /// The one thing here shared with a worker, and it is a number: the walk
    /// reads it between entries and stops the moment it is not the generation
    /// it was sent with. That is what Stop does, and what asking again does —
    /// dropping late answers by generation is the net underneath, for the
    /// moments between the two.
    pub asked: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

/// How a query is matched against a path.
///
/// Case is deliberately not a fourth mode: `Plain` and `Fuzzy` are always
/// case-insensitive, because a name half-remembered is remembered without its
/// capitals, and `Regex` is exactly what was written — `(?i)` is a thing
/// somebody reaching for a regex already knows.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum Match {
    /// The query appears in the path, as written.
    Plain,
    /// The query is an Oniguruma pattern, searched for in the path.
    Regex,
    /// The query's characters appear in the path in that order, with anything
    /// between them — how a file finder is usually typed at.
    Fuzzy,
}

impl Match {
    pub fn caption(self) -> &'static str {
        match self {
            Match::Plain => "Plain",
            Match::Regex => "Regex",
            Match::Fuzzy => "Fuzzy",
        }
    }

    /// In the order they are offered, which is the order they are drawn.
    pub const ALL: [Match; 3] = [Match::Plain, Match::Regex, Match::Fuzzy];

    /// The name it goes by in a file the user can edit — `session.json`, and
    /// `shelf_mode` in a keymap.
    pub fn name(self) -> &'static str {
        match self {
            Match::Plain => "plain",
            Match::Regex => "regex",
            Match::Fuzzy => "fuzzy",
        }
    }

    /// A name this build does not know is the plain one, which is the answer
    /// that can never surprise: it looks for what was typed, as typed.
    pub fn from_name(name: &str) -> Match {
        Match::ALL
            .into_iter()
            .find(|mode| mode.name() == name)
            .unwrap_or(Match::Plain)
    }
}

/// Which files under the folders searched a find in files opens. What leaves a
/// file out is asked of its path below the folder it was asked of, never of
/// that folder: one that is ignored is searched when it is the one picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reach {
    /// What `.gitignore` names is left out.
    pub gitignore: bool,
    /// What `ignore` in `find.json` names is left out.
    pub skip_list: bool,
    /// Names that start with a dot are looked in.
    pub hidden: bool,
    /// Minified files and very long lines are; `None` is what `find.json` says.
    pub minified: Option<bool>,
    /// Symbolic links are followed.
    pub links: bool,
    /// Only what is open in a tab is looked in, saved or not, and no folder.
    pub tabs: bool,
}

impl Default for Reach {
    fn default() -> Reach {
        Reach { gitignore: true, skip_list: true, hidden: true, minified: None, links: false, tabs: false }
    }
}

/// A box of a find row that says how it looks or where, by the name its
/// command goes by. The ones older than this have commands of their own.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum Choice {
    Lines,
    AnyAccent,
    Without,
    Gitignore,
    SkipList,
    Hidden,
    Minified,
    Links,
    Tabs,
}

impl Choice {
    /// In the order they are drawn: what a match is, then which files.
    pub const ALL: [Choice; 9] = [
        Choice::Lines,
        Choice::AnyAccent,
        Choice::Without,
        Choice::Gitignore,
        Choice::SkipList,
        Choice::Hidden,
        Choice::Minified,
        Choice::Links,
        Choice::Tabs,
    ];

    /// Those about what a match is, which a search in one file has too.
    pub const OF_A_MATCH: [Choice; 2] = [Choice::Lines, Choice::AnyAccent];

    pub fn caption(self) -> &'static str {
        match self {
            Choice::Lines => "Lines",
            Choice::AnyAccent => "Any accent",
            Choice::Without => "Without",
            Choice::Gitignore => "Gitignore",
            Choice::SkipList => "Skip list",
            Choice::Hidden => "Hidden",
            Choice::Minified => "Minified",
            Choice::Links => "Links",
            Choice::Tabs => "Open tabs",
        }
    }

    /// What it goes by in the palette, where no row is around it.
    pub fn title(self) -> &'static str {
        match self {
            Choice::Lines => "Find: Regexp Across Lines",
            Choice::AnyAccent => "Find: Any Accent",
            Choice::Without => "Find in Files: Files Without the Text",
            Choice::Gitignore => "Find in Files: Respect .gitignore",
            Choice::SkipList => "Find in Files: Respect the Skip List",
            Choice::Hidden => "Find in Files: Hidden Files",
            Choice::Minified => "Find in Files: Minified Files",
            Choice::Links => "Find in Files: Follow Links",
            Choice::Tabs => "Find in Files: Only Open Tabs",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Choice::Lines => "a regexp may go on past the end of a line: \\s and [^x] match line breaks too. One with \\n in it always may",
            Choice::AnyAccent => "accents do not count: cafe finds café, and café finds cafe",
            Choice::Without => "list the files that do not hold the text, one name a line",
            Choice::Gitignore => "leave out what .gitignore names, except the folder being searched itself",
            Choice::SkipList => "leave out the names in \"ignore\" of find.json, except the folder being searched itself",
            Choice::Hidden => "look in files and folders whose name starts with a dot",
            Choice::Minified => "look in minified files and very long lines; each match shows its whole line",
            Choice::Links => "follow symbolic links to files and folders",
            Choice::Tabs => "look only in what is open in a tab, in any window: also what was never saved, and what is in no folder here",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Choice::Lines => "lines",
            Choice::AnyAccent => "any_accent",
            Choice::Without => "without",
            Choice::Gitignore => "gitignore",
            Choice::SkipList => "skip_list",
            Choice::Hidden => "hidden",
            Choice::Minified => "minified",
            Choice::Links => "links",
            Choice::Tabs => "tabs",
        }
    }

    pub fn from_name(name: &str) -> Option<Choice> {
        Choice::ALL.into_iter().find(|choice| choice.name() == name)
    }
}

/// Somewhere to type on the shelf.
///
/// A shelf with one of these has the keyboard, which is the thing the row was
/// built without: while it is focused, the keys that type or move through text
/// are the field's, `keymap-field.json` says what Up, Enter and Escape mean,
/// and other chords are still the editor's.
pub struct Field {
    pub text: String,
    pub hint: String,
    /// Take the keyboard. Set when the shelf goes up and cleared the frame the
    /// field has it, so asking for the shelf again puts the caret back in it
    /// without the field stealing every click that lands anywhere else.
    pub grab: bool,
}

/// What a long-running job that reports into a tab is *about*.
///
/// One vocabulary so there is one streaming path: `install.rs` and
/// `syntaxes.rs` both report `InstallOutput`/`InstallFinished`, and the state
/// layer finds the tab they belong to by matching this. Small and `Copy`
/// because it travels from a worker: what the job would *run* stays here, with
/// the shelf that showed it.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum Job {
    /// Installing the language server for a language.
    Server(Language),
    /// Refreshing the user's folder of Sublime syntax definitions.
    Syntaxes,
    /// Downloading LanguageTool, which has no tab.
    LanguageTool,
}

/// How a [`Button`] is drawn. Two looks, because a row of things that can be
/// pressed says two different things: *do this*, and *this is how it is*. A
/// mode in force and a box that is ticked are the second kind, and drawing
/// them as plain buttons would leave the state of the row to be guessed.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Look {
    /// A button. `on` draws it as the one in force.
    Press,
    /// A tick box with its caption beside it. `on` is whether it is ticked.
    Check,
}

/// Which of a shelf's rows a control belongs on.
///
/// A row that asks two things is drawn as two: what is looked for over what it
/// becomes, each with the buttons that act on it. A shelf with one field has
/// one row, and everything on it is `Question` — the enum is what a button
/// belongs *beside*, not a coordinate.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Row {
    Question,
    Replacement,
    /// Which files are looked in.
    Files,
    /// Boxes and nothing to type in: the rest of how and where it looks.
    Choices,
}

/// One thing that can be pressed.
///
/// A `Command`, never an `Action`: a button here is one more place a command is
/// reached from, so it is bindable to a chord and findable in the palette by
/// the same name. It also makes the button `Clone`, which is what lets the
/// frame resolve one through `&self` without taking the shelf apart.
#[derive(Clone)]
pub struct Button {
    pub caption: String,
    pub command: Command,
    pub look: Look,
    /// What the pointer is told about it, when the caption cannot say
    /// everything — where an install would land, say.
    pub hint: Option<String>,
    /// Drawn as the one in force. For a button that says which of several
    /// answers is the current one — the match modes — rather than one that
    /// does something.
    pub on: bool,
    /// Which row it is drawn on: beside the question, or beside what a match
    /// becomes. Said where the button is built, because that is where it is
    /// known — a row cannot be worked out from a command afterwards.
    pub row: Row,
}

impl Button {
    pub fn new(caption: impl Into<String>, command: Command) -> Button {
        Button {
            caption: caption.into(),
            command,
            look: Look::Press,
            hint: None,
            on: false,
            row: Row::Question,
        }
    }

    /// Drawn beside the replacement rather than beside the question: what it
    /// does is about what a match *becomes*.
    pub fn replacing(mut self) -> Button {
        self.row = Row::Replacement;
        self
    }

    /// Drawn with the boxes under the fields.
    pub fn choosing(mut self) -> Button {
        self.row = Row::Choices;
        self
    }

    /// The same thing drawn as a tick box: a question with two answers, where
    /// a button would only be able to show one of them.
    pub fn check(mut self, on: bool) -> Button {
        self.look = Look::Check;
        self.on = on;
        self
    }

    pub fn on(mut self, on: bool) -> Button {
        self.on = on;
        self
    }

    pub fn hinted(mut self, hint: impl Into<String>) -> Button {
        self.hint = Some(hint.into());
        self
    }
}

/// A row of controls about one view.
///
/// What it *says* is one sentence about what the row is for — where a search is
/// looking, what an install is about to run. A count is not that: it changes
/// while a walk runs, and a number moving beside the field being typed in is a
/// number in the wrong place, so those go to the status line like every other
/// count in the editor.
pub struct Shelf {
    pub kind: Kind,
    /// What can be typed on the row, when anything can. The question: what is
    /// being looked for.
    pub field: Option<Field>,
    /// A second field, for the one row that asks two things: what is found,
    /// and what it becomes. Separate from `field` rather than a list of them
    /// because they are not interchangeable — Enter in either runs the search,
    /// and only this one is what Replace All writes.
    pub replace: Option<Field>,
    /// The sentence on the left: what this is about, in the present tense.
    pub message: String,
    /// In the order they are drawn, the one you are most likely to want first.
    /// Never a destructive answer first — a shelf appears over what somebody
    /// was reading, and the tenth rule is about exactly that.
    pub buttons: Vec<Button>,
    /// A job is running behind this shelf.
    pub busy: bool,
    /// How far back through the searches already made the field has been
    /// walked, and what was being typed when the walk started — kept so that
    /// walking forward past the end of it gives that back rather than leaving
    /// the box holding somebody else's question. `None` while the box is
    /// showing what was typed. On the shelf and not in the history itself
    /// because it is about *this row*: two search rows on two tabs are two
    /// places in one list of questions.
    pub history: Option<(usize, String)>,
}

impl Shelf {
    /// The rows of the band, from the top. The window asks it to size the
    /// panel and the widget to split it, so there is one answer to how tall it is.
    pub fn rows(&self) -> Vec<Row> {
        let mut rows = vec![Row::Question];
        rows.extend(self.replace.is_some().then_some(Row::Replacement));
        if self.find().is_some() {
            rows.extend([Row::Files, Row::Choices]);
        }
        rows
    }

    /// The job this shelf is reporting on, when it is reporting on one. One
    /// place that knows the mapping, so a reply finds its shelf without every
    /// caller re-deriving it.
    pub fn job(&self) -> Option<Job> {
        match &self.kind {
            Kind::Job { job, .. } => Some(*job),
            _ => None,
        }
    }

    /// What its run button would run.
    pub fn plan(&self) -> Option<&Plan> {
        match &self.kind {
            Kind::Job { plan, .. } => plan.as_ref(),
            _ => None,
        }
    }

    /// The find-files question this shelf is asking, when that is what it is.
    pub fn files(&self) -> Option<&Files> {
        match &self.kind {
            Kind::Files(files) => Some(files),
            _ => None,
        }
    }

    /// The find-in-files question this shelf is asking, when that is what it
    /// is.
    pub fn find(&self) -> Option<&Find> {
        match &self.kind {
            Kind::Find(find) => Some(find),
            _ => None,
        }
    }

    /// The find-in-this-file question this shelf is asking, when that is what
    /// it is.
    pub fn buffer(&self) -> Option<&Buffer> {
        match &self.kind {
            Kind::Buffer(buffer) => Some(buffer),
            _ => None,
        }
    }

    /// What is typed in its second field, empty when it has none.
    pub fn replacement(&self) -> &str {
        self.replace.as_ref().map(|f| f.text.as_str()).unwrap_or("")
    }

    /// What is typed in its field, empty when it has none.
    pub fn query(&self) -> &str {
        self.field.as_ref().map(|f| f.text.as_str()).unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every match mode is named, the name parses back, and the names are
    /// distinct.
    ///
    /// The name goes in `session.json` and in `shelf_mode` in a keymap, both
    /// of which the user edits, so it is a word this build has to keep meaning
    /// the same thing. `ALL` is what the row is drawn from, so a mode missing
    /// from it is a mode with a name and no way to pick it.
    #[test]
    fn every_mode_is_named_and_parses_back() {
        for mode in Match::ALL {
            assert_eq!(Match::from_name(mode.name()), mode, "{}", mode.name());
            assert!(!mode.caption().is_empty());
            assert!(
                mode.name().chars().all(|c| c.is_ascii_lowercase()),
                "a name typed into a file by hand: {}",
                mode.name()
            );
        }
        let names: std::collections::HashSet<&str> = Match::ALL.iter().map(|m| m.name()).collect();
        assert_eq!(names.len(), Match::ALL.len(), "two modes answering to one name");
    }

    #[test]
    fn every_choice_is_named_and_parses_back() {
        for choice in Choice::ALL {
            assert_eq!(Choice::from_name(choice.name()), Some(choice));
        }
        assert_eq!(Choice::from_name("nothing"), None);
    }

    /// A name this build does not know reads as the plain one.
    ///
    /// The answer that can never surprise: it looks for what was typed, as
    /// typed. A hand-edited file is the one file with a right to be out of
    /// step, and the wrong word in it must not turn a search into a regex.
    #[test]
    fn an_unknown_mode_is_the_one_that_cannot_surprise() {
        assert_eq!(Match::from_name("glob"), Match::Plain);
        assert_eq!(Match::from_name(""), Match::Plain);
        assert_eq!(Match::from_name("Regex"), Match::Plain, "the name is lower case");
    }

    /// Each accessor answers for its own kind and `None` for every other.
    ///
    /// They are how a reply finds the shelf it belongs to, so one that
    /// answered for the wrong kind would hand a find-files answer to the row
    /// asking about a buffer.
    #[test]
    fn a_shelf_answers_only_for_the_kind_it_is() {
        let shelf = |kind| Shelf {
            kind,
            field: None,
            replace: None,
            message: String::new(),
            buttons: Vec::new(),
            busy: false,
            history: None,
        };
        let files = shelf(Kind::Files(Files {
            mode: Match::Fuzzy,
            case: false,
            roots: Vec::new(),
            generation: 7,
            found: 0,
            asked: Default::default(),
        }));
        assert_eq!(files.files().map(|f| f.generation), Some(7));
        assert!(files.find().is_none());
        assert!(files.buffer().is_none());
        assert!(files.job().is_none());
        assert!(files.plan().is_none());

        let buffer = shelf(Kind::Buffer(Buffer {
            how: Matching { case: true, ..Default::default() },
            preserve: false,
            origin: None,
            seeking: false,
            waiting: None,
            within: None,
            asked: None,
            replaced: false,
        }));
        assert!(buffer.buffer().is_some_and(|b| b.how.case));
        assert!(buffer.files().is_none());
        assert!(buffer.find().is_none());

        // A job with nothing safe to run has no plan, and therefore no run
        // button: a shelf never offers something it cannot do.
        let job = shelf(Kind::Job { job: Job::Syntaxes, plan: None });
        assert_eq!(job.job(), Some(Job::Syntaxes));
        assert!(job.plan().is_none());
    }

    /// A row with no field answers the empty string rather than nothing.
    ///
    /// Every caller asks what is typed and compares it; `None` would make each
    /// of them decide separately what an absent field means, which is how two
    /// of them come to disagree.
    #[test]
    fn a_row_with_no_field_has_an_empty_question() {
        let mut shelf = Shelf {
            kind: Kind::Job { job: Job::Syntaxes, plan: None },
            field: None,
            replace: None,
            message: String::new(),
            buttons: Vec::new(),
            busy: false,
            history: None,
        };
        assert_eq!(shelf.query(), "");
        assert_eq!(shelf.replacement(), "");

        shelf.field = Some(Field { text: "needle".into(), hint: String::new(), grab: false });
        assert_eq!(shelf.query(), "needle");
        assert_eq!(shelf.replacement(), "", "the second box is still not there");
    }

    /// The builders say one thing each and leave the rest alone.
    #[test]
    fn a_button_is_built_one_answer_at_a_time() {
        let plain = Button::new("Replace All", Command::ReplaceAll);
        assert_eq!(plain.look, Look::Press);
        assert!(!plain.on);
        assert!(plain.hint.is_none());

        // A tick box says both that it is one and whether it is ticked.
        let ticked = Button::new("Aa", Command::ShelfCase).check(true);
        assert_eq!(ticked.look, Look::Check);
        assert!(ticked.on);

        // `on` alone is a button drawn as the one in force — a match mode —
        // and does not turn it into a tick box.
        let current = Button::new("Fuzzy", Command::ShelfMode(Match::Fuzzy)).on(true);
        assert_eq!(current.look, Look::Press);
        assert!(current.on);

        let hinted = Button::new("Install", Command::ReplaceAll).hinted("into servers/");
        assert_eq!(hinted.hint.as_deref(), Some("into servers/"));
        assert_eq!(hinted.look, Look::Press, "a hint says nothing about the look");
    }
}
