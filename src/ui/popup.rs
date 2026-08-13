//! Popups: the editor, in a window that is not a tab.
//!
//! This file is chrome and geometry only — a frame, a title, a close button —
//! because the inside of a popup is [`TabContent::ui`], the same call the
//! central panel makes for a tab. Which is why selection, multi-caret,
//! highlighting, the wheel, the context menu and popups-within-popups all work
//! in here without a line of their own.

use egui::{Id, Order, Pos2, Rect, Stroke, Vec2};

use crate::state::action::Action;
use crate::state::popup::{Popup, PopupKind};
use crate::workers::lsp::Ask;
use crate::tabs::editor::digits;
use crate::ui::Ctx;

/// Lines measured to size the box. A constant, not the document: the width of
/// a popup must not cost a walk of what is in it.
const MEASURED: usize = 40;
/// Air inside one of the buttons a hover offers to ask next, around its word.
/// Not in `theme.json` for the reason a button's own padding never is: it is
/// the shape of the button, not a gap in the window.
///
/// The air *between* them, and between the row and the three edges of the box
/// it sits in, is the popup's own padding — one number for every gap in the
/// strip, and the same one the text beside it keeps from the border.
const ASK_PADDING: Vec2 = Vec2::new(9.0, 3.0);

/// Draw one popup over the view that opened it, anchored at `anchor` — the
/// bottom-left of the character it was asked about.
pub fn show(cx: &Ctx<'_>, ui: &egui::Ui, popup: &Popup, anchor: Pos2) -> Vec<Action> {
    let state = cx.state;
    let theme = state.theme();
    let mut actions: Vec<Action> = Vec::new();
    let focused = state.focus() == Some(popup.id);

    let font = egui::FontId::monospace(state.settings().font_size);
    let (row_h, char_w) = ui.ctx().fonts_mut(|f| {
        (
            f.row_height(&font).max(1.0),
            f.glyph_width(&font, 'M').max(1.0),
        )
    });

    // A popup is measured around the longest line it has, and `popup_max_width`
    // is what stops that being the width of the screen: past there the box
    // stops growing and the text wraps into it.
    //
    // The prose is measured at its true length on purpose. It used to be capped
    // at `popup_code_width` — the number the formatter was told to break the
    // *code* to — on the argument that a paragraph is one enormous line and
    // sizing the box to it would leave the code rattling around inside. But a
    // paragraph is not a line: what that cap actually did was wrap every
    // sentence at sixty columns in a box that had room for far more, which is
    // mail written for a terminal read on a phone — text broken twice, once by
    // a width nobody is looking at and once by the one they are. The code keeps
    // the line breaks its own formatter gave it, which is the only wrapping in
    // here anybody chose; everything else wraps at the edge of the box.
    let wraps = state.view(popup.id).is_some_and(|v| v.word_wrap);
    let doc = state
        .view(popup.id)
        .and_then(|v| state.docs.get(v.doc));
    // The longest line there is, and how many there are: what the box would
    // like to be wide enough for, and what it has to number. Bounded by
    // `MEASURED` — the width of a popup must not cost a walk of what is in it.
    let (line_count, longest) = match doc {
        Some(doc) => (
            doc.len_lines(),
            doc.text
                .lines()
                .take(MEASURED)
                .map(|l| l.len_chars())
                .max()
                .unwrap_or(0),
        ),
        None => (1, 0),
    };
    let m = state.metrics().clone();
    let pad = m.popup_padding;
    let title_h = row_h + 8.0;
    // Hover text carries no title bar: it says what is under the pointer, and
    // a strip saying "hover" over the top of that is a label on a label. The
    // ones you can *do* something with — open a location, run an install, keep
    // a peek — keep theirs, because that is where the doing lives.
    let titled = !matches!(popup.kind, PopupKind::Info | PopupKind::Hover);
    // A bare view fills the box and pays for the air around its own text (see
    // `inset` in `tabs::editor`), so the frame leaves it no margin: the strip
    // behind a complaint, the current line's wash and a selection all run to
    // the border, and only the words are inset. A peek is a real editor with a
    // gutter, and keeps the margin a frame gives it.
    let bare = popup.content.chrome().is_bare();
    // What a hover offers to ask next, along the bottom.
    let asks = asks_for(state, popup);
    // A button is its word plus its own padding; the strip is that plus the
    // popup's, top and bottom, so the row sits in the same air the text does.
    let ask_button_h = state.ui_font_size() + 4.0 + ASK_PADDING.y * 2.0;
    let ask_h = match asks.is_empty() {
        true => 0.0,
        false => ask_button_h + m.popup_padding.vertical(),
    };
    let chrome_h = if titled { title_h } else { 0.0 } + ask_h;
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
    let ask_w = match asks.is_empty() {
        true => 0.0,
        false => {
            let size = state.ui_font_size();
            let buttons: f32 = asks.iter().map(|(label, _)| ask_width(ui, size, label)).sum();
            // A gap before each of them and one after the last: the row is the
            // same number repeated, and this is what that number comes to.
            buttons + pad.left * asks.len() as f32 + pad.right
        }
    };
    let floor = if titled { m.popup_min_width } else { m.popup_min_width_bare }.max(ask_w);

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
    let width_for = |rail_w: f32| match popup.width {
        // The width is the one thing a drag decides, because it is the one
        // thing the content cannot: how wide prose wants to be is a matter of
        // taste.
        Some(w) => w.clamp(floor, screen.width()),
        None => (longest as f32 * char_w + gutter_w + rail_w + pad.horizontal() + 2.0)
            .min(m.popup_width.unwrap_or(m.popup_max_width))
            .clamp(floor, screen.width()),
    };
    let rows_in = |w: f32, rail_w: f32| -> usize {
        let Some(doc) = doc else { return 1 };
        if !wraps {
            return doc.len_lines();
        }
        let cols = ((w - gutter_w - rail_w - pad.horizontal() - 2.0) / char_w)
            .floor()
            .max(1.0) as usize;
        // Everything past `MEASURED` is worth one row, because the height is
        // capped long before that many rows fit.
        doc.text
            .lines()
            .take(MEASURED)
            .map(|l| l.len_chars().max(1).div_ceil(cols))
            .sum::<usize>()
            + doc.len_lines().saturating_sub(MEASURED)
    };

    // How tall it gets is not a choice and never was: below the character it
    // points at, or above when there is more room there, and as much of that
    // room as the answer needs. What does not fit is not cut off — the editor
    // inside grows the same rail it grows for any document taller than its
    // window, and the popup scrolls.
    let below = (screen.bottom() - anchor.y - m.popup_margin).max(0.0);
    let above = (anchor.y - row_h - screen.top() - m.popup_margin).max(0.0);
    let (mut rail_w, mut w, mut h, mut flip) = (0.0, 0.0, 0.0, false);
    for _ in 0..2 {
        w = width_for(rail_w);
        let wanted_h = rows_in(w, rail_w) as f32 * row_h
            + chrome_h
            + pad.vertical()
            + if bare { 0.0 } else { m.editor_padding.top };
        flip = wanted_h > below && above > below;
        let room = if flip { above } else { below };
        h = wanted_h.min(room).max((row_h + chrome_h).min(room.max(row_h)));
        let rail = if wanted_h > h { m.scrollbar_width } else { 0.0 };
        if rail == rail_w {
            break;
        }
        rail_w = rail;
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

    // A titled popup is one you do things in — open a location, run an
    // install, keep a peek — so it says when it is the one the keyboard is in,
    // by the colour of its border. A hover does not: it is an answer being
    // read, it takes the keyboard for a moment because the pointer is over it,
    // and ringing it in the accent for that puts a mark on the screen about
    // nothing the reader is deciding.
    let border = match focused && titled {
        true => theme.accent,
        false => theme.border,
    };
    egui::Area::new(Id::new(("popup", popup.id)))
        .order(Order::Foreground)
        .fixed_pos(pos)
        .constrain_to(screen)
        .show(ui.ctx(), |ui| {
            // The body is the editor's own background, padding included: the
            // padding is air around the text, and air of a different colour
            // than the text sits on is a border nobody asked for. The title
            // bar paints its own chrome over the top of it.
            egui::Frame::NONE
                .fill(theme.bg)
                .stroke(Stroke::new(theme.metrics.border, border))
                .corner_radius(theme.metrics.rounding(theme.metrics.popup_rounding))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 2],
                    blur: 8,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(96),
                })
                .show(ui, |ui| {
                    ui.set_min_size(size);
                    ui.set_max_size(size);
                    ui.vertical(|ui| {
                        // Nothing between the strips: a title bar, the text and
                        // the row of asks are three bands of one box, and
                        // egui's default gap would show as a hairline of page
                        // between them — as well as making the box taller than
                        // it was measured to be.
                        ui.spacing_mut().item_spacing.y = 0.0;
                        // The title bar goes edge to edge — it is chrome, and
                        // chrome inset from the border reads as floating. The
                        // padding is around the *text*, which is what it is
                        // for.
                        if titled {
                            actions.extend(title_bar(cx, ui, popup, title_h));
                        }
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
                        if !asks.is_empty() {
                            actions.extend(ask_bar(cx, ui, popup, &asks, ask_h));
                        }
                    });
                });
            actions.extend(resize_grip(ui, popup, size, m.grip));
        });

    // Enter runs the install the popup is showing — the same command the
    // button runs, and the same one the document has on screen.
    if focused {
        if let PopupKind::Install {
            language,
            plan: Some(_),
            running: false,
        } = &popup.kind
        {
            let pressed = ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            if pressed {
                actions.push(Action::RunInstall {
                    language: *language,
                });
            }
        }
    }

    // Enter opens the place the caret is on, shift+Enter peeks at it without
    // leaving. Only in a list — everywhere else Enter is a keystroke the
    // document owns.
    if focused {
        if let PopupKind::Locations(locations) = &popup.kind {
            let (open, peek) = ui.ctx().input_mut(|i| {
                (
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                    i.consume_key(egui::Modifiers::SHIFT, egui::Key::Enter),
                )
            });
            let caret = state
                .view(popup.id)
                .and_then(|v| state.docs.get(v.doc).map(|d| (v.cursor(), d)))
                .map(|(cursor, d)| {
                    let pos = cursor.min(d.len_chars());
                    (d.text.char_to_line(pos), pos)
                });
            if let (true, Some(loc), Some((_, anchor))) =
                (open || peek, caret.and_then(|(line, _)| locations.get(line)), caret)
            {
                if peek {
                    // Nested inside the list it came from: the list is still
                    // the thing being read.
                    actions.push(Action::PeekLocation {
                        origin: popup.id,
                        anchor,
                        loc: loc.clone(),
                    });
                } else {
                    actions.push(Action::RevealLocation {
                        path: loc.path.clone(),
                        line: loc.line,
                        col: loc.character,
                        utf16: true,
                    });
                    actions.push(Action::CloseAllPopups);
                }
            }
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
/// a scope name are not things a language server has a definition of.
fn asks_for(state: &crate::state::AppState, popup: &Popup) -> Vec<(&'static str, Ask)> {
    if !matches!(popup.kind, PopupKind::Hover) {
        return Vec::new();
    }
    // Only where a server could answer. A hover popup is also how a *squiggle*
    // is explained — the prose checker's, in a file no language server has ever
    // heard of — and offering to go to the definition of a misspelling is a row
    // of four buttons that can only say no.
    let language = state
        .view(popup.origin)
        .and_then(|v| state.docs.get(v.doc))
        .map(|d| d.language);
    match language.is_some_and(|l| crate::workers::lsp::spec_for(l).is_some()) {
        true => vec![
            ("definition", Ask::Definition),
            ("type", Ask::TypeDefinition),
            ("implementation", Ask::Implementation),
            ("references", Ask::References),
        ],
        false => Vec::new(),
    }
}

/// How wide the button for one of them is: its word, plus its own padding.
/// Asked twice — once to say how narrow the box may be, once to lay the row
/// out — so it is one answer rather than two that have to agree.
fn ask_width(ui: &egui::Ui, size: f32, label: &str) -> f32 {
    let font = egui::FontId::proportional(size);
    ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(label.to_string(), font, egui::Color32::WHITE)
            .size()
            .x
    }) + ASK_PADDING.x * 2.0
}

