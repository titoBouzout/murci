//! The command palette's state: a query and which row is picked.
//!
//! Deliberately nothing else. What the rows *are* is `Command::catalogue()`,
//! which is a constant, and which of them match is a pure function of the
//! query — so there is no filtered list to keep in step with anything, and no
//! way for what is on screen to disagree with what Enter will run.
//!
//! It lives in `Window` because a palette is opened over a window, and two
//! windows may each have one up with different half-typed queries in them.

pub struct Palette {
    /// What has been typed. Empty when it has just been opened.
    pub query: String,
    /// Which of the *matching* rows is picked, counted from the top of the
    /// matches rather than of the catalogue: what moves when you press Down.
    pub selected: usize,
}

impl Palette {
    /// Opened at a row: the last command run from the palette, so pressing the
    /// chord twice repeats what you did last time. `selected` is an index into
    /// the matches, and with an empty query every row matches, so the two
    /// numbers are the same one at this moment.
    pub fn at(selected: usize) -> Palette {
        Palette {
            query: String::new(),
            selected,
        }
    }
}
