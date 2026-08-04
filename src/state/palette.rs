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

/// Which question this palette is asking.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Kind {
    Command,
    ColorScheme,
    Folder,
}

impl Kind {
    /// What the empty text field says it wants.
    pub fn hint(self) -> &'static str {
        match self {
            Kind::Command => "run a command",
            Kind::ColorScheme => "pick a colour scheme",
            Kind::Folder => "open a folder you have worked in",
        }
    }
}

/// One offer: what it is called, and what picking it does.
pub struct Row {
    pub caption: String,
    pub value: Value,
}

pub enum Value {
    Command(Command),
    /// The name a scheme is stored under, which is not always its caption —
    /// the user's are shown `user: name` and stored as `name`.
    Scheme(String),
    /// A folder out of `folders.json` — every root this editor has ever been
    /// pointed at. Picking one shows it beside the roots already there rather
    /// than replacing them, which is what *Promote* means everywhere else.
    Folder(std::path::PathBuf),
}

impl Row {
    pub fn action(&self) -> Action {
        match &self.value {
            Value::Command(command) => Action::RunCommand(command.clone()),
            Value::Scheme(name) => Action::SetColorScheme(name.clone()),
            Value::Folder(path) => Action::AddTreeRoot(path.clone()),
        }
    }
}

pub struct Palette {
    pub kind: Kind,
    /// Everything it can offer, built when it was opened. Bounded by the
    /// catalogue or by one folder listing — never by the project.
    pub rows: Vec<Row>,
    /// What has been typed. Empty when it has just been opened.
    pub query: String,
    /// Which of the *matching* rows is picked, counted from the top of the
    /// matches rather than of the rows: what moves when you press Down.
    pub selected: usize,
}

impl Palette {
    /// Every command by name, opened at a row: the last command run from the
    /// palette, so pressing the chord twice repeats what you did last time.
    /// `selected` is an index into the matches, and with an empty query every
    /// row matches, so the two numbers are the same one at this moment.
    pub fn commands(last: Option<&Command>) -> Palette {
        let rows: Vec<Row> = Command::catalogue()
            .into_iter()
            .map(|(caption, command)| Row {
                caption,
                value: Value::Command(command),
            })
            .collect();
        let selected = last
            .and_then(|last| {
                rows.iter().position(|row| match &row.value {
                    Value::Command(command) => command == last,
                    _ => false,
                })
            })
            .unwrap_or(0);
        Palette {
            kind: Kind::Command,
            rows,
            query: String::new(),
            selected,
        }
    }

    /// Every colour scheme there is, opened at the one in force — so the chord
    /// and Escape leave you exactly where you were.
    pub fn color_schemes(current: &str) -> Palette {
        let rows: Vec<Row> = crate::user::schemes::list()
            .into_iter()
            .map(|entry| Row {
                caption: entry.caption,
                value: Value::Scheme(entry.name),
            })
            .collect();
        let selected = rows
            .iter()
            .position(|row| matches!(&row.value, Value::Scheme(name) if name == current))
            .unwrap_or(0);
        Palette {
            kind: Kind::ColorScheme,
            rows,
            query: String::new(),
            selected,
        }
    }

    /// Every folder this editor has ever been opened on, from `folders.json`.
    ///
    /// The list the sidebar used to hang off a button of its own; it is a list
    /// of names, so it belongs in the thing that finds names. Bounded by the
    /// file, which is a list of places you work rather than a listing of disk.
    pub fn folders(folders: &[std::path::PathBuf]) -> Palette {
        let rows: Vec<Row> = folders
            .iter()
            .map(|path| Row {
                caption: path.display().to_string(),
                value: Value::Folder(path.clone()),
            })
            .collect();
        Palette {
            kind: Kind::Folder,
            rows,
            query: String::new(),
            selected: 0,
        }
    }
}