/// The row of them along the bottom of a hover.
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
            let page = theme.bg;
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
        let mut x = rect.left() + pad.left;
        for (label, ask) in asks {
            let w = ask_width(ui, size, label);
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
                actions.push(Action::LspQuery {
                    view: popup.origin,
                    kind: *ask,
                    at: Some(popup.anchor),
                    peek: false,
                    auto: false,
                });
            }
        }
    });
    actions
}

/// The edge you drag to make a popup wider or narrower.
///
/// The right edge, not the corner: height is not a thing anybody sets here, so
/// a corner grip and its diagonal cursor would be offering a gesture half of
/// which does nothing. The same edge handle the sidebar and the minimap have,
/// for the same reason and at the same width.
///
/// The width it produces is state, not a widget's memory: the popup is redrawn
/// from `AppState` every frame like everything else, so a width kept in egui
/// would be forgotten the moment the popup was reopened — and a width the frame
/// measured would undo the drag as fast as it was made.
fn resize_grip(ui: &egui::Ui, popup: &Popup, size: Vec2, grip_width: f32) -> Vec<Action> {
    let mut actions = Vec::new();
    let frame = ui.min_rect();
    let grip = Rect::from_min_max(
        Pos2::new(frame.right() - grip_width * 0.5, frame.top()),
        Pos2::new(frame.right() + grip_width * 0.5, frame.bottom()),
    );
    let response = ui.interact(
        grip,
        Id::new(("popup_grip", popup.id)),
        egui::Sense::drag(),
    );
    if response.hovered() || response.dragged() {
        // The cursor and nothing else, as at the sidebar's edge and the
        // minimap's: an edge lit up under the pointer says a second time what
        // the pointer has already said, and this one would say it in the
        // selection colour, over the popup's own border.
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if response.drag_started() {
        // Resizing one is using it: it stops being something that vanishes
        // when the pointer moves on.
        actions.push(Action::PinPopup { view: popup.id });
    }
    if response.dragged() {
        actions.push(Action::ResizePopup {
            view: popup.id,
            w: size.x + response.drag_delta().x,
        });
    }
    actions
}

fn title_bar(cx: &Ctx<'_>, ui: &mut egui::Ui, popup: &Popup, height: f32) -> Vec<Action> {
    // The chrome's one size — the title, the close button and the two buttons
    // a popup can carry are all captions, and a caption is a caption wherever
    // it is drawn. The code inside the popup is the editor's font and grows
    // with it; the bar around it is the application — see
    // `Metrics::ui_font_size`.
    let size = cx.state.ui_font_size();
    let mut actions = Vec::new();
    let theme = cx.state.theme();
    let hint = match &popup.kind {
        PopupKind::Locations(_) => Some("enter opens, shift+enter peeks"),
        // A peek is a view onto the real file, so it says so: what is typed in
        // there is typed into the file.
        PopupKind::Peek(_) => Some("live"),
        PopupKind::Install { running: true, .. } => Some("running"),
        PopupKind::Install { .. } => Some("nothing runs until you say so"),
        PopupKind::Syntaxes { running: true } => Some("fetching"),
        PopupKind::Syntaxes { .. } => Some("restart not needed"),
        PopupKind::Info | PopupKind::Hover => None,
    };
    ui.allocate_ui(Vec2::new(ui.available_width(), height), |ui| {
        ui.painter().rect_filled(ui.max_rect(), 0.0, theme.chrome);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(&popup.title)
                    .size(size)
                    .color(theme.text_dim),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(egui::RichText::new(super::icon::CLOSE).size(size)).frame(false))
                    .clicked()
                {
                    actions.push(Action::ClosePopup);
                }
                // The button that runs the command the document is showing.
                // Absent when there is nothing we can run, so the popup never
                // offers something it cannot do.
                if let PopupKind::Install {
                    language,
                    plan: Some(plan),
                    running,
                } = &popup.kind
                {
                    let label = if *running { "installing…" } else { "install" };
                    let response = ui.add_enabled(
                        !*running,
                        egui::Button::new(egui::RichText::new(label).size(size)),
                    );
                    super::tooltip::on(cx.state, &response, format!("into {}", plan.root.display()));
                    if response.clicked() {
                        actions.push(Action::RunInstall {
                            language: *language,
                        });
                    }
                }
                // A peek can be promoted to a tab, which is the one thing a
                // popup cannot do by being one.
                if let PopupKind::Peek(path) = &popup.kind {
                    let response = ui
                        .add(egui::Button::new(egui::RichText::new("open").size(size)).frame(false));
                    super::tooltip::on(cx.state, &response, path.display().to_string());
                    if response.clicked() {
                        actions.push(Action::OpenPath(path.clone()));
                        actions.push(Action::CloseAllPopups);
                    }
                }
                if let Some(hint) = hint {
                    ui.label(
                        egui::RichText::new(hint)
                            .size(size)
                            .color(theme.text_dim),
                    );
                }
            });
        });
    });
    let line = ui.min_rect().bottom();
    ui.painter().line_segment(
        [
            Pos2::new(ui.min_rect().left(), line),
            Pos2::new(ui.min_rect().right(), line),
        ],
        Stroke::new(1.0, theme.border),
    );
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
