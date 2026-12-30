//! Placing carets and selecting, by pointer and by key, and scrolling a view.

use super::*;

impl AppState {
    pub(super) fn place_cursor(&mut self, tab: TabId, pos: usize, extend: bool) {
                let len = self
                    .views
                    .get(&tab)
                    .and_then(|v| self.docs.get(v.doc))
                    .map(|d| d.len_chars())
                    .unwrap_or(0);
                if let Some(view) = self.views.get_mut(&tab) {
                    view.set_cursor(pos.min(len), extend);
                }
    }

    /// A modified click: another caret where it landed, or one fewer
    /// when it landed on a caret that is already there.
    pub(super) fn add_caret(&mut self, tab: TabId, pos: usize) {
                let len = self
                    .views
                    .get(&tab)
                    .and_then(|v| self.docs.get(v.doc))
                    .map(|d| d.len_chars())
                    .unwrap_or(0);
                if let Some(view) = self.views.get_mut(&tab) {
                    view.toggle_caret(pos.min(len));
                }
    }

    pub(super) fn select_all(&mut self, tab: TabId) {
                let len = self
                    .views
                    .get(&tab)
                    .and_then(|v| self.docs.get(v.doc))
                    .map(|d| d.len_chars())
                    .unwrap_or(0);
                if let Some(view) = self.views.get_mut(&tab) {
                    // One selection over everything: extra carets have nothing
                    // left to point at once the whole document is selected.
                    view.set_carets(vec![Caret {
                        cursor: len,
                        anchor: 0,
                        goal_col: None,
                        primary: true,
                    }]);
                }
    }

