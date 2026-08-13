//! The palette, drawn: a query, the rows that match it, and the picked one.
//!
//! It knows nothing about what a row is. Commands, colour schemes and whatever
//! is added next all arrive as `Row { caption, value }` and leave as the
//! `Action` the row resolves to — which is what keeps this one widget rather
//! than one per list. For the command palette that action is the very
//! `Command` a chord or a context menu entry would run, through the one
//! `to_action` that everything else goes through.
//!
//! Cost is the rows the palette was opened with — a fixed catalogue, or one
//! folder listing — scored against the query, of which at most a screenful are
//! drawn. Nothing here grows with the project, the document, or how long the
//! editor has been open.

use egui::{Id, Key, Order, Pos2, Stroke, Vec2};

use crate::state::AppState;
use crate::state::action::Action;
use crate::state::palette::Value;

/// Draw the palette over this window, if it has one up.
pub fn ui(state: &AppState, ui: &egui::Ui) -> Vec<Action> {
    let Some(palette) = state.win().palette.as_ref() else {
        return Vec::new();
    };
    let mut actions: Vec<Action> = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let rows_shown = metrics.palette_rows;

    // Score every row, keep the ones that match, best first. Bounded by the
    // rows this palette was opened with, whatever is open.
    let mut matches: Vec<(i32, usize)> = palette
        .rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| score(&palette.query, &row.caption).map(|score| (score, index)))
        .collect();
    // By score, then by the order a menu would have shown them, so an empty
    // query lists the rows as written rather than in a shuffle.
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
    let by = (down as isize - up as isize) + (page_down as isize - page_up as isize) * rows_shown as isize;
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
        match palette.kind.takes_the_query() {
            // The field *is* the answer — a line number — so there is no row
            // to run. Nothing typed yet means Enter does nothing, rather than
            // closing on a half-typed number.
            true => actions.extend(palette.kind.submit(&palette.query)),
            false => {
                if let Some((_, index)) = matches.get(selected) {
                    actions.push(palette.rows[*index].action());
                }
            }
        }
    }

    // A palette that shows you the answer applies the row under the pick as
    // soon as it is landed on: a colour scheme is judged on the file being
    // read, never on its name. Only when it is not already what is on screen —
    // otherwise this is a scheme loaded and every window of highlights
    // recoloured, once a frame, for as long as the palette is up.
    if let Some(preview) = palette.preview.as_ref()
        && let Some((_, index)) = matches.get(selected)
        && let Value::Scheme(name) = &palette.rows[*index].value
        && preview.showing != *name
    {
        actions.push(Action::PreviewSyntaxColors(name.clone()));
    }

    // How tall it stands: the rows it can show, never the rows it has. Worked
    // out here rather than left to the scroll area to shrink to its content,
    // because that shrinks to the content of the frame *before* — so a palette
    // that had been narrowed to two matches and was then repopulated (picking
    // Syntax Colours from it, say) stayed two rows tall, and stayed that way
    // until something else asked for a repaint. Deterministic beats a frame
    // behind.
    let shown = matches.len().min(rows_shown);
    let screen = ui.ctx().content_rect();
    let width = metrics.palette_width.min(screen.width() - 16.0);
    let pos = Pos2::new(
        screen.center().x - width * 0.5,
        screen.top() + (screen.height() * 0.12).min(120.0),
    );

    egui::Area::new(Id::new(("palette", state.win().id.0)))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .constrain_to(screen)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(theme.chrome)
                // The hairline every other piece of chrome is edged with. The
                // accent belongs to the row in force, and a box drawn in it as
                // well is the accent saying two things at once.
                .stroke(Stroke::new(metrics.border, theme.border))
                .corner_radius(metrics.rounding(metrics.palette_row_rounding))
                .inner_margin(metrics.palette_padding)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 4],
                    blur: 12,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(120),
                })
                .show(ui, |ui| {
                    ui.set_min_width(width);
                    ui.set_max_width(width);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    let mut query = palette.query.clone();
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut query)
                            .desired_width(f32::INFINITY)
                            .font(egui::FontId::proportional(state.ui_font_size()))
                            .hint_text(palette.kind.hint()),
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

                    ui.add_space(metrics.palette_padding.top);
                    // "Nothing by that name" is an answer about a list. A field
                    // that has no list has nothing to say when it is empty.
                    if matches.is_empty() && !palette.kind.takes_the_query() {
                        ui.label(
                            egui::RichText::new("nothing by that name")
                                .size(state.ui_font_size())
                                .color(theme.text_dim),
                        );
                    }
                    // The list scrolls, and it is `show_rows` that scrolls it:
                    // the bar says how much more there is and the wheel reaches
                    // it, while the rows actually built are the ones inside the
                    // viewport. A `ScrollArea` that laid out all forty matches
                    // to show twelve would be a list whose cost is the
                    // catalogue rather than the screen.
                    //
                    // The keyboard still leads. The pick moves with the arrows,
                    // and a pick that has moved off screen drags the viewport
                    // the shortest distance that shows it — but only on the
                    // frame it moved, so the wheel is free to look elsewhere
                    // without being yanked back.
                    let row_h = metrics.palette_row_height;
                    let pitch = row_h + ui.spacing().item_spacing.y;
                    let view_h = (shown as f32 * pitch - ui.spacing().item_spacing.y).max(0.0);
                    let content_h =
                        (matches.len() as f32 * pitch - ui.spacing().item_spacing.y).max(0.0);
                    let (at, drawn_for) =
                        (ui.id().with("palette_scroll"), ui.id().with("palette_pick"));
                    // Named rather than left to the running count of widgets
                    // above it: that count changes the moment "nothing by that
                    // name" is drawn, and a scroll area whose id moves is a
                    // scroll area that has forgotten where it was.
                    let mut area = egui::ScrollArea::vertical()
                        .id_salt("palette_rows")
                        .max_height(view_h)
                        .auto_shrink([false, false]);
                    if ui.data(|d| d.get_temp::<usize>(drawn_for)) != Some(selected) {
                        let mut offset = ui.data(|d| d.get_temp::<f32>(at)).unwrap_or(0.0);
                        let top = selected as f32 * pitch;
                        if top < offset {
                            offset = top;
                        } else if top + row_h > offset + view_h {
                            offset = top + row_h - view_h;
                        }
                        // The offset left behind belongs to whatever list was
                        // in it last, which may have been ten times longer.
                        area = area.vertical_scroll_offset(
                            offset.clamp(0.0, (content_h - view_h).max(0.0)),
                        );
                    }
                    let out = area.show_rows(ui, row_h, matches.len(), |ui, rows| {
                    for (row, (_, index)) in matches
                        .iter()
                        .enumerate()
                        .skip(rows.start)
                        .take(rows.len())
                    {
                        let (rect, response) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), row_h),
                            egui::Sense::click(),
                        );
                        let picked = row == selected;
                        let rounding = metrics.rounding(metrics.palette_row_rounding);
                        if picked {
                            ui.painter().rect_filled(rect, rounding, theme.selection);
                        } else if response.hovered() {
                            ui.painter().rect_filled(rect, rounding, theme.chrome_active);
                        }
                        // A symbol row wears the mark of what it is, in the
                        // colour that kind of thing is drawn in the file it
                        // came from. Every other kind of row is a name and
                        // nothing else — a column of forty identical icons is
                        // a column of nothing.
                        let row = &palette.rows[*index];
                        let mut left = rect.left_center()
                            + Vec2::new(
                                metrics.row_padding.left
                                    + 2.0
                                    + row.depth.min(8) as f32 * metrics.row_indent,
                                0.0,
                            );
                        if let Some(kind) = row.symbol {
                            let (glyph, scope) = crate::ui::icon::symbol(kind);
                            ui.painter().text(
                                left + Vec2::new(metrics.palette_icon_width * 0.5, 0.0),
                                egui::Align2::CENTER_CENTER,
                                glyph,
                                egui::FontId::proportional(metrics.icon_size),
                                state.syntax().of_named(scope).unwrap_or(theme.text),
                            );
                            left.x += metrics.palette_icon_width + 4.0;
                        }
                        // The caption, in the editor's own text size — and
                        // whatever of it is a prefix in the dim, so three
                        // hundred rows that all begin `ST: ` do not pull the
                        // eye off the names. One laid-out run, like a menu row,
                        // rather than two pieces of text with a gap of their
                        // own between them.
                        let font = egui::FontId::proportional(state.ui_font_size());
                        let text = if picked { theme.text } else { theme.text_dim };
                        let mut job = egui::text::LayoutJob::default();
                        let mut run = |part: &str, color| {
                            job.append(
                                part,
                                0.0,
                                egui::TextFormat {
                                    font_id: font.clone(),
                                    color,
                                    ..Default::default()
                                },
                            );
                        };
                        let split = row
                            .caption
                            .char_indices()
                            .nth(row.prefix)
                            .map_or(row.caption.len(), |(at, _)| at);
                        if split > 0 {
                            run(&row.caption[..split], theme.text_dim);
                        }
                        run(&row.caption[split..], text);
                        let galley = ui.painter().layout_job(job);
                        ui.painter().galley(
                            egui::pos2(left.x, left.y - galley.size().y * 0.5),
                            galley,
                            text,
                        );
                        if response.clicked() {
                            actions.push(palette.rows[*index].action());
                        }
                    }
                    });
                    // Where the list is now, for the next frame to measure a
                    // moved pick against, and the pick it was drawn for.
                    ui.data_mut(|d| {
                        d.insert_temp(at, out.state.offset.y);
                        d.insert_temp(drawn_for, selected);
                    });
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
pub(super) fn score(query: &str, text: &str) -> Option<i32> {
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
    use crate::keymap::Command;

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
