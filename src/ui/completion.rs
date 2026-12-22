//! The list of what could be typed here, drawn.
//!
//! It hangs off the first character of the word being typed, the way a popup
//! hangs off the character it was asked about, so the names stand directly
//! under what is being typed towards them. It never takes the keyboard: the
//! way to narrow this list is to carry on typing into the document, and a
//! widget that took the focus to offer that would be a widget you had to leave
//! before you could type. The keys that *are* its own — the arrows, Enter,
//! Tab, Escape — reach it as commands, resolved against
//! [`crate::state::AppState::completions`] and therefore bound in
//! `keymap.json` like everything else.
//!
//! Cost is the rows on screen. `show_rows` builds those and no others, so a
//! two-thousand-row answer from rust-analyzer draws the ten that are visible,
//! and the widest row is measured over the same ten — the box never walks the
//! answer to find out how wide it should be. What it does keep is a high-water
//! mark: having grown to fit a name, it does not give the width back when that
//! name scrolls away, so a wheel through a long list widens the box a few times
//! and then leaves it alone instead of breathing in and out under the pointer.
//! The mark belongs to the filtered list, so the next keystroke measures a new
//! one from nothing. A name longer than the box is cut with an ellipsis rather
//! than wrapped, because a name is one word.

use egui::{Id, Order, Pos2, Stroke, Vec2};

use crate::state::action::Action;
use crate::state::AppState;
use crate::state::tab::TabId;

