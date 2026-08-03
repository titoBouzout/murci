//! The command palette: every command by name, fuzzily searched.
//!
//! This is the menu bar's replacement, and a better one for the same reason
//! menus are data here — a command is a name, and names are what you can
//! search. Nothing in it is a special case: each row resolves the very
//! `Command` a chord or a context menu entry would, through the one
//! `to_action` that everything else goes through.
//!
//! Cost is the catalogue, which is a constant: a hundred-odd rows scored
//! against the query, of which at most a screenful are drawn. Nothing here
//! grows with the project, the document, or how long the editor has been open.

use egui::{Align, Id, Key, Layout, Order, Pos2, Stroke, Vec2};

use crate::keymap::Command;
use crate::state::action::Action;
use crate::state::AppState;

/// How many matches are on screen at once. A palette is a way to *find* a
/// command, not a document to read: past a dozen rows you are searching with
/// your eyes instead of with the query.
const ROWS: usize = 12;
const WIDTH: f32 = 560.0;
const ROW_H: f32 = 22.0;

/// Draw the palette over this window, if it has one up.
pub fn ui(state: &AppState, ui: &egui::Ui) -> Vec<Action> {
    let Some(palette) = state.win().palette.as_ref() else {
        return Vec::new();
    };
    let mut actions: Vec<Action> = Vec::new();
    let theme = &state.theme;

    // Score every row, keep the ones that match, best first. Constant work:
    // the catalogue is a fixed list, whatever is open.
    let catalogue = Command::catalogue();
    let mut matches: Vec<(i32, usize)> = catalogue
        .iter()
        .enumerate()
        .filter_map(|(index, (caption, _))| {
            score(&palette.query, caption).map(|score| (score, index))
        })
        .collect();
    // By score, then by the order a menu would have shown them, so an empty
    // query lists the catalogue as written rather than in a shuffle.
    matches.sort_by_key(|(score, index)| (-score, *index));
    let selected = palette.selected.min(matches.len().saturating_sub(1));

    // Keys first, so Enter runs the row rather than reaching the text field.
    let (up, down, enter, escape, page_up, page_down) = ui.ctx().input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
            i.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
            i.consume_key(egui::Modifiers::NONE, Key::Enter),
            i.consume_key(egui::Modifiers::NONE, Key::Escape),
            i.consume_key(egui::Modifiers::NONE, Key::PageUp),
            i.consume_key(egui::Modifiers::NONE, Key::PageDown),
        )
    });
    let by = (down as isize - up as isize)
        + (page_down as isize - page_up as isize) * ROWS as isize;
    if by != 0 {
        actions.push(Action::MovePaletteSelection {
            by,
            count: matches.len(),
        });
    }
    if escape {
        actions.push(Action::ClosePalette);
    }
    if enter {
        if let Some((_, index)) = matches.get(selected) {
            actions.push(Action::RunCommand(catalogue[*index].1.clone()));
        }
    }

    // The window of rows around the pick — the same rule the editor draws by:
    // what is on screen, never the whole list.
    let first = selected.saturating_sub(ROWS - 1).min(
        matches.len().saturating_sub(ROWS).max(0),
    );
    let shown = matches.len().min(ROWS);

    let screen = ui.ctx().content_rect();
    let size = Vec2::new(
        WIDTH.min(screen.width() - 16.0),
        28.0 + shown as f32 * ROW_H + 12.0,
    );
    let pos = Pos2::new(
        screen.center().x - size.x * 0.5,
        screen.top() + (screen.height() * 0.12).min(120.0),
    );

    egui::Area::new(Id::new(("palette", state.win().id.0)))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .constrain_to(screen)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(theme.chrome)
                .stroke(Stroke::new(1.0, theme.accent))
                .inner_margin(egui::Margin::same(6))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 4],
                    blur: 12,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(120),
                })
                .show(ui, |ui| {
                    ui.set_min_width(size.x);
                    ui.set_max_width(size.x);
                    let mut query = palette.query.clone();
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut query)
                            .desired_width(f32::INFINITY)
                            .hint_text("run a command"),
                    );
                    // While it is up it has the keyboard — there is nothing
                    // else in it to type into, and a palette you have to click
                    // before you can type is a palette that wasted the chord.
                    if !edit.has_focus() {
                        edit.request_focus();
                    }
                    if query != palette.query {
                        actions.push(Action::SetPaletteQuery(query));
                    }

                    ui.add_space(4.0);
                    if matches.is_empty() {
                        ui.label(
                            egui::RichText::new("no command by that name")
                                .size(11.0)
                                .color(theme.text_dim),
                        );
                    }
                    for (row, (_, index)) in
                        matches.iter().enumerate().skip(first).take(ROWS)
                    {
                        let (rect, response) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), ROW_H),
                            egui::Sense::click(),
                        );
                        let picked = row == selected;
                        if picked {
                            ui.painter().rect_filled(
                                rect,
                                3.0,
                                theme.selection,
                            );
                        } else if response.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                3.0,
                                theme.chrome_active,
                            );
                        }
                        ui.painter().text(
                            rect.left_center() + Vec2::new(6.0, 0.0),
                            egui::Align2::LEFT_CENTER,
                            &catalogue[*index].0,
                            egui::FontId::proportional(13.0),
                            if picked { theme.text } else { theme.text_dim },
                        );
                        if response.clicked() {
                            actions.push(Action::RunCommand(
                                catalogue[*index].1.clone(),
                            ));
                        }
                    }
                    // How much of the list is not on screen, so a query that
                    // matched forty things says so rather than looking like it
                    // matched twelve.
                    if matches.len() > shown {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} more",
                                    matches.len() - shown
                                ))
                                .size(10.0)
                                .color(theme.text_dim),
                            );
                        });
                    }
                });
        });

    // A click anywhere else puts it away: it is over the window, not part of
    // it, and clicking past something you opened means you are done with it.
    if ui.ctx().input(|i| i.pointer.any_pressed()) {
        let inside = ui
            .ctx()
            .memory(|mem| mem.area_rect(Id::new(("palette", state.win().id.0))))
            .zip(ui.ctx().pointer_latest_pos())
            .map(|(rect, pos)| rect.contains(pos))
            .unwrap_or(false);
        if !inside {
            actions.push(Action::ClosePalette);
        }
    }

    actions
}

