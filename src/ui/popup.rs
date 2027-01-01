//! Popups: the editor, in a window that is not a tab.
//!
//! This file is chrome and geometry only — a border, and the row of things a
//! hover offers to ask next — because the inside of a popup is
//! [`TabContent::ui`], the same call the central panel makes for a tab. Which is why selection, multi-caret,
//! highlighting, the wheel, the context menu and popups-within-popups all work
//! in here without a line of their own.

use egui::{Id, Order, Pos2, Rect, Stroke, Vec2};

use crate::state::action::Action;
use crate::state::document::Document;
use crate::state::popup::Popup;
use crate::state::AppState;
use crate::workers::lsp::Ask;
use crate::tabs::editor::digits;
use crate::ui::Ctx;
use crate::user::theme::Edges;

/// Lines measured to size the box. A constant, not the document: the width of
/// a popup must not cost a walk of what is in it.
const MEASURED: usize = 40;

/// How tall a row is and how wide a character, as the editor inside draws them.
pub(super) fn cell(state: &AppState, ui: &egui::Ui) -> (f32, f32) {
    let font = egui::FontId::monospace(state.settings().font_size);
    let spacing = state.metrics().line_spacing;
    ui.ctx().fonts_mut(|f| ((f.row_height(&font) + spacing).max(1.0), f.glyph_width(&font, 'M').max(1.0)))
}

/// The padding of a popup, measured to its letters: a row has air of its own over
/// and under them, which would make those gaps wider than the ones beside them.
pub fn text_padding(state: &AppState, ctx: &egui::Context) -> Edges {
    let font = egui::FontId::monospace(state.settings().font_size);
    let (height, letters) = ctx.fonts_mut(|f| {
        (f.row_height(&font), f.layout_no_wrap("dp".into(), font, egui::Color32::WHITE).mesh_bounds)
    });
    let lead = state.metrics().line_spacing * 0.5;
    let pad = state.metrics().popup_padding;
    Edges {
        top: (pad.top - lead - letters.top()).max(0.0),
        bottom: (pad.bottom - lead - (height - letters.bottom())).max(0.0),
        ..pad
    }
}

/// The longest of the lines a box is measured around, in characters.
pub(super) fn longest_line(doc: &Document) -> usize {
    doc.text.lines().take(MEASURED).map(|line| line.len_chars()).max().unwrap_or(0)
}

/// The rows a text comes to wrapped at `cols`, counted no further than `enough`.
pub(super) fn wrapped_rows(state: &AppState, doc: &Document, cols: usize, enough: usize) -> usize {
    let mut rows = 0;
    for line in 0..doc.len_lines() {
        rows += crate::tabs::editor::wrap_ranges(doc, state.tab_width(doc), cols, line).len();
        if rows > enough {
            break;
        }
    }
    rows
}

/// The widest of those rows, in characters, for a box that shows all of them:
/// words that did not fit leave the end of every row blank.
pub(super) fn widest_row(state: &AppState, doc: &Document, cols: usize) -> usize {
    (0..doc.len_lines()).map(|line| crate::tabs::editor::widest_row(doc, state.tab_width(doc), cols, line)).max().unwrap_or(0)
}

