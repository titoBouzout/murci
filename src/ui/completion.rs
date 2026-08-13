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
//! two-thousand-row answer from rust-analyzer draws the ten that are visible;
//! the widest row is measured over the same ten, so the box neither walks the
//! answer nor jumps about as the list is scrolled — a name longer than the box
//! is cut with an ellipsis rather than wrapped, because a name is one word.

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

    // How wide the box wants to be: the widest of the rows that can be seen,
    // never of the rows there are. Which rows those are is the *pick*, not the
    // scroll offset — the offset is last frame's and would make the width a
    // frame late, while the pick is what the keyboard just moved.
    let first = session
        .selected
        .saturating_sub(shown.saturating_sub(1))
        .min(session.shown.len().saturating_sub(shown));
    let measure = |text: &str, font: &egui::FontId| {
        ui.ctx().fonts_mut(|f| {
            text.chars()
                .map(|c| f.glyph_width(font, c))
                .sum::<f32>()
        })
    };
    let mut widest: f32 = 0.0;
    for index in session.shown.iter().skip(first).take(shown) {
        let Some(item) = session.items.get(*index as usize) else {
            continue;
        };
        let mut width = measure(&item.label, &font);
        if !item.detail.is_empty() {
            width += m.item_spacing * 2.0 + measure(&item.detail, &mono);
        }
        widest = widest.max(width);
    }
    let width = (widest + m.completion_icon_width + 4.0 + m.completion_padding.horizontal() * 2.0)
        .clamp(m.completion_icon_width * 4.0, m.completion_max_width);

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

    egui::Area::new(Id::new(("completion", state.win().id.0)))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(x, y))
        .constrain_to(screen)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(theme.chrome)
                .stroke(Stroke::new(m.border, theme.border))
                .corner_radius(m.rounding(m.palette_row_rounding))
                .inner_margin(m.completion_padding)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 4],
                    blur: 12,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(120),
                })
                .show(ui, |ui| {
                    ui.set_min_width(width);
                    ui.set_max_width(width);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    let at = ui.id().with("completion_scroll");
                    let drawn_for = ui.id().with("completion_pick");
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
                    // The pick leads, and drags the viewport the shortest way
                    // that shows it — but only on the frame it moved, so the
                    // wheel is free to look elsewhere without being yanked
                    // back. The list it is a position in counts too: a list
                    // that was replaced by a shorter one is scrolled to a row
                    // that has moved.
                    let pick = (session.selected, session.shown.len());
                    if ui.data(|d| d.get_temp::<(usize, usize)>(drawn_for)) != Some(pick) {
                        let mut offset = ui.data(|d| d.get_temp::<f32>(at)).unwrap_or(0.0);
                        let top = session.selected as f32 * pitch;
                        if top < offset {
                            offset = top;
                        } else if top + row_height > offset + view_h {
                            offset = top + row_height - view_h;
                        }
                        area = area.vertical_scroll_offset(
                            offset.clamp(0.0, (content_h - view_h).max(0.0)),
                        );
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
                            let (glyph, scope) = crate::ui::icon::completion(item.kind);
                            let left = rect.left_center() + Vec2::new(m.completion_padding.left, 0.0);
                            if !glyph.is_empty() {
                                ui.painter().text(
                                    left + Vec2::new(m.completion_icon_width * 0.5, 0.0),
                                    egui::Align2::CENTER_CENTER,
                                    glyph,
                                    egui::FontId::proportional(m.icon_size),
                                    state.syntax().of_named(scope).unwrap_or(theme.text),
                                );
                            }
                            let text = match picked {
                                true => theme.text,
                                false => theme.text_dim,
                            };
                            let name = egui::Align2::LEFT_CENTER.anchor_size(
                                left + Vec2::new(m.completion_icon_width + 4.0, 0.0),
                                Vec2::ZERO,
                            );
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
                            let galley = ui.painter().layout_job(job);
                            let end = name.min.x + galley.size().x;
                            ui.painter().galley(
                                Pos2::new(name.min.x, rect.center().y - galley.size().y * 0.5),
                                galley,
                                text,
                            );
                            // The server's one line about it — a signature, a
                            // type — after the name, dim, and cut off at the
                            // edge of the box rather than pushing the name
                            // out. In the monospace face because it is code.
                            if !item.detail.is_empty() {
                                let room = rect.right() - m.completion_padding.right - end;
                                if room > m.completion_icon_width {
                                    let detail = ui.ctx().fonts_mut(|f| {
                                        f.layout(
                                            item.detail.clone(),
                                            mono.clone(),
                                            theme.text_dim,
                                            room - m.item_spacing * 2.0,
                                        )
                                    });
                                    ui.painter().galley(
                                        Pos2::new(
                                            end + m.item_spacing * 2.0,
                                            rect.center().y - detail.size().y * 0.5,
                                        ),
                                        detail,
                                        theme.text_dim,
                                    );
                                }
                            }
                            if response.clicked() {
                                actions.push(Action::AcceptCompletion { index: Some(row) });
                            }
                        }
                    });
                    ui.data_mut(|d| {
                        d.insert_temp(at, out.state.offset.y);
                        d.insert_temp(drawn_for, pick);
                    });
                });
        });
    actions
}