/// Draw the list `view` has up, anchored under the character it starts at.
///
/// `anchor` is the bottom-left of that character, exactly as a popup's is, and
/// `row_h` is the height of a row of *text* — what the box has to clear to
/// stand above the line instead of on top of it when there is no room below.
pub fn show(state: &AppState, ui: &egui::Ui, view: TabId, anchor: Pos2, row_h: f32) -> Vec<Action> {
    let Some(session) = state.completions().filter(|s| s.view == view) else {
        return Vec::new();
    };
    let mut actions: Vec<Action> = Vec::new();
    let theme = state.theme();
    let m = &theme.metrics;
    let font = egui::FontId::proportional(state.ui_font_size());
    let mono = egui::FontId::monospace(state.ui_font_size());

    let shown = session.shown.len().min(m.completion_rows);
    let row_height = m.completion_row_height;
    let pitch = row_height + ui.spacing().item_spacing.y;
    let view_h = (shown as f32 * pitch - ui.spacing().item_spacing.y).max(0.0);
    let content_h = (session.shown.len() as f32 * pitch - ui.spacing().item_spacing.y).max(0.0);

    // The mark of what kind of thing a row is costs a column; a list read as a
    // list of words does without it and starts the names at the edge.
    let icons = state.settings().completion_icons;
    let icon_w = match icons {
        true => m.completion_icon_width + 4.0,
        false => 0.0,
    };
    let gap = m.item_spacing * 2.0;

    // Where the list is scrolled to, decided here rather than inside the
    // scroll area, because the width and the two columns are measured over the
    // rows that offset shows. The pick leads on the frame it moved — it is
    // what the keyboard just did, while the stored offset is last frame's —
    // and the wheel leads on every other frame, so scrolling to a name wider
    // than the box widens the box instead of painting the name past its edge.
    let base = Id::unique(("completion", state.win().id.0));
    let at = base.with("scroll");
    let drawn_for = base.with("pick");
    let pick = (session.selected, session.shown.len());
    let moved = ui.ctx().data(|d| d.get_temp::<(usize, usize)>(drawn_for)) != Some(pick);
    let max_off = (content_h - view_h).max(0.0);
    let stored = ui.ctx().data(|d| d.get_temp::<f32>(at)).unwrap_or(0.0);
    let offset = match moved {
        true => {
            let mut offset = stored;
            let top = session.selected as f32 * pitch;
            if top < offset {
                offset = top;
            } else if top + row_height > offset + view_h {
                offset = top + row_height - view_h;
            }
            offset
        }
        false => stored,
    }
    .clamp(0.0, max_off);
    // Everything the box shows, the partly visible row at either end included.
    let first = (offset / pitch).floor().max(0.0) as usize;
    let last = (((offset + view_h) / pitch).ceil() as usize + 1).min(session.shown.len());

    // How wide the box wants to be, and where its second column starts: the
    // widest name and the widest detail of the rows that can be seen, never of
    // the rows there are. One column for each, so the details line up with one
    // another instead of each starting wherever its own name ended.
    let measure = |text: &str, font: &egui::FontId| {
        ui.ctx().fonts_mut(|f| {
            text.chars()
                .map(|c| f.glyph_width(font, c))
                .sum::<f32>()
        })
    };
    let mut label_w: f32 = 0.0;
    let mut detail_w: f32 = 0.0;
    for index in session.shown.iter().take(last).skip(first) {
        let Some(item) = session.items.get(*index as usize) else {
            continue;
        };
        label_w = label_w.max(measure(&item.label, &font) + measure(&item.suffix, &font));
        if !item.detail.is_empty() {
            detail_w = detail_w.max(measure(&item.detail, &mono));
        }
    }
    // Wider is remembered, never given back. Rows are measured as they come on
    // screen, so the only way the box can learn of a longer name is to be
    // scrolled to it — and one that shrank again on scrolling past would twitch
    // at every notch of the wheel, which is movement the eye follows for
    // nothing. The mark is filed under the list it was measured over: a
    // keystroke refilters, and a narrower list is measured afresh rather than
    // held open at the width the wider one earned.
    let mark = base.with("widths");
    let list = (session.version, session.at, session.shown.len());
    type Mark = ((u64, usize, usize), f32, f32);
    if let Some((was, label, detail)) = ui.ctx().data(|d| d.get_temp::<Mark>(mark))
        && was == list
    {
        label_w = label_w.max(label);
        detail_w = detail_w.max(detail);
    }
    ui.ctx()
        .data_mut(|d| d.insert_temp::<Mark>(mark, (list, label_w, detail_w)));

    let inner = m.completion_padding.horizontal() * 2.0;
    let wanted = icon_w + label_w + if detail_w > 0.0 { gap + detail_w } else { 0.0 };
    let width =
        (wanted + inner).clamp(m.completion_icon_width * 4.0, m.completion_max_width);
    // What the two columns get when the box hit its ceiling: the name first —
    // it is what is being typed towards — and the detail keeps at most a third
    // of the room, cut with an ellipsis like the name.
    let room = (width - inner - icon_w).max(0.0);
    let label_col = match detail_w > 0.0 {
        true if label_w + gap + detail_w > room => {
            (room - gap - detail_w.min(room * 0.35)).max(0.0)
        }
        true => label_w,
        false => room,
    };

    // Where it stands. Under the word by default, and above it when the word
    // is near the bottom of the screen — the list must never cover the line
    // being typed, which is the one line the user is looking at.
    let screen = ui.ctx().content_rect();
    let height = view_h + m.completion_padding.vertical() * 2.0 + m.border * 2.0;
    let below = anchor.y + height <= screen.bottom() - m.popup_margin;
    let y = match below {
        true => anchor.y,
        // Above the character: the anchor is under it, so back over the row
        // it is on and then the height of the box.
        false => (anchor.y - row_h - height).max(screen.top() + m.popup_margin),
    };
    let x = anchor
        .x
        .min(screen.right() - width - m.popup_margin)
        .max(screen.left() + m.popup_margin);

    egui::Area::new(base)
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .constrain_to(screen)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(theme.chrome)
                .stroke(Stroke::new(m.border, theme.border))
                .corner_radius(m.rounding(m.palette_row_rounding))
                .inner_margin(m.completion_padding)
                .shadow(crate::ui::shadow(m))
                .show(ui, |ui| {
                    ui.set_min_width(width);
                    ui.set_max_width(width);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    let mut area = egui::ScrollArea::vertical()
                        .id_salt("completion_rows")
                        .max_height(view_h)
                        // Both ends of the height, for the reason the palette
                        // gives: an `Area` offers the room it was measured at
                        // last frame, so a list that has just been narrowed to
                        // two rows would hold the next one to two rows for
                        // ever.
                        .min_scrolled_height(view_h)
                        .auto_shrink([false, false]);
                    // The pick drags the viewport the shortest way that shows
                    // it — but only on the frame it moved, so the wheel is
                    // free to look elsewhere without being yanked back. Where
                    // that is was worked out above, with the columns.
                    if moved {
                        area = area.vertical_scroll_offset(offset);
                    }
                    let out = area.show_rows(ui, row_height, session.shown.len(), |ui, rows| {
                        for row in rows.clone() {
                            let Some(item) = session
                                .shown
                                .get(row)
                                .and_then(|index| session.items.get(*index as usize))
                            else {
                                continue;
                            };
                            let (rect, response) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), row_height),
                                egui::Sense::click(),
                            );
                            let picked = row == session.selected;
                            let rounding = m.rounding(m.palette_row_rounding);
                            if picked {
                                ui.painter().rect_filled(rect, rounding, theme.selection);
                            } else if response.hovered() {
                                ui.painter().rect_filled(rect, rounding, theme.chrome_active);
                            }
                            // The mark of what kind of thing it is, in the
                            // colour that kind is drawn in the file it came
                            // from — so the list reads the way the code does,
                            // and picking another scheme moves both.
                            let left = rect.left_center() + Vec2::new(m.completion_padding.left, 0.0);
                            if icons {
                                let (glyph, scope) = crate::ui::icon::completion(item.kind);
                                if !glyph.is_empty() {
                                    ui.painter().text(
                                        left + Vec2::new(m.completion_icon_width * 0.5, 0.0),
                                        egui::Align2::CENTER_CENTER,
                                        glyph,
                                        egui::FontId::proportional(m.icon_size),
                                        state.scheme().of_named(scope).unwrap_or(theme.text),
                                    );
                                }
                            }
                            let text = match picked {
                                true => theme.text,
                                false => theme.text_dim,
                            };
                            let name_x = left.x + icon_w;
                            let detail_x = name_x + label_col + gap;
                            let right = rect.right() - m.completion_padding.right;
                            // A name is one word, so it is cut with an
                            // ellipsis rather than wrapped — and cut at its
                            // column, not at the edge of the box, so the
                            // details after them all start in the same place.
                            let room = match item.detail.is_empty() {
                                true => (right - name_x).max(0.0),
                                false => label_col,
                            };
                            // Struck through where the server says the thing
                            // exists but should not be used: it is still worth
                            // offering — it is what the code being read calls
                            // it — and worth saying so on the row.
                            let mut job = egui::text::LayoutJob::simple_singleline(
                                item.label.clone(),
                                font.clone(),
                                text,
                            );
                            if item.deprecated {
                                for section in &mut job.sections {
                                    section.format.strikethrough =
                                        Stroke::new(m.border, theme.text_dim);
                                }
                            }
                            // What it takes, or where it would come from.
                            let plain = egui::TextFormat::simple(font.clone(), theme.text_dim);
                            job.append(&item.suffix.replace('\n', " "), 0.0, plain);
                            cut(&mut job, room);
                            let galley = ui.painter().layout_job(job);
                            ui.painter().galley(
                                Pos2::new(name_x, rect.center().y - galley.size().y * 0.5),
                                galley,
                                text,
                            );
                            // The server's one line about it — a signature, a
                            // type — in its own column, dim, and cut off at
                            // the edge of the box rather than pushing the name
                            // out. In the monospace face because it is code.
                            if !item.detail.is_empty() && right - detail_x > gap {
                                let mut job = egui::text::LayoutJob::simple_singleline(
                                    item.detail.clone(),
                                    mono.clone(),
                                    theme.text_dim,
                                );
                                cut(&mut job, right - detail_x);
                                let detail = ui.painter().layout_job(job);
                                ui.painter().galley(
                                    Pos2::new(
                                        detail_x,
                                        rect.center().y - detail.size().y * 0.5,
                                    ),
                                    detail,
                                    theme.text_dim,
                                );
                            }
                            if response.clicked() {
                                actions.push(Action::AcceptCompletion { index: Some(row) });
                            }
                        }
                    });
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(at, out.state.clamped_offset().y);
                        d.insert_temp(drawn_for, pick);
                    });
                });
        });
    actions
}

/// One line, ending in an ellipsis where it does not fit.
///
/// Wrapping is never the answer here: a name is one word and a signature is
/// one line, so a box that broke either in half would be a list of halves.
fn cut(job: &mut egui::text::LayoutJob, width: f32) {
    job.wrap.max_width = width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
}