/// Draw one popup over the view that opened it, anchored at `anchor` — the
/// bottom-left of the character it was asked about.
pub fn show(cx: &Ctx<'_>, ui: &egui::Ui, popup: &Popup, anchor: Pos2) -> Vec<Action> {
    let state = cx.state;
    let theme = state.theme();
    let mut actions: Vec<Action> = Vec::new();
    let focused = state.focus() == Some(popup.id);

    let (row_h, char_w) = cell(state, ui);

    // A popup is measured around the longest line it has, and `popup_max_width`
    // is what stops that being the width of the screen: past there the box
    // stops growing and the text wraps into it.
    //
    // The prose is measured at its true length on purpose. It used to be capped
    // at `popup_code_width` — the number *code* is broken
    // to — on the argument that a paragraph is one enormous line and
    // sizing the box to it would leave the code rattling around inside. But a
    // paragraph is not a line: what that cap actually did was wrap every
    // sentence at sixty columns in a box that had room for far more, which is
    // mail written for a terminal read on a phone — text broken twice, once by
    // a width nobody is looking at and once by the one they are. The code keeps
    // the line breaks it was laid out with, which is the only wrapping in
    // here anybody chose; everything else wraps at the edge of the box.
    let wraps = state
        .view(popup.id)
        .is_some_and(|v| v.prefs.word_wrap(state.settings_for(state.syntax_of(v.doc))));
    let doc = state
        .view(popup.id)
        .and_then(|v| state.docs.get(v.doc));
    // The longest line there is, and how many there are: what the box would
    // like to be wide enough for, and what it has to number. Bounded by
    // `MEASURED` — the width of a popup must not cost a walk of what is in it.
    let (line_count, longest) = match doc {
        Some(doc) => (
            doc.len_lines(),
            longest_line(doc),
        ),
        None => (1, 0),
    };
    let m = state.metrics().clone();
    // No title bar on any of them, and none to add: a popup answers a question
    // about the word it hangs off, and a strip saying "hover" over the top of
    // the answer is a label on a label. The things you *do* about a tab are
    // done on the shelf under the tab bar (`ui::shelf`), which is where a
    // popup you could press a button in went.
    //
    // A bare view fills the box and pays for the air around its own text (see
    // `inset` in `tabs::editor`), so the frame leaves it no margin: the strip
    // behind a complaint, the current line's wash and a selection all run to
    // the border, and only the words are inset. A view that draws chrome of its
    // own keeps the margin a frame gives it, and says so through `chrome()`
    // rather than being guessed at here.
    let bare = popup.content.chrome().is_bare();
    let pad = match bare {
        true => text_padding(state, ui.ctx()),
        false => m.popup_padding,
    };
    // What a hover offers to ask next, along the bottom.
    let asks = asks_for(state, popup);
    // A button is its word plus its own padding; the strip is that plus the
    // popup's, top and bottom, so the row sits in the same air the text does.
    let ask_button_h = state.ui_font_size() + 4.0 + state.theme().metrics.popup_button_padding.vertical();
    // The arrows to the other overloads are at the right of that row, which is
    // there for them alone where nothing can be asked.
    let chrome_h = match asks.is_empty() && popup.overloads.is_none() {
        true => 0.0,
        false => ask_button_h + m.popup_padding.vertical(),
    };
    // Room for the gutter and a little air, then clamped both ways. A popup
    // dragged by its corner keeps what it was dragged to instead: measuring it
    // again would undo the drag every frame.
    //
    // What a drag leaves behind for the *next* popup is a ceiling, not a size:
    // dragging one out says how big a popup may get, and a popup with three
    // lines in it that opened at the size of one with fifty would be mostly
    // blank. So the content is measured either way and the remembered size
    // only ever holds it back.
    let screen = ui.ctx().content_rect();
    // What the widget inside will draw beside the text, so the box is measured
    // around what is actually in it: a gutter when it numbers lines, and the
    // rail when there turns out to be more text than fits.
    let chrome = popup.content.chrome();
    // The same two numbers the editor lays itself out with: the gutter's own
    // width, plus the air between it and the first character.
    let gutter_w = if chrome.gutter {
        m.editor_padding.left
            + digits(line_count) as f32 * char_w
            + m.gutter_padding.horizontal()
            + 2.0
    } else {
        // Nothing there at all: a bare view starts its text at `popup_padding`,
        // which the box is already measured with below.
        0.0
    };
    // How narrow the box may be. A bare popup is allowed to be as small as the
    // few words in it — except that a row of things to ask next cannot be
    // narrower than the words on it, or the last button would be cut off by the
    // border. So the row is measured, once, and the box is at least that wide.
    let ask_w = {
        let turn = popup.overloads.as_ref().map(|others| turn_width(ui, state, &others.label()));
        let widths = asks.iter().map(|(label, _)| ask_width(ui, state, label)).chain(turn);
        // A gap before each of them and one after the last: the row is the
        // same number repeated, and this is what that number comes to.
        widths.map(|w| pad.left + w).sum::<f32>() + pad.right
    };
    let floor = m.popup_min_width.max(ask_w);

    // How wide the box is, and how tall — in that order, because how tall it is
    // is a question about how wide it is.
    //
    // The rows the text comes to are the rows it comes to *in this box*: the
    // width is capped by `popup_max_width`, so a paragraph measured at its own
    // length is two or three rows once it is in there, and a height worked out
    // from the line count was the height of a box nobody was going to get. A
    // complaint at the top of a hover is the line this was worst for — the
    // longest prose in the document and always the first thing in it.
    //
    // Measured twice, for the rail: whether there is one depends on the height,
    // and the height depends on where the text wraps, which the rail moves. The
    // second pass moves nothing unless the rail appeared or vanished between
    // them, which is the same two-step the editor's own layout does.
    // The least it may be is a setting, and may be wider than the window is.
    let floor = floor.min(screen.width());
    let width_for = |rail_w: f32| match popup.width {
        // The width is the one thing a drag decides, because it is the one
        // thing the content cannot: how wide prose wants to be is a matter of
        // taste.
        Some(w) => w.clamp(floor, screen.width()),
        None => (longest as f32 * char_w + gutter_w + rail_w + pad.horizontal() + 2.0)
            .min(m.popup_width.unwrap_or(m.popup_max_width))
            .clamp(floor, screen.width()),
    };
    let below = (screen.bottom() - anchor.y - m.popup_margin).max(0.0);
    let above = (anchor.y - row_h - screen.top() - m.popup_margin).max(0.0);
    let tallest = m.popup_height.unwrap_or(m.popup_max_height);
    // Rows past the tallest box there could be change nothing, and are not laid out.
    let enough = (below.max(above).min(tallest) / row_h).ceil() as usize + 1;
    let cols_in = |w: f32, rail_w: f32| ((w - gutter_w - rail_w - pad.horizontal() - 2.0) / char_w).floor().max(1.0) as usize;
    let rows_in = |w: f32, rail_w: f32| -> usize {
        let Some(doc) = doc else { return 1 };
        if !wraps {
            return doc.len_lines();
        }
        wrapped_rows(state, doc, cols_in(w, rail_w), enough)
    };

    // Below the character it points at, or above when there is more room there,
    // and as much of that room as the answer needs, up to the tallest one may be. What does not fit is not cut off — the editor
    // inside grows the same rail it grows for any document taller than its
    // window, and the popup scrolls.
    let mut whole = true;
    let (mut rail_w, mut w, mut h, mut flip) = (0.0, 0.0, 0.0, false);
    for _ in 0..2 {
        w = width_for(rail_w);
        let wanted_h = rows_in(w, rail_w) as f32 * row_h
            + chrome_h
            + pad.vertical()
            + if bare { 0.0 } else { m.editor_padding.top };
        flip = popup.above.unwrap_or(wanted_h.min(tallest) > below && above > below);
        let room = if flip { above } else { below }.min(tallest);
        h = wanted_h.min(room).max((row_h + chrome_h).min(room.max(row_h)));
        whole = wanted_h <= h;
        let rail = if !whole { m.scrollbar_width } else { 0.0 };
        if rail == rail_w {
            break;
        }
        rail_w = rail;
    }
    // Drawn in to the rows it wrapped to, unless a drag said how wide.
    if let Some(doc) = doc.filter(|_| wraps && whole && popup.width.is_none()) {
        let widest = widest_row(state, doc, cols_in(w, rail_w)) as f32 * char_w;
        w = w.min((widest + gutter_w + rail_w + pad.horizontal() + 2.0).max(floor));
    }
    let size = Vec2::new(w, h);

    // Never off any edge of the screen.
    let mut pos = anchor;
    if flip {
        pos.y = anchor.y - row_h - size.y;
    }
    pos.y = pos
        .y
        .clamp(screen.top(), (screen.bottom() - size.y).max(screen.top()));
    pos.x = pos.x.min(screen.right() - size.x - m.popup_margin).max(screen.left());

    // Never the accent: a popup is an answer being read, it takes the keyboard
    // for a moment because the pointer is over it, and ringing it for that puts
    // a mark on the screen about nothing the reader is deciding.
    let border = theme.border;
    egui::Area::new(Id::unique(("popup", popup.id)))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .constrain_to(screen)
        .show(ui.ctx(), |ui| {
            // The body is the scheme's page, padding included: the padding is
            // air around the text, and air of a different colour than the text
            // sits on is a border nobody asked for.
            egui::Frame::NONE
                .fill(state.scheme().globals().in_popup().background)
                .stroke(Stroke::new(theme.metrics.border, border))
                .corner_radius(theme.metrics.rounding(theme.metrics.popup_rounding))
                .shadow(crate::ui::shadow(&theme.metrics))
                .show(ui, |ui| {
                    ui.set_min_size(size);
                    ui.set_max_size(size);
                    ui.vertical(|ui| {
                        // Nothing between the strips: the text and the row of
                        // asks are two bands of one box, and egui's default gap
                        // would show as a hairline of page between them — as
                        // well as making the box taller than it was measured to
                        // be.
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let margin = match bare {
                            true => egui::Margin::ZERO,
                            false => pad.margin(),
                        };
                        let taken = match bare {
                            true => 0.0,
                            false => pad.vertical(),
                        };
                        let body = Vec2::new(
                            match bare {
                                true => size.x,
                                false => (size.x - pad.horizontal()).max(char_w),
                            },
                            (size.y - chrome_h - taken).max(row_h),
                        );
                        egui::Frame::NONE.inner_margin(margin).show(ui, |ui| {
                            ui.allocate_ui(body, |ui| {
                                ui.set_min_size(body);
                                let inner = Ctx {
                                    state,
                                    tab: Some(popup.id),
                                    is_active_tab: focused,
                                };
                                actions.extend(popup.content.ui(&inner, ui));
                            });
                        });
                        if chrome_h > 0.0 {
                            actions.extend(ask_bar(cx, ui, popup, &asks, chrome_h));
                        }
                    });
                });
            actions.extend(resize_grips(ui, popup, size, &m, Drag { flip, whole, tallest, shortest: row_h + chrome_h }));
        });

    actions
}