    /// The text between the selections, each stretch of it selected. With
    /// nothing selected, or everything, there is none to let go of or to take.
    pub(super) fn invert_selection(&mut self, tab: TabId) {
        let Some(view) = self.views.get(&tab) else { return };
        let Some(len) = self.docs.get(view.doc).map(|doc| doc.len_chars()) else { return };
        let selected: Vec<(usize, usize)> = view.carets().iter().filter(|caret| caret.has_selection()).map(Caret::range).collect();
        let Some(&(first, _)) = selected.first() else { return };
        let starts = std::iter::once(0).chain(selected.iter().map(|&(_, end)| end));
        let ends = selected.iter().map(|&(start, _)| start).chain([len]);
        let mut carets: Vec<Caret> = starts
            .zip(ends)
            .filter(|(start, end)| start < end)
            .map(|(start, end)| Caret { anchor: start, cursor: end, goal_col: None, primary: false })
            .collect();
        // The one before what was first selected is followed, where there is one.
        let followed = carets.iter().rposition(|caret| caret.cursor <= first).unwrap_or(0);
        let Some(caret) = carets.get_mut(followed) else { return };
        caret.primary = true;
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(carets);
        }
    }

    /// From the start of the first line touched to the start of the one
    /// after the last, so a pressed-again chord grows the selection by a
    /// line and Cut takes the terminator with it.
    pub(super) fn extend_cursor(&mut self, tab: TabId, pos: usize) {
                let len = self
                    .views
                    .get(&tab)
                    .and_then(|v| self.docs.get(v.doc))
                    .map(|d| d.len_chars())
                    .unwrap_or(0);
                if let Some(view) = self.views.get_mut(&tab) {
                    // Only the primary end moves: a drag that began as a new
                    // caret must not swallow the carets already placed.
                    let carets = view
                        .carets()
                        .iter()
                        .map(|c| {
                            if c.primary {
                                Caret {
                                    cursor: pos.min(len),
                                    ..*c
                                }
                            } else {
                                *c
                            }
                        })
                        .collect();
                    view.set_carets(carets);
                }
    }

    /// A drag down the line numbers. Which line the press was on is read
    /// back out of the caret rather than remembered anywhere: a downward
    /// selection anchors at the start of that line, an upward one at the
    /// start of the line after it, so the origin survives the drag
    /// crossing back over where it began.
    pub(super) fn extend_cursor_lines(&mut self, tab: TabId, pos: usize) {
                let carets = self.views.get(&tab).and_then(|view| {
                    let doc = self.docs.get(view.doc)?;
                    let text = &doc.text;
                    let len = doc.len_chars();
                    let last = text.len_lines().saturating_sub(1);
                    let start_of = |line: usize| text.line_to_char(line.min(last));
                    // The start of the line after, which is what takes the
                    // terminator with the line — or the end of the document,
                    // which is where the last line stops.
                    // Through the fold a line heads, for the same reason
                    // `SelectLine` goes through it: the gutter is a column of
                    // rows, and a folded block is one row.
                    let after = |line: usize| {
                        let line = view.folds.fold_at(line).unwrap_or(line);
                        if line < last {
                            text.line_to_char(line + 1)
                        } else {
                            len
                        }
                    };
                    let at = text.char_to_line(pos.min(len));
                    Some(
                        view.carets()
                            .iter()
                            .map(|caret| {
                                // Only the primary end moves: the carets a
                                // modified click placed stay where they are.
                                if !caret.primary {
                                    return *caret;
                                }
                                let anchored = text.char_to_line(caret.anchor.min(len));
                                let origin = if caret.cursor >= caret.anchor {
                                    anchored
                                } else {
                                    anchored.saturating_sub(1)
                                };
                                let (anchor, cursor) = if at >= origin {
                                    (start_of(origin), after(at))
                                } else {
                                    (after(origin), start_of(at))
                                };
                                Caret {
                                    anchor,
                                    cursor,
                                    goal_col: None,
                                    primary: true,
                                }
                            })
                            .collect::<Vec<_>>(),
                    )
                });
                if let (Some(carets), Some(view)) = (carets, self.views.get_mut(&tab)) {
                    view.set_carets(carets);
                }
    }

    /// Exactly `ExtendCursorLines`, in words instead of lines: the same
    /// "origin, then wherever the pointer is now, whole units, either
    /// direction" shape, because it is the same gesture at a different
    /// grain. What a drag out of a double click means.
    pub(super) fn extend_cursor_words(&mut self, tab: TabId, pos: usize) {
                let separators = self.settings_in(tab).word_separators.clone();
                let carets = self.views.get(&tab).and_then(|view| {
                    let doc = self.docs.get(view.doc)?;
                    let text = &doc.text;
                    let len = doc.len_chars();
                    let (at_start, at_end) = word_or_blank_at(text, pos.min(len), &separators);
                    Some(
                        view.carets()
                            .iter()
                            .map(|caret| {
                                // Only the primary end moves: the carets a
                                // modified click placed stay where they are.
                                if !caret.primary {
                                    return *caret;
                                }
                                // Where the double click landed. Dragging left,
                                // the anchor sits at the *end* of that word, so
                                // the character before it is the one inside it.
                                let anchored = if caret.cursor >= caret.anchor {
                                    caret.anchor.min(len)
                                } else {
                                    caret.anchor.min(len).saturating_sub(1)
                                };
                                let (from, to) = word_or_blank_at(text, anchored, &separators);
                                let (anchor, cursor) = if at_end >= to {
                                    (from, at_end)
                                } else {
                                    (to, at_start)
                                };
                                Caret {
                                    anchor,
                                    cursor,
                                    goal_col: None,
                                    primary: true,
                                }
                            })
                            .collect::<Vec<_>>(),
                    )
                });
                if let (Some(carets), Some(view)) = (carets, self.views.get_mut(&tab)) {
                    view.set_carets(carets);
                }
    }

    /// Pointed at a character, the word there and only there; otherwise
    /// every caret takes the word it sits in.
    pub(super) fn select_word(&mut self, tab: TabId, pos: Option<usize>, add: bool) {
                let carets = self.views.get(&tab).and_then(|view| {
                    let doc = self.docs.get(view.doc)?;
                    let pick = |pos: usize, primary: bool| {
                        let (start, end) = word_or_blank_at(&doc.text, pos, &self.settings_for(doc.syntax.as_deref()).word_separators);
                        Caret {
                            anchor: start,
                            cursor: end,
                            goal_col: None,
                            primary,
                        }
                    };
                    Some(match pos {
                        Some(pos) => added(view, add, pick(pos, true)),
                        None => view
                            .carets()
                            .iter()
                            .map(|c| pick(c.cursor, c.primary))
                            .collect(),
                    })
                });
                if let (Some(carets), Some(view)) = (carets, self.views.get_mut(&tab)) {
                    view.set_carets(carets);
                }
    }

    pub(super) fn select_line(&mut self, tab: TabId, pos: Option<usize>, add: bool) {
                let carets = self.views.get(&tab).and_then(|view| {
                    let doc = self.docs.get(view.doc)?;
                    let len = doc.len_chars();
                    // A pointed-at character means that one line; otherwise
                    // every caret grows over the lines it touches.
                    let picked = pos.map(|pos| Caret::at(pos.min(len)));
                    let carets: &[Caret] = match &picked {
                        Some(caret) => std::slice::from_ref(caret),
                        None => view.carets(),
                    };
                    let grown: Vec<Caret> = carets
                        .iter()
                        .map(|caret| {
                            let (start, end) = caret.range();
                            let first = doc.text.char_to_line(start.min(len));
                            let last = doc.text.char_to_line(end.min(len));
                            // A folded block is one row, and a row is what the
                            // user is selecting: taking its head line alone
                            // would select a signature and leave the body
                            // behind, which is the thing that goes wrong the
                            // moment the selection is cut.
                            let last = view.folds.fold_at(last).unwrap_or(last);
                            let from = doc.text.line_to_char(first);
                            // Ending at the next line's start is what makes
                            // a repeated chord take one more line each time.
                            let to = if last + 1 < doc.text.len_lines() {
                                doc.text.line_to_char(last + 1)
                            } else {
                                len
                            };
                            Caret {
                                anchor: from,
                                cursor: to,
                                goal_col: None,
                                primary: caret.primary,
                            }
                        })
                        .collect();
                    Some(match (pos, grown.first()) {
                        (Some(_), Some(one)) => added(view, add, *one),
                        _ => grown,
                    })
                });
                if let (Some(carets), Some(view)) = (carets, self.views.get_mut(&tab)) {
                    view.set_carets(carets);
                }
    }

    /// Scroll offsets are whole lines and whole columns, wherever they
    /// come from: a fractional offset is a half-drawn row, and the
    /// caret ends up a line off from where the pointer is.
    pub(super) fn scroll(&mut self, tab: TabId, dx: f32, dy: f32, w: &Workers) {
                let max = self.max_scroll_line(tab);
                let max_row = self.max_scroll_row(tab, max);
                let whole = self.whole_rows();
                // Where `dy` rows from here lands. Wrapped, that is a walk of
                // the lines it passes — the same walk the widget did to work
                // out what to ask for — and unwrapped it is the addition it
                // has always been.
                let stepped = self.stepped(tab, whole(dy));
                let mut moved = false;
                if let Some(view) = self.views.get_mut(&tab) {
                    // Where it stops is a *pair*: past the last line is the
                    // furthest row of the line it stops on, not the row the
                    // walk had reached in the line after it. The two clamped
                    // apart is a view showing rows a different line has.
                    let (mut y, row) = crate::tabs::editor::clamp_scroll(stepped, (max, max_row));
                    y = y.max(0.0);
                    let x = whole(view.scroll_x + dx).max(0.0);
                    moved = y != view.scroll_y || row != view.scroll_row || x != view.scroll_x;
                    view.scroll_y = y;
                    view.scroll_row = row;
                    view.scroll_x = x;
                    view.follow_cursor = false;
                    view.center_cursor = false;
                }
                self.scrolled(tab, moved, w);
    }

    pub(super) fn scroll_to(&mut self, tab: TabId, y: f64, x: f32, follow: bool, w: &Workers) {
                let max = self.max_scroll_line(tab);
                let max_row = self.max_scroll_row(tab, max);
                let whole = self.whole_rows();
                let at = self.at_line_position(tab, y);
                let smooth = self.settings().smooth_scrolling;
                let mut moved = false;
                if let Some(view) = self.views.get_mut(&tab) {
                    // Wrapped, `y` can be part way through a line — the rail
                    // moving through one worth a screenful — and where that
                    // lands is a row of it, clamped as a pair the way `Scroll`
                    // clamps.
                    let (y, row) = crate::tabs::editor::clamp_scroll(
                        match at {
                            // Whole rows drop the part of one, rather than round
                            // it up into a row the line may not have.
                            Some((y, row)) => (if smooth { y } else { y.floor() }, row),
                            None => (if smooth { y } else { y.round() }, 0),
                        },
                        (max, max_row),
                    );
                    let y = y.max(0.0);
                    let x = whole(x).max(0.0);
                    moved = y != view.scroll_y || x != view.scroll_x || row != view.scroll_row;
                    view.scroll_y = y;
                    view.scroll_row = row;
                    view.scroll_x = x;
                    // A scroll the user asked for is the one thing allowed to
                    // leave the caret behind; the editor's own follow keeps
                    // following. Arriving is answered either way — it happens
                    // once, and this is the scroll that did it.
                    view.follow_cursor = follow;
                    view.center_cursor = false;
                }
                self.scrolled(tab, moved, w);
    }

    /// The window changed shape: the end of the file may now be closer
    /// than the view is scrolled, so the clamp runs again.
    pub(super) fn viewport_rows(&mut self, tab: TabId, rows: usize, tail: f64, cols: usize) {
                if let Some(view) = self.views.get_mut(&tab) {
                    view.rows = rows;
                    view.tail = tail;
                    view.cols = cols;
                }
                // The window is a different shape, so a view parked inside a
                // wrapped line may now be past the end of the file.
                self.clamp_scroll(tab);
    }
}
