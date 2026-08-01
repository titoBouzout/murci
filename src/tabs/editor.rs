//! The code editor view.
//!
//! Everything here is proportional to the *visible* rows, never to the document.
//! A 200k-line file costs the same per frame as a 20-line one. All input is
//! turned into `Action`s; nothing is mutated in place.

use egui::{Align2, FontId, Pos2, Rect, Sense, Stroke, Vec2};

use crate::state::action::Action;
use crate::state::document::{DocId, Document};
use crate::state::tab::{EditOp, EditorView, Motion, TabId};
use crate::syntax::Style;
use crate::ui::theme::Theme;
use crate::ui::Ctx;

use super::TabContent;

pub struct EditorTab {
    pub doc: DocId,
}

/// Rows per mouse-wheel notch.
const LINES_PER_NOTCH: f32 = 3.0;

/// Width of the plain scrollbar strip, when the minimap is off.
const SCROLLBAR_W: f32 = 9.0;

/// One minimap row and one minimap column, in points. The minimap is a
/// *diagram* of the text, not a rendering of it: no glyphs, one rect per run.
const MAP_ROW_H: f32 = 3.0;
const MAP_COL_W: f32 = 1.5;
/// Columns the minimap shows. Past this a line is simply cut — a minimap is a
/// shape, and the shape of a 400-column line is "long".
const MAP_COLS: usize = 80;
const MAP_W: f32 = MAP_COL_W * MAP_COLS as f32;
/// Characters read per minimap line. Bounds the cost of one absurdly long line.
const MAP_MAX_CHARS: usize = 400;

impl TabContent for EditorTab {
    fn title(&self, cx: &Ctx<'_>) -> String {
        cx.state
            .docs
            .get(self.doc)
            .map(|d| d.title())
            .unwrap_or_else(|| "?".into())
    }

    fn tooltip(&self, cx: &Ctx<'_>) -> Option<String> {
        cx.state
            .docs
            .get(self.doc)?
            .path
            .as_ref()
            .map(|p| p.display().to_string())
    }

    fn is_dirty(&self, cx: &Ctx<'_>) -> bool {
        cx.state
            .docs
            .get(self.doc)
            .map(|d| d.is_dirty())
            .unwrap_or(false)
    }

    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action> {
        let Some(tab) = cx.tab else { return Vec::new() };
        let Some(view) = cx.state.view(tab) else {
            return Vec::new();
        };
        let Some(doc) = cx.state.docs.get(self.doc) else {
            return Vec::new();
        };
        draw(cx, ui, tab, view, doc)
    }
}

/// Expand tabs for display and record the display column of every character.
/// `cols` has one extra entry so `cols[n]` is the column just past the line.
fn expand(line: &str, tab_width: usize) -> (Vec<char>, Vec<u32>) {
    let mut out = Vec::with_capacity(line.len());
    let mut cols = Vec::with_capacity(line.len() + 1);
    for ch in line.chars() {
        cols.push(out.len() as u32);
        if ch == '\t' {
            let pad = tab_width - (out.len() % tab_width);
            out.extend(std::iter::repeat_n(' ', pad));
        } else if ch == '\r' || ch == '\n' {
            // Terminators are never drawn.
        } else {
            out.push(ch);
        }
    }
    cols.push(out.len() as u32);
    (out, cols)
}

fn digits(n: usize) -> usize {
    let mut n = n.max(1);
    let mut d = 0;
    while n > 0 {
        d += 1;
        n /= 10;
    }
    d
}

struct Metrics {
    row_h: f32,
    char_w: f32,
    rect: Rect,
    text_x0: f32,
    first_line: usize,
    /// Sub-line part of the scroll offset. Rows are painted shifted up by this
    /// much, so hit testing has to shift back down by it — smooth scrolling
    /// almost never leaves it at zero.
    frac: f32,
}