/// How wide the arrows and the words between them are.
fn turn_width(ui: &egui::Ui, state: &AppState, label: &str) -> f32 {
    state.metrics().icon_button * 2.0 + ask_width(ui, state, label)
}

/// The arrows to the other overloads, with which this is between them, against
/// the right of `row`.
fn turn_arrows(state: &AppState, ui: &egui::Ui, popup: &Popup, row: Rect) -> Vec<Action> {
    let mut actions = Vec::new();
    let Some(others) = &popup.overloads else { return actions };
    let theme = state.theme();
    let start = row.right() - turn_width(ui, state, &others.label());
    let font = egui::FontId::proportional(state.ui_font_size());
    let label = ui.painter().layout_no_wrap(others.label(), font, theme.text_dim);
    let arrow = Vec2::new(theme.metrics.icon_button, row.height());
    let left = Rect::from_min_size(Pos2::new(start, row.top()), arrow);
    let words = Rect::from_min_size(left.right_top(), Vec2::new(label.size().x + theme.metrics.popup_button_padding.horizontal(), row.height()));
    let right = Rect::from_min_size(words.right_top(), arrow);
    let at = Pos2::new(words.left() + theme.metrics.popup_button_padding.left, words.center().y - label.size().y / 2.0);
    ui.painter().galley(at, label, theme.text_dim);
    for (rect, glyph, tip, back) in [
        (left, crate::ui::icon::CHEVRON_LEFT, "Previous overload", true),
        (right, crate::ui::icon::CHEVRON_RIGHT, "Next overload", false),
    ] {
        if crate::ui::button::icon_at(state, ui, rect, ui.scope_id().with(tip), glyph, tip).clicked() {
            actions.push(Action::TurnOverload { view: popup.id, back });
        }
    }
    actions
}