/// How well `query` matches `text`, or `None` when it does not.
///
/// A subsequence match, case-insensitively: the letters of the query in order,
/// not necessarily together. Runs of adjacent characters and matches at the
/// start of a word score higher, which is what makes "sav as" find "Save As…"
/// ahead of "Show Search Panel". Cost is the length of one caption, and there
/// is a fixed number of captions.
fn score(query: &str, text: &str) -> Option<i32> {
    if query.trim().is_empty() {
        return Some(0);
    }
    let mut score = 0;
    let mut chars = text.chars().enumerate().peekable();
    let mut previous_end: Option<usize> = None;
    for wanted in query.chars().filter(|c| !c.is_whitespace()) {
        let wanted = wanted.to_ascii_lowercase();
        loop {
            let (at, ch) = chars.next()?;
            if ch.to_ascii_lowercase() != wanted {
                continue;
            }
            // Adjacent to the last match, or at the start of a word: both mean
            // the query is tracking the name rather than picking letters out
            // of it.
            if previous_end == Some(at) {
                score += 8;
            }
            let starts_word = at == 0
                || text
                    .chars()
                    .nth(at - 1)
                    .is_some_and(|p| p == ' ' || p == '_' || p == ':');
            if starts_word {
                score += 6;
            }
            score += 1;
            previous_end = Some(at + 1);
            break;
        }
    }
    // A short name matched by the same query is the better answer: "Cut" over
    // "Close Other Tabs" for "cut".
    Some(score - (text.chars().count() as i32) / 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty query lists everything, in the order the catalogue is written.
    #[test]
    fn an_empty_query_matches_the_whole_catalogue() {
        for (caption, _) in Command::catalogue() {
            assert_eq!(score("", &caption), Some(0), "{caption}");
        }
    }

    /// The point of fuzzy: what you type is what you would say out loud, and
    /// the thing you meant comes first.
    #[test]
    fn the_obvious_query_finds_the_obvious_command() {
        let best = |query: &str| -> String {
            let catalogue = Command::catalogue();
            let mut matches: Vec<(i32, usize)> = catalogue
                .iter()
                .enumerate()
                .filter_map(|(i, (caption, _))| score(query, caption).map(|s| (s, i)))
                .collect();
            matches.sort_by_key(|(s, i)| (-s, *i));
            catalogue[matches[0].1].0.clone()
        };
        assert_eq!(best("save as"), "Save As…");
        assert_eq!(best("wordwrap"), "Toggle Word Wrap");
        assert_eq!(best("newwin"), "New Window");
        assert_eq!(best("restore"), "Restore Default Config…");
        // Letters in the wrong order are not a match at all.
        assert!(score("zqx", "Save As…").is_none());
    }
}