fn draw(
    cx: &Ctx<'_>,
    ui: &mut egui::Ui,
    tab: TabId,
    view: &EditorView,
    doc: &Document,
) -> Vec<Action> {
    let state = cx.state;
    let theme: &Theme = &state.theme;
    let mut actions: Vec<Action> = Vec::new();

    let font = FontId::monospace(state.font_size);
    let (row_h, char_w) = ui.ctx().fonts_mut(|f| {
        (
            f.row_height(&font).max(1.0),
            f.glyph_width(&font, 'M').max(1.0),
        )
    });

    let line_count = doc.len_lines();
    let gutter_w = digits(line_count) as f32 * char_w + 18.0;

    let size = ui.available_size();
    let (response, full_painter) = ui.allocate_painter(size, Sense::click_and_drag());
    let rect = response.rect;
    let full_painter = full_painter.with_clip_rect(rect);

    let visible_rows = ((rect.height() / row_h).ceil() as usize).saturating_add(1);
    let first_line = view.scroll_y.floor().max(0.0) as usize;
    let frac = view.scroll_y - first_line as f32;
    let text_x0 = rect.left() + gutter_w - view.scroll_x * char_w;

    let m = Metrics {
        row_h,
        char_w,
        rect,
        text_x0,
        first_line,
        frac,
    };

    full_painter.rect_filled(rect, 0.0, theme.bg);

    // The rail owns the right edge; the text never runs under it, so the text
    // is painted through a painter clipped short of it.
    let rail = Rail::layout(&m, view, line_count, state.minimap);
    let text_right = rail.as_ref().map(|r| r.rect.left()).unwrap_or(rect.right());
    let painter =
        full_painter.with_clip_rect(Rect::from_min_max(rect.min, Pos2::new(text_right, rect.bottom())));

    let (sel_start, sel_end) = view.selection();
    let has_sel = view.has_selection();
    let cursor_line = doc.text.char_to_line(view.cursor.min(doc.len_chars()));
    let highlights = doc.highlights.get();
    let diagnostics = doc.diagnostics.get();

    let last_line = (first_line + visible_rows).min(line_count);
    let mut hover_message: Option<(Pos2, String)> = None;

    for line in first_line..last_line {
        let y = rect.top() + (line - first_line) as f32 * row_h - frac * row_h;
        if y > rect.bottom() {
            break;
        }
        let (line_start, line_end) = doc.line_range(line);
        let raw: String = doc.text.slice(line_start..line_end).to_string();
        let (chars, cols) = expand(&raw, state.tab_width);
        let n = line_end - line_start;

        // Current-line band.
        if line == cursor_line && !has_sel {
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(rect.left() + gutter_w, y),
                    Vec2::new(rect.width() - gutter_w, row_h),
                ),
                0.0,
                theme.current_line,
            );
        }

        // Selection band. A selection that continues past this line covers the
        // trailing newline, so extend it by one cell for a continuous look.
        if has_sel && sel_end > line_start && sel_start <= line_end {
            let s = sel_start.clamp(line_start, line_end) - line_start;
            let e = sel_end.clamp(line_start, line_end) - line_start;
            let x1 = m.text_x0 + cols[s.min(n)] as f32 * char_w;
            let mut x2 = m.text_x0 + cols[e.min(n)] as f32 * char_w;
            if sel_end > line_end {
                x2 += char_w * 0.5;
            }
            if x2 > x1 {
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(x1, y), Pos2::new(x2, y + row_h)),
                    0.0,
                    theme.selection,
                );
            }
        }

        // Text, one draw call per contiguous style run.
        let spans = highlights.map(|h| h.line(line)).unwrap_or(&[]);
        let mut col = 0usize;
        let emit = |from: usize, to: usize, style: Style, painter: &egui::Painter| {
            let (a, b) = (cols[from.min(n)] as usize, cols[to.min(n)] as usize);
            if b <= a || a >= chars.len() {
                return;
            }
            let text: String = chars[a..b.min(chars.len())].iter().collect();
            if text.trim().is_empty() {
                return;
            }
            painter.text(
                Pos2::new(m.text_x0 + a as f32 * char_w, y),
                Align2::LEFT_TOP,
                text,
                font.clone(),
                theme.style(style),
            );
        };
        for span in spans {
            let s = span.start as usize;
            let e = (span.end as usize).min(n);
            if s > col {
                emit(col, s, Style::Default, &painter);
            }
            if e > s {
                emit(s, e, span.style, &painter);
            }
            col = e.max(col);
        }
        if col < n {
            emit(col, n, Style::Default, &painter);
        }

        // Diagnostic underlines for this line only.
        if let Some(items) = diagnostics {
            for item in items.iter().filter(|d| d.line == line) {
                let s = doc.char_of_lsp(item.line, item.start_u16) - line_start;
                let e = if item.end_line == line {
                    doc.char_of_lsp(item.end_line, item.end_u16) - line_start
                } else {
                    n
                };
                let s = s.min(n);
                let e = e.min(n).max(s + 1);
                let x1 = m.text_x0 + cols[s] as f32 * char_w;
                let x2 = m.text_x0 + cols[e.min(n)] as f32 * char_w;
                let color = theme.severity(item.severity);
                painter.line_segment(
                    [
                        Pos2::new(x1, y + row_h - 1.5),
                        Pos2::new(x2.max(x1 + char_w), y + row_h - 1.5),
                    ],
                    Stroke::new(1.5, color),
                );
                if let Some(pos) = response.hover_pos() {
                    let band = Rect::from_min_max(
                        Pos2::new(x1, y),
                        Pos2::new(x2.max(x1 + char_w), y + row_h),
                    );
                    if band.contains(pos) {
                        let text = match &item.source {
                            Some(src) => format!("{}: {}", src, item.message),
                            None => item.message.clone(),
                        };
                        hover_message = Some((pos, text));
                    }
                }
            }
        }
    }

    // Gutter, painted last so text scrolled horizontally slides under it.
    painter.rect_filled(
        Rect::from_min_size(rect.left_top(), Vec2::new(gutter_w, rect.height())),
        0.0,
        theme.gutter,
    );
    for line in first_line..last_line {
        let y = rect.top() + (line - first_line) as f32 * row_h - frac * row_h;
        let color = if line == cursor_line {
            theme.gutter_text_active
        } else {
            theme.gutter_text
        };
        painter.text(
            Pos2::new(rect.left() + gutter_w - 9.0, y),
            Align2::RIGHT_TOP,
            format!("{}", line + 1),
            font.clone(),
            color,
        );
    }
    painter.line_segment(
        [
            Pos2::new(rect.left() + gutter_w - 0.5, rect.top()),
            Pos2::new(rect.left() + gutter_w - 0.5, rect.bottom()),
        ],
        Stroke::new(1.0, theme.border),
    );

    // Caret.
    let focused = cx.is_active_tab;
    if focused && cursor_line >= first_line && cursor_line < last_line {
        let (line_start, line_end) = doc.line_range(cursor_line);
        let raw: String = doc.text.slice(line_start..line_end).to_string();
        let (_, cols) = expand(&raw, state.tab_width);
        let col = view.cursor.clamp(line_start, line_end) - line_start;
        let x = m.text_x0 + cols[col.min(cols.len() - 1)] as f32 * char_w;
        let y = rect.top() + (cursor_line - first_line) as f32 * row_h - frac * row_h;
        let t = ui.input(|i| i.time);
        let on = (t * 1.6).fract() < 0.6;
        if x >= rect.left() + gutter_w - 1.0 && on {
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(x, y), Vec2::new(2.0, row_h)),
                0.0,
                theme.cursor,
            );
        }
        // Blinking means the frame after next always differs.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(120));
    }

    if let Some((_, text)) = hover_message {
        response.clone().show_tooltip_ui(|ui| {
            ui.set_max_width(520.0);
            ui.label(text);
        });
    }

    if let Some(rail) = &rail {
        if rail.minimap {
            draw_minimap(&full_painter, theme, rail, doc, state.tab_width, line_count);
        } else {
            draw_scrollbar(&full_painter, theme, rail);
        }
    }

    // ---- input ----------------------------------------------------------
    if response.hovered() {
        // The wheel events themselves, not egui's smoothed delta: smoothing
        // spreads one notch over several frames and leaves the view parked on
        // a fraction of a line. A text editor scrolls by rows, not by pixels.
        // (Chords bound to the wheel were already consumed by the keymap, so
        // what is left here is plain scrolling.)
        let rows = (rect.height() / row_h).floor().max(1.0);
        let (dx, dy) = ui.input(|i| {
            let mut d = Vec2::ZERO;
            for event in &i.events {
                let egui::Event::MouseWheel { unit, delta, .. } = event else {
                    continue;
                };
                d += match unit {
                    // A notch is already one "line"; three rows per notch is
                    // what every other editor does.
                    egui::MouseWheelUnit::Line => *delta * LINES_PER_NOTCH,
                    // A trackpad reports pixels.
                    egui::MouseWheelUnit::Point => {
                        Vec2::new(delta.x / char_w, delta.y / row_h)
                    }
                    egui::MouseWheelUnit::Page => *delta * rows,
                };
            }
            (-d.x, -d.y)
        });
        // Round away from zero: the smallest flick still moves one row rather
        // than being quantized into nothing.
        let whole = |v: f32| if v > 0.0 { v.ceil() } else { v.floor() };
        if dx != 0.0 || dy != 0.0 {
            actions.push(Action::Scroll {
                tab,
                dx: whole(dx),
                dy: whole(dy),
            });
        }
    }

    // The rail gets first refusal on a press: a drag that started on it keeps
    // scrolling even when the pointer wanders back over the text.
    let on_rail = match &rail {
        Some(rail) => match rail_input(ui, &response, rail, tab, view) {
            Some(action) => {
                actions.push(action);
                true
            }
            None => false,
        },
        None => false,
    };

    if let Some(pos) = response.interact_pointer_pos().filter(|_| !on_rail) {
        if pos.x >= rect.left() + gutter_w {
            // A selection dragged out over the rail keeps selecting: the
            // pointer is clamped back into the text rather than ignored.
            let pos = Pos2::new(pos.x.min(text_right - 1.0), pos.y);
            let target = pos_to_char(doc, state.tab_width, &m, pos);
            if response.drag_started() || (response.clicked() && !ui.input(|i| i.modifiers.shift)) {
                actions.push(Action::PlaceCursor {
                    tab,
                    pos: target,
                    extend: ui.input(|i| i.modifiers.shift),
                });
            } else if response.dragged() {
                actions.push(Action::PlaceCursor {
                    tab,
                    pos: target,
                    extend: true,
                });
            }
        } else if response.clicked() {
            let line = pos_to_line(&m, pos, line_count);
            actions.push(Action::GotoLine { tab, line });
        }
    }

    // The editor's menu acts on the document in this tab, not on a row, so it
    // carries no target and every entry resolves against the active tab.
    crate::ui::context_menu::attach(
        state,
        &response,
        crate::user::menus::MenuId::Editor,
        crate::keymap::command::Target::None,
        &mut actions,
    );

    if cx.is_active_tab {
        actions.extend(handle_keys(cx, ui, tab, view, doc, &m));
    }

    // Follow the caret. The editor cannot mutate scroll, so it asks.
    if view.scroll_to_cursor {
        let margin = 3usize;
        let rows = (rect.height() / row_h).floor().max(1.0) as usize;
        let mut y = view.scroll_y;
        let top = view.scroll_y as usize;
        if cursor_line < top + margin {
            y = cursor_line.saturating_sub(margin) as f32;
        } else if cursor_line + margin >= top + rows {
            y = (cursor_line + margin + 1).saturating_sub(rows) as f32;
        }

        let (line_start, line_end) = doc.line_range(cursor_line);
        let raw: String = doc.text.slice(line_start..line_end).to_string();
        let (_, cols) = expand(&raw, state.tab_width);
        let col = cols[(view.cursor.clamp(line_start, line_end) - line_start).min(cols.len() - 1)]
            as f32;
        let width_cols = ((text_right - rect.left() - gutter_w) / char_w).floor().max(4.0);
        let mut x = view.scroll_x;
        if col < x + 2.0 {
            x = (col - 2.0).max(0.0);
        } else if col > x + width_cols - 3.0 {
            x = col - width_cols + 3.0;
        }

        actions.push(Action::ScrollTo { tab, y, x });
    }

    actions
}