/// What a hover offers to ask next: the four position queries a server can
/// answer about the word the popup is already about.
///
/// A hover says what a thing *is*; every one of these is the obvious next
/// question about it, and each was reachable only by dismissing the popup and
/// pressing a chord over the same word. They are commands, not a private path
/// out of this widget — the same `Command::Goto` the palette and the keymap
/// resolve — and they are asked about the popup's `origin` and `anchor`, which
/// is the word the answer on screen is about and not wherever the caret has
/// since gone.
///
/// Empty for every other kind of popup: a list of places, an install offer and
/// a scope name are not things a language server has a definition of. And only
/// what the server asked says it answers: not every one knows of types.
fn asks_for(state: &AppState, popup: &Popup) -> Vec<(&'static str, Ask)> {
    if !popup.is_answer() {
        return Vec::new();
    }
    // Only where a server could answer. A hover popup is also how a *squiggle*
    // is explained — the prose checker's, in a file no language server has ever
    // heard of — and offering to go to the definition of a misspelling is a row
    // of four buttons that can only say no.
    // They are asked where the popup's own question was, so one that is no
    // server's answer has nowhere to ask them.
    let able = popup.asked.as_ref().and_then(|asked| state.able.get(&asked.by));
    let label = |kind: Ask| if kind == Ask::TypeDefinition { "type" } else { kind.label() };
    able.map(|able| able.next.iter().map(|&kind| (label(kind), kind)).collect()).unwrap_or_default()
}

