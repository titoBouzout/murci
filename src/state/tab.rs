//! Tabs are *views*, documents are *data*. Two tabs can show one file with
//! independent cursors, and an edit in either shows instantly in the other
//! because there is only one rope.

use crate::tabs::TabContent;

use super::document::DocId;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct TabId(pub u64);

pub struct Tab {
    pub id: TabId,
    /// An immutable descriptor. All mutable view state lives in `AppState.views`,
    /// which is what keeps the render pass a pure function.
    pub content: Box<dyn TabContent>,
}

/// Per-tab editor view state. Authoritative: mutated only through `apply`.
#[derive(Clone, Debug)]
pub struct EditorView {
    pub doc: DocId,
    /// Character index of the caret.
    pub cursor: usize,
    /// Character index of the selection anchor; equal to `cursor` when empty.
    pub anchor: usize,
    /// Remembered column for vertical movement across short lines.
    pub goal_col: Option<usize>,
    pub scroll_y: f32,
    pub scroll_x: f32,
    /// Set when the cursor moved; the next frame scrolls it into view.
    pub scroll_to_cursor: bool,
}

impl EditorView {
    pub fn new(doc: DocId) -> Self {
        EditorView {
            doc,
            cursor: 0,
            anchor: 0,
            goal_col: None,
            scroll_y: 0.0,
            scroll_x: 0.0,
            scroll_to_cursor: false,
        }
    }

    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    pub fn selection(&self) -> (usize, usize) {
        (self.cursor.min(self.anchor), self.cursor.max(self.anchor))
    }

    pub fn set_cursor(&mut self, pos: usize, extend: bool) {
        self.cursor = pos;
        if !extend {
            self.anchor = pos;
        }
        self.scroll_to_cursor = true;
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
    PageUp(usize),
    PageDown(usize),
}

/// How `EditOp::Case` rewrites the text it is given.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Case {
    Upper,
    Lower,
    Title,
}

#[derive(Clone, Debug)]
pub enum EditOp {
    Insert(String),
    Backspace,
    Delete,
    DeleteWordBack,
    Newline,
    Indent,
    Outdent,
    ToggleComment,
    DeleteSelection,
    /// Recase the selection, or the word under the caret when there is none.
    Case(Case),
    /// Whole-line operations on the lines the selection touches — the caret's
    /// line when there is no selection.
    DuplicateLines,
    DeleteLines,
    MoveLines { down: bool },
}