/// The strip on the right that shows where the viewport is and can be dragged
/// to move it: a plain scrollbar, or the minimap when it is on.
///
/// Both are the same control, so both share one bit of geometry: a thumb whose
/// top is `t * span` from the top of the strip, where `t` is the scroll
/// position as a fraction. Dragging is the inverse of that, which is what makes
/// the thumb sit exactly under the pointer instead of drifting away from it.
struct Rail {
    rect: Rect,
    thumb: Rect,
    /// Travel available to the thumb's top edge.
    span: f32,
    max_scroll: f32,
    /// First document line the minimap draws; unused by the plain scrollbar.
    map_first: usize,
    minimap: bool,
}

impl Rail {
    /// `None` when there is nothing to scroll and no minimap to show.
    fn layout(m: &Metrics, view: &EditorView, line_count: usize, minimap: bool) -> Option<Rail> {
        let rows = (m.rect.height() / m.row_h).max(1.0);
        let max_scroll = (line_count as f32).max(1.0) - 1.0;
        if !minimap && (line_count as f32 <= rows || max_scroll <= 0.0) {
            return None;
        }
        let width = if minimap { MAP_W } else { SCROLLBAR_W };
        let rect = Rect::from_min_size(
            Pos2::new(m.rect.right() - width, m.rect.top()),
            Vec2::new(width, m.rect.height()),
        );
        let t = if max_scroll > 0.0 {
            (view.scroll_y / max_scroll).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let (thumb_h, span) = if minimap {
            // The minimap is drawn at one row per line, so it shows at most
            // `map_rows` lines and slides over longer documents — its cost is
            // the height of the strip, never the length of the file.
            let map_rows = (rect.height() / MAP_ROW_H).floor().max(1.0);
            let shown = (line_count as f32).min(map_rows);
            (rows * MAP_ROW_H, ((shown - 1.0).max(1.0)) * MAP_ROW_H)
        } else {
            let thumb_h = (rect.height() * (rows / line_count as f32).clamp(0.02, 1.0)).max(24.0);
            (thumb_h, rect.height() - thumb_h)
        };
        let top = rect.top() + t * span;
        let map_rows = (rect.height() / MAP_ROW_H).floor().max(1.0);
        let map_first = (t * (line_count as f32 - map_rows).max(0.0)).round() as usize;

        Some(Rail {
            rect,
            thumb: Rect::from_min_size(
                Pos2::new(rect.left(), top),
                Vec2::new(rect.width(), thumb_h),
            ),
            span: span.max(1.0),
            max_scroll,
            map_first,
            minimap,
        })
    }

    /// Scroll position that puts the thumb's top edge at `y`.
    fn scroll_at(&self, y: f32) -> f32 {
        ((y - self.rect.top()) / self.span).clamp(0.0, 1.0) * self.max_scroll
    }

    /// Where a press off the thumb jumps to. On the minimap that is the line
    /// actually drawn under the pointer — the map shows real code, so clicking
    /// a piece of it has to land on *that* code, not merely somewhere
    /// proportional. A plain scrollbar has no lines to point at, so it centres
    /// the thumb on the pointer instead.
    fn jump_to(&self, y: f32) -> f32 {
        if !self.minimap {
            return self.scroll_at(y - self.thumb.height() * 0.5);
        }
        let line = self.map_first as f32 + (y - self.rect.top()) / MAP_ROW_H;
        let rows = self.thumb.height() / MAP_ROW_H;
        (line - rows * 0.5).clamp(0.0, self.max_scroll)
    }
}

fn draw_scrollbar(painter: &egui::Painter, theme: &Theme, rail: &Rail) {
    painter.rect_filled(
        Rect::from_min_size(
            Pos2::new(rail.rect.left() + 2.0, rail.thumb.top()),
            Vec2::new(5.0, rail.thumb.height()),
        ),
        2.5,
        theme.text_dim.gamma_multiply(0.5),
    );
}

/// Paint the minimap: one row per line, one rect per run of non-blank
/// same-styled characters. Never more rows than the strip has pixels for, and
/// never more than `MAP_MAX_CHARS` of any one line.
fn draw_minimap(
    painter: &egui::Painter,
    theme: &Theme,
    rail: &Rail,
    doc: &Document,
    tab_width: usize,
    line_count: usize,
) {
    painter.rect_filled(rail.rect, 0.0, theme.bg);
    painter.line_segment(
        [
            Pos2::new(rail.rect.left() + 0.5, rail.rect.top()),
            Pos2::new(rail.rect.left() + 0.5, rail.rect.bottom()),
        ],
        Stroke::new(1.0, theme.border),
    );

    let x0 = rail.rect.left() + 2.0;
    let map_rows = (rail.rect.height() / MAP_ROW_H).floor().max(1.0) as usize;
    let last = (rail.map_first + map_rows).min(line_count);
    let highlights = doc.highlights.get();

    for line in rail.map_first..last {
        let y = rail.rect.top() + (line - rail.map_first) as f32 * MAP_ROW_H;
        let (line_start, line_end) = doc.line_range(line);
        let end = line_end.min(line_start + MAP_MAX_CHARS);
        let raw = doc.text.slice(line_start..end);
        let spans = highlights.map(|h| h.line(line)).unwrap_or(&[]);

        let mut span_at = 0usize;
        let mut col = 0usize;
        let mut run: Option<(usize, egui::Color32)> = None;
        let flush = |run: Option<(usize, egui::Color32)>, col: usize| {
            let Some((start, color)) = run else { return };
            if col <= start {
                return;
            }
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(x0 + start as f32 * MAP_COL_W, y),
                    Vec2::new((col - start) as f32 * MAP_COL_W, MAP_ROW_H - 1.0),
                ),
                0.0,
                color,
            );
        };