/// How wide the button for one of them is: its word, plus its own padding.
/// Asked twice — once to say how narrow the box may be, once to lay the row
/// out — so it is one answer rather than two that have to agree.
fn ask_width(ui: &egui::Ui, state: &AppState, label: &str) -> f32 {
    let font = egui::FontId::proportional(state.ui_font_size());
    ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(label.to_string(), font, egui::Color32::WHITE)
            .size()
            .x
    }) + state.theme().metrics.popup_button_padding.horizontal()
}

/// The row of them along the bottom of a hover, and the overloads' arrows.
///
/// Laid out by hand rather than by a horizontal `Ui`: every gap in the strip is
/// the popup's own padding — from the border to the first button, between two
/// buttons, and above and below them — and a layout's leading edge is the one
/// gap egui does not have a number for, so a row built out of `add_space` had
/// its first button against the border.
fn ask_bar(
    cx: &Ctx<'_>,
    ui: &mut egui::Ui,
    popup: &Popup,
    asks: &[(&'static str, Ask)],
    height: f32,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let state = cx.state;
    let theme = state.theme();
    let metrics = &theme.metrics;
    let pad = metrics.popup_padding;
    let size = state.ui_font_size();
    ui.allocate_ui(Vec2::new(ui.available_width(), height), |ui| {
        let rect = ui.max_rect();
        // Where the text goes under the row, it fades into the page rather
        // than being cut off square: a line sliced in half by a strip of
        // buttons reads as a box that is broken rather than as one with more
        // in it.
        //
        // Only while there *is* more below, which is what makes it exact: at
        // the end of the answer, and in an answer short enough not to scroll
        // at all, the last line stands a padding clear of the row and nothing
        // is drawn over it. A wash that dimmed the last line of a two-line
        // hover to say something about scrolling that was not true would be
        // worse than the square edge it replaced.
        let more_below = state
            .view(popup.id)
            .is_some_and(|v| v.scroll_y + 0.5 < v.tail);
        if more_below && metrics.popup_fade > 0.0 {
            let fade = Rect::from_min_max(
                Pos2::new(rect.left(), rect.top() - metrics.popup_fade),
                rect.right_top(),
            );
            // The page's own colour, solid against the row and transparent at
            // the top — a gradient, so four vertices and two triangles rather
            // than a stack of rectangles pretending to be one.
            let page = state.scheme().globals().in_popup().background;
            let clear = egui::Color32::from_rgba_unmultiplied(page.r(), page.g(), page.b(), 0);
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(fade.left_top(), clear);
            mesh.colored_vertex(fade.right_top(), clear);
            mesh.colored_vertex(fade.left_bottom(), page);
            mesh.colored_vertex(fade.right_bottom(), page);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(2, 1, 3);
            ui.painter().add(egui::Shape::mesh(mesh));
        }
        // No plate behind them and no rule above them: the page of the popup
        // runs on under the row, and the buttons are things sitting on it. A
        // strip in the chrome's colour along the bottom made the answer look
        // like a dialog with a button bar, which is a box you have to answer;
        // this one you can simply read and walk away from.
        //
        // They do look like buttons, though: a plate in the interface's own
        // colour that lights under the pointer, with the row's corner radius.
        // Four bare words on a page read as a sentence somebody left there,
        // and nothing says which of them can be pressed.
        let visuals = ui.visuals_mut();
        visuals.widgets.inactive.weak_bg_fill = theme.chrome_active.gamma_multiply(0.7);
        visuals.widgets.hovered.weak_bg_fill = theme.chrome_active;
        visuals.widgets.active.weak_bg_fill = theme.chrome_active;
        // Square, whatever the rest of the chrome is rounded to. They sit in
        // the corner of a box that has its own radius, a padding away from two
        // of its edges, and a second set of curves that close a millimetre
        // inside the first reads as a smaller box drawn on top rather than as
        // buttons on a page.
        let square = egui::CornerRadius::ZERO;
        visuals.widgets.inactive.corner_radius = square;
        visuals.widgets.hovered.corner_radius = square;
        visuals.widgets.active.corner_radius = square;
        let button_h = (height - pad.vertical()).max(1.0);
        let row = Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + pad.top),
            Pos2::new(rect.right() - pad.right, rect.top() + pad.top + button_h),
        );
        actions.extend(turn_arrows(state, ui, popup, row));
        let mut x = rect.left() + pad.left;
        for (label, ask) in asks {
            let w = ask_width(ui, state, label);
            let at = Rect::from_min_size(
                Pos2::new(x, rect.top() + pad.top),
                Vec2::new(w, button_h),
            );
            x += w + pad.left;
            let button = egui::Button::new(egui::RichText::new(*label).size(size).color(theme.text));
            if ui.put(at, button).clicked() {
                // A popup that has been used is not one the pointer is still
                // merely near: asking from it pins it, or the answer would
                // arrive into a box that had already gone away.
                actions.push(Action::PinPopup { view: popup.id });
                // Asked of the popup itself, not of the view it hangs off: the
                // popup is what knows the question it is an answer to, and a
                // popup hanging off another popup has no position in anything
                // to point at. `lsp_query` reads it back out
                // (`AppState::popup_asked`) and asks this question there.
                actions.push(Action::LspQuery {
                    view: popup.id,
                    kind: *ask,
                    at: None,
                    auto: false,
                });
            }
        }
    });
    actions
}