        for (i, ch) in raw.chars().enumerate() {
            if col >= MAP_COLS {
                break;
            }
            if ch == '\t' {
                flush(run.take(), col);
                col += tab_width - (col % tab_width);
                continue;
            }
            if ch.is_whitespace() {
                flush(run.take(), col);
                col += 1;
                continue;
            }
            // Spans are ordered and disjoint, so a cursor over them costs one
            // step per span, not a search per character.
            while span_at < spans.len() && (spans[span_at].end as usize) <= i {
                span_at += 1;
            }
            let style = match spans.get(span_at) {
                Some(span) if (span.start as usize) <= i => span.style,
                _ => Style::Default,
            };
            let color = theme.style(style).gamma_multiply(0.8);
            match run {
                Some((_, current)) if current == color => {}
                _ => {
                    flush(run.take(), col);
                    run = Some((col, color));
                }
            }
            col += 1;
        }
        flush(run.take(), col.min(MAP_COLS));
    }

    // The viewport, over the diagram.
    painter.rect_filled(rail.thumb, 0.0, theme.text_dim.gamma_multiply(0.18));
}

/// Dragging the rail. The grab offset — where inside the thumb the pointer
/// went down — is remembered in egui's own transient memory, never in
/// `AppState`: it is a property of the gesture, not of the document.
fn rail_input(
    ui: &egui::Ui,
    response: &egui::Response,
    rail: &Rail,
    tab: TabId,
    view: &EditorView,
) -> Option<Action> {
    let id = response.id.with("rail_grab");
    let pos = response.interact_pointer_pos()?;

    if ui.input(|i| i.pointer.any_pressed()) {
        let grab = if pos.x >= rail.rect.left() {
            // On the thumb: keep the point under the pointer. Off it: jump
            // where the press points, then remember the offset the thumb ends
            // up with, so the drag that follows continues from the new
            // position instead of snapping back.
            Some(if rail.thumb.contains(pos) {
                pos.y - rail.thumb.top()
            } else {
                let target = rail.jump_to(pos.y);
                let t = if rail.max_scroll > 0.0 {
                    (target / rail.max_scroll).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                pos.y - (rail.rect.top() + t * rail.span)
            })
        } else {
            None
        };
        ui.data_mut(|d| match grab {
            Some(grab) => {
                d.insert_temp(id, grab);
            }
            None => d.remove::<f32>(id),
        });
    }

    let grab: f32 = ui.data(|d| d.get_temp(id))?;
    Some(Action::ScrollTo {
        tab,
        y: rail.scroll_at(pos.y - grab),
        x: view.scroll_x,
    })
}

/// Exact inverse of the row placement in `draw`: line L is painted at
/// `top + (L - first_line - frac) * row_h`, so a click at `y` is on line
/// `first_line + frac + (y - top) / row_h`. Dropping `frac` here is what used
/// to put the caret a line above the one clicked.
fn pos_to_line(m: &Metrics, pos: Pos2, line_count: usize) -> usize {
    let rel = (pos.y - m.rect.top()) / m.row_h + m.frac;
    ((m.first_line as f32 + rel).floor().max(0.0) as usize).min(line_count.saturating_sub(1))
}

fn pos_to_char(doc: &Document, tab_width: usize, m: &Metrics, pos: Pos2) -> usize {
    let line = pos_to_line(m, pos, doc.len_lines());
    let (line_start, line_end) = doc.line_range(line);
    let raw: String = doc.text.slice(line_start..line_end).to_string();
    let (_, cols) = expand(&raw, tab_width);
    let want = ((pos.x - m.text_x0) / m.char_w).round().max(0.0) as u32;
    // cols is non-decreasing: find the character whose column is nearest.
    let idx = match cols.binary_search(&want) {
        Ok(i) => i,
        Err(i) => {
            if i == 0 {
                0
            } else if i >= cols.len() {
                cols.len() - 1
            } else {
                let before = want - cols[i - 1];
                let after = cols[i] - want;
                if before <= after {
                    i - 1
                } else {
                    i
                }
            }
        }
    };
    (line_start + idx).min(line_end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(first_line: usize, frac: f32) -> Metrics {
        Metrics {
            row_h: 20.0,
            char_w: 8.0,
            rect: Rect::from_min_size(Pos2::new(0.0, 100.0), Vec2::new(800.0, 400.0)),
            text_x0: 40.0,
            first_line,
            frac,
        }
    }

    /// Hit testing must invert the row placement exactly, at any scroll
    /// offset: click the pixels a line was painted on, get that line back.
    #[test]
    fn clicks_land_on_the_line_that_was_painted_there() {
        for (first_line, frac) in [(0usize, 0.0f32), (0, 0.5), (12, 0.25), (12, 0.9)] {
            let m = metrics(first_line, frac);
            for line in first_line..first_line + 10 {
                let top = m.rect.top() + (line - first_line) as f32 * m.row_h - frac * m.row_h;
                if top < m.rect.top() {
                    continue; // partly scrolled off the top
                }
                for offset in [0.1f32, 0.5, 0.9] {
                    let pos = Pos2::new(200.0, top + offset * m.row_h);
                    assert_eq!(
                        pos_to_line(&m, pos, 10_000),
                        line,
                        "first_line {first_line}, frac {frac}, offset {offset}"
                    );
                }
            }
        }
    }

    /// Grabbing the thumb must not move the view: the scroll position the drag
    /// resolves to at the thumb's own top edge is the one it is already at.
    /// Both rails, at any length, or the view jumps the moment you touch it.
    #[test]
    fn dragging_the_rail_lands_where_the_thumb_already_is() {
        for minimap in [false, true] {
            for line_count in [50usize, 5_000, 200_000] {
                for scroll in [0.0f32, 17.0, (line_count - 1) as f32] {
                    let m = metrics(0, 0.0);
                    let mut view = EditorView::new(DocId::default());
                    view.scroll_y = scroll;
                    let rail = Rail::layout(&m, &view, line_count, minimap).unwrap();
                    let back = rail.scroll_at(rail.thumb.top());
                    assert!(
                        (back - scroll).abs() <= 1.0,
                        "minimap {minimap}, {line_count} lines, scroll {scroll} -> {back}"
                    );
                }
            }
        }
    }

    /// The minimap shows real code, so a press on a piece of it has to bring
    /// *that* line on screen — not a proportionally similar place.
    #[test]
    fn pressing_the_minimap_brings_the_line_pressed_on_screen() {
        let m = metrics(0, 0.0);
        let rows = m.rect.height() / m.row_h;
        for line_count in [50usize, 5_000, 200_000] {
            for scroll in [0.0f32, 17.0, (line_count - 1) as f32] {
                let mut view = EditorView::new(DocId::default());
                view.scroll_y = scroll;
                let rail = Rail::layout(&m, &view, line_count, true).unwrap();
                for row in [0usize, 5, 40, 100] {
                    let line = rail.map_first + row;
                    if line >= line_count {
                        continue;
                    }
                    let target = rail.jump_to(rail.rect.top() + row as f32 * MAP_ROW_H);
                    assert!(
                        target <= line as f32 && (line as f32) < target + rows,
                        "{line_count} lines at {scroll}: pressing line {line} scrolled to {target}"
                    );
                }
            }
        }
    }

    #[test]
    fn clicks_above_the_first_row_clamp_rather_than_wrap() {
        let m = metrics(0, 0.0);
        let pos = Pos2::new(200.0, m.rect.top() - 50.0);
        assert_eq!(pos_to_line(&m, pos, 10), 0);
    }
}

fn handle_keys(
    cx: &Ctx<'_>,
    ui: &mut egui::Ui,
    tab: TabId,
    view: &EditorView,
    doc: &Document,
    m: &Metrics,
) -> Vec<Action> {
    // Let real egui widgets (the search box, a menu) keep the keyboard.
    if ui.memory(|mem| mem.focused().is_some()) {
        return Vec::new();
    }

    let mut actions = Vec::new();
    let page = (m.rect.height() / m.row_h).floor().max(1.0) as usize;
    let events = ui.input(|i| i.events.clone());

    let selected_text = || -> String {
        let (a, b) = view.selection();
        doc.text
            .slice(a.min(doc.len_chars())..b.min(doc.len_chars()))
            .to_string()
    };

    for event in events {
        match event {
            egui::Event::Text(text) if !text.is_empty() => {
                actions.push(Action::Edit {
                    tab,
                    op: EditOp::Insert(text),
                });
            }
            egui::Event::Paste(text) => {
                actions.push(Action::Edit {
                    tab,
                    op: EditOp::Insert(text),
                });
            }
            egui::Event::Copy => {
                if view.has_selection() {
                    ui.ctx().copy_text(selected_text());
                }
            }
            egui::Event::Cut => {
                if view.has_selection() {
                    ui.ctx().copy_text(selected_text());
                    actions.push(Action::Edit {
                        tab,
                        op: EditOp::DeleteSelection,
                    });
                }
            }
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                use egui::Key;
                let shift = modifiers.shift;
                let cmd = modifiers.command;
                let motion = |motion: Motion| Action::MoveCursor {
                    tab,
                    motion,
                    extend: shift,
                };
                match key {
                    Key::ArrowLeft => actions.push(motion(if cmd {
                        Motion::WordLeft
                    } else {
                        Motion::Left
                    })),
                    Key::ArrowRight => actions.push(motion(if cmd {
                        Motion::WordRight
                    } else {
                        Motion::Right
                    })),
                    Key::ArrowUp => actions.push(motion(Motion::Up)),
                    Key::ArrowDown => actions.push(motion(Motion::Down)),
                    Key::Home => actions.push(motion(if cmd {
                        Motion::DocStart
                    } else {
                        Motion::LineStart
                    })),
                    Key::End => actions.push(motion(if cmd {
                        Motion::DocEnd
                    } else {
                        Motion::LineEnd
                    })),
                    Key::PageUp => actions.push(motion(Motion::PageUp(page))),
                    Key::PageDown => actions.push(motion(Motion::PageDown(page))),
                    Key::Backspace => actions.push(Action::Edit {
                        tab,
                        op: if cmd {
                            EditOp::DeleteWordBack
                        } else {
                            EditOp::Backspace
                        },
                    }),
                    Key::Delete => actions.push(Action::Edit {
                        tab,
                        op: EditOp::Delete,
                    }),
                    Key::Enter => actions.push(Action::Edit {
                        tab,
                        op: EditOp::Newline,
                    }),
                    Key::Tab => actions.push(Action::Edit {
                        tab,
                        op: if shift { EditOp::Outdent } else { EditOp::Indent },
                    }),
                    Key::A if cmd => actions.push(Action::SelectAll { tab }),
                    Key::Z if cmd && !shift => actions.push(Action::Undo { tab }),
                    Key::Z if cmd && shift => actions.push(Action::Redo { tab }),
                    Key::Y if cmd => actions.push(Action::Redo { tab }),
                    Key::Slash if cmd => actions.push(Action::Edit {
                        tab,
                        op: EditOp::ToggleComment,
                    }),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    let _ = cx;
    actions
}