/// What the height of a popup is dragged from.
struct Drag {
    /// It is over its word, so the edge that moves is the top one.
    flip: bool,
    /// All of the answer is on screen.
    whole: bool,
    tallest: f32,
    shortest: f32,
}

/// The edges you drag: the right one is how wide this popup is, the one away
/// from its word is how tall any may get, and the corner between them is both.
///
/// What they produce is state, not a widget's memory: the popup is redrawn
/// from `AppState` every frame like everything else, so a size kept in egui
/// would be forgotten the moment the popup was reopened.
fn resize_grips(ui: &egui::Ui, popup: &Popup, size: Vec2, metrics: &crate::user::theme::Metrics, drag: Drag) -> Vec<Action> {
    let mut actions = Vec::new();
    let frame = ui.min_rect();
    let grip = Vec2::splat(metrics.grip);
    let (corner, far, diagonal) = match drag.flip {
        true => (frame.right_top(), frame.left_top(), egui::CursorIcon::ResizeNeSw),
        false => (frame.right_bottom(), frame.left_bottom(), egui::CursorIcon::ResizeNwSe),
    };
    let near = Pos2::new(frame.right(), frame.top() + frame.bottom() - corner.y);
    // The corner last: it lies over the ends of both edges.
    for (name, rect, cursor, wide, tall) in [
        ("popup_grip", Rect::from_two_pos(near, corner).expand2(Vec2::new(grip.x * 0.5, 0.0)), egui::CursorIcon::ResizeHorizontal, true, false),
        ("popup_grip_height", Rect::from_two_pos(far, corner).expand2(Vec2::new(0.0, grip.y * 0.5)), egui::CursorIcon::ResizeVertical, false, true),
        ("popup_grip_corner", Rect::from_center_size(corner, grip * 2.0), diagonal, true, true),
    ] {
        let response = ui.interact(rect, Id::unique((name, popup.id)), egui::Sense::drag());
        if response.hovered() || response.dragged() {
            // The cursor and nothing else, as at the sidebar's edge and the
            // minimap's: a lit edge would say again what the pointer has said.
            ui.ctx().set_cursor_icon(cursor);
        }
        if response.drag_started() {
            // Resizing one is using it: it stops being something that vanishes
            // when the pointer moves on.
            actions.push(Action::PinPopup { view: popup.id });
        }
        let moved = response.drag_delta();
        if !response.dragged() || moved == Vec2::ZERO {
            continue;
        }
        let h = response.interact_pointer_pos().filter(|_| tall && moved.y != 0.0).map(|at| {
            let to = if drag.flip { frame.bottom() - at.y } else { at.y - frame.top() };
            // Pulled past the end of an answer, it asks for more room and never less.
            let least = if drag.whole && to >= size.y { drag.tallest } else { drag.shortest };
            to.max(least)
        });
        let w = (wide && moved.x != 0.0).then_some(size.x + moved.x);
        if w.is_some() || h.is_some() {
            actions.push(Action::ResizePopup { view: popup.id, w, h, above: drag.flip });
        }
    }
    actions
}

/// Where a popup hangs: just under the character it was asked about, or the
/// top-left of the view when that character is scrolled out of sight.
pub fn anchor_at(view_rect: Rect, gutter: f32, caret: Option<(f32, f32)>, row_h: f32) -> Pos2 {
    match caret {
        Some((x, y)) => Pos2::new(x, y + row_h + 2.0),
        None => Pos2::new(view_rect.left() + gutter, view_rect.top()),
    }
}
