//! The shelf: one row under the tab bar, about the tab under it.
//!
//! What it is and why it exists is [`crate::state::shelf`]; this is the row of
//! pixels. It is a band of chrome the width of the window — the sentence on the
//! left, the buttons on the right — laid out with the status line's rhythm,
//! because it is the same kind of thing at the other end of the document: gaps
//! measured between the *texts*, one padding on everything that can be pressed.
//!
//! No line under it, for the reason the status line has none over it: a band of
//! chrome against the page is already an edge, and egui's separator would put a
//! second one a pixel away from it — two edges read as a seam.
//!
//! It draws nothing when the tab in front has no shelf, which is nearly always,
//! and it never asks the state for anything but that one lookup.

use crate::keymap::command::{Command, Target};
use crate::state::needle::Matching;
use crate::state::action::Action;
use crate::state::AppState;
use crate::state::shelf::Row;
use crate::state::tab::TabId;

/// How tall one row's fields and buttons are: what `shelf_height` leaves
/// between the band's edges, and never less than a line of text in a field.
fn row_height(state: &AppState, ctx: &egui::Context) -> f32 {
    let metrics = &state.theme().metrics;
    let font = egui::FontId::proportional(state.ui_font_size());
    let text = ctx.fonts_mut(|fonts| fonts.row_height(&font)) + metrics.shelf_field_padding.vertical();
    (metrics.shelf_height - metrics.shelf_padding.vertical()).max(text)
}

/// How tall the band is. The air between two rows is the air above the first,
/// so what is typed in is as far from everything around it.
pub fn height(state: &AppState, ctx: &egui::Context, view: TabId) -> f32 {
    let padding = &state.theme().metrics.shelf_padding;
    let rows = state.shelves.get(&view).map_or(1, |shelf| shelf.rows().len()) as f32;
    rows * (row_height(state, ctx) + padding.top) + padding.bottom
}

pub fn ui(state: &AppState, ui: &mut egui::Ui, view: TabId) -> Vec<Action> {
    let Some(shelf) = state.shelves.get(&view) else {
        return Vec::new();
    };
    let mut actions = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let pad = metrics.shelf_item_padding;

    // One gap, everywhere on the row: between the field and the tick box,
    // between the tick box and the buttons, between two buttons, and before
    // the sentence at the end. Measured between the *boxes* rather than
    // between the texts, which is what the status line does — the difference
    // is that a status line is words with an occasional button among them,
    // while this row is a form, and in a form the boxes are what the eye
    // spaces. Taking the padding out of the gap made the buttons of a shelf
    // touch each other at the default numbers.
    ui.spacing_mut().button_padding.x = pad;
    ui.spacing_mut().item_spacing.x = metrics.shelf_gap;

    // What is looked for, over what it becomes, over which files are looked in,
    // over the boxes for the rest: side by side they were a form wider than the window.
    //
    // Dismissing goes down first and at the very end of the row, where the
    // close button of everything else in this editor already is — and it is the
    // one control drawn as an icon rather than a caption, because it is about
    // the row and not about the tab. First, because everything to its left is
    // measured against what it leaves: a caption laid out into the whole band
    // and then cropped would be painted straight over it.
    let band = ui.available_rect_before_wrap();
    let row_h = row_height(state, ui.ctx());
    ui.spacing_mut().interact_size.y = row_h;
    let nth = |n: usize| {
        let top = band.top() + n as f32 * (row_h + metrics.shelf_padding.top);
        egui::Rect::from_x_y_ranges(band.x_range(), top..=top + row_h)
    };
    let room = nth(0);
    let side = metrics.icon_button.min(room.height());
    let close = egui::Rect::from_min_size(
        egui::pos2(room.right() - side, room.center().y - side * 0.5),
        egui::Vec2::splat(side),
    );
    let response = super::button::icon_at(
        state,
        ui,
        close,
        ui.scope_id().with(("shelf-close", view)),
        super::icon::CLOSE,
        "put this away",
    );
    if response.clicked() {
        press(state, view, &Command::DismissShelf, &mut actions);
    }
    let room = egui::Rect::from_min_max(
        room.min,
        egui::pos2(close.left() - metrics.shelf_gap, room.max.y),
    );
    if room.width() <= 0.0 {
        return actions;
    }

    // Which way round the rest is laid out is decided by what the row is
    // *for*. A row you **type** in is read from the field: the question, then
    // what can be done to it, then what came back — so the whole of it is one
    // group at the left, in that order, and nothing moves as the answer
    // changes. A row that only **reports** is the status line the other way
    // up: the sentence at the left edge, the buttons at the right, and a band
    // too narrow for both keeps the buttons.
    match shelf.field.is_some() {
        true => {
            for (n, row) in shelf.rows().into_iter().enumerate() {
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(if n == 0 { room } else { nth(n) })
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        // Never over the button at the end, however narrow the page.
                        ui.shrink_clip_rect(ui.max_rect());
                        let which = match row {
                            Row::Question => Some(Which::Query),
                            Row::Replacement => Some(Which::Replacement),
                            Row::Files => Some(Which::Include),
                            Row::Choices => None,
                        };
                        if let Some(which) = which {
                            actions.extend(field(state, ui, view, shelf, which));
                        }
                        actions.extend(buttons(state, ui, view, shelf, row, true));
                        // Where it is looking goes beside which files there.
                        let said_on = if shelf.find().is_some() { Row::Files } else { Row::Question };
                        if row == said_on {
                            message(state, ui, shelf);
                        }
                    },
                );
            }
        }
        false => {
            let right = ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(room)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
                |ui| buttons(state, ui, view, shelf, Row::Question, false),
            );
            actions.extend(right.inner);
            let left = egui::Rect::from_min_max(
                room.min,
                egui::pos2(right.response.rect.left() - metrics.shelf_gap, room.max.y),
            );
            if left.width() <= 0.0 {
                return actions;
            }
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(left)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                |ui| message(state, ui, shelf),
            );
        }
    }

    actions
}

/// Which of a shelf's boxes is being drawn: the question, what the answer
/// becomes, which files are looked in, or how many lines are shown around a
/// match. They are the same widget and differ
/// in where what is typed goes, and whether a pattern is coloured as one.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
enum Which {
    Query,
    Replacement,
    Include,
    Context,
}

/// The widget id of one of the shelf's fields: named, so the frame can tell
/// which of them has the keyboard before anything is drawn.
fn field_id(view: TabId, which: Which) -> egui::Id {
    egui::Id::unique(("shelf-field", view, which))
}

#[cfg(test)]
pub fn query_field(view: TabId) -> egui::Id {
    field_id(view, Which::Query)
}

/// Which of the shelf's fields has the keyboard, as the target its map is
/// dispatched with.
pub fn field_with_keyboard(state: &AppState, ctx: &egui::Context) -> Option<Target> {
    let view = state.active_shelf()?;
    focused_field(ctx, view).map(|(target, _)| target)
}

fn focused_field(ctx: &egui::Context, view: TabId) -> Option<(Target, egui::Id)> {
    let focused = ctx.memory(|m| m.focused())?;
    [(Which::Query, Target::Question), (Which::Replacement, Target::Beside), (Which::Include, Target::Beside), (Which::Context, Target::Beside)]
        .into_iter()
        .find(|(which, _)| field_id(view, *which) == focused)
        .map(|(_, target)| (target, focused))
}

/// Take the keyboard from the fields of a shelf that is on screen in a split
/// nobody is working in.
pub fn let_go(ctx: &egui::Context, view: TabId) {
    if let Some((_, field)) = focused_field(ctx, view) {
        ctx.memory_mut(|m| m.surrender_focus(field));
    }
}

/// One of the shelf's fields, when it has that one.
fn field(
    state: &AppState,
    ui: &mut egui::Ui,
    view: TabId,
    shelf: &crate::state::shelf::Shelf,
    which: Which,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let typed = |field: &crate::state::shelf::Field| (field.text.clone(), field.hint.clone(), field.grab);
    let Some((was, hint, grab)) = (match which {
        Which::Query => shelf.field.as_ref().map(typed),
        Which::Replacement => shelf.replace.as_ref().map(typed),
        Which::Include => shelf.find().map(|find| (find.include.clone(), "In files: *.rs, !tests…".to_string(), false)),
        // Empty follows the settings, whose number is the hint.
        Which::Context => shelf.find().map(|find| {
            let said = find.context_lines.map(|lines| lines.to_string()).unwrap_or_default();
            (said, state.find_settings.context().to_string(), false)
        }),
    }) else {
        return actions;
    };
    // Before the field reads the frame, and only the frame the row goes up: what
    // follows the chord is its. All selected, so typing replaces the last question.
    if grab {
        let id = field_id(view, which);
        ui.memory_mut(|mem| mem.request_focus(id));
        let mut field_state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        let all = egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(was.chars().count()),
        );
        field_state.cursor.set_char_range(Some(all));
        field_state.store(ui.ctx(), id);
    }
    let size = state.ui_font_size();
    // The widget edits a scratch copy and the shelf keeps the answer, exactly
    // as every other field in the editor does: state is changed by an action
    // or it is not changed.
    let mut text = was.clone();
    let width = match which {
        Which::Context => size * 3.0,
        Which::Query | Which::Replacement | Which::Include => state.theme().metrics.shelf_field_width,
    };
    // Beside the buttons of its row, which say nothing cut short.
    let beside = match which {
        Which::Query => buttons_width(state, ui, shelf, Row::Question),
        Which::Replacement => buttons_width(state, ui, shelf, Row::Replacement),
        Which::Include => buttons_width(state, ui, shelf, Row::Files),
        Which::Context => 0.0,
    };
    let width = width.min((ui.available_width() - beside).max(size * 6.0));
    // A pattern is code, and code is coloured — the same argument the editor
    // is built on, applied to the one line of it that is typed into a widget.
    // Nothing else about the field knows what mode it is in.
    // What is *searched for* may be a pattern; what it is replaced with is
    // text, so colouring it as machinery would be saying something untrue
    // about the `.` somebody typed to mean a full stop.
    let regex = which == Which::Query
        && (shelf.files().is_some_and(|f| f.mode == crate::state::shelf::Match::Regex)
            || shelf.find().is_some_and(|f| f.how.regex)
            || shelf.buffer().is_some_and(|b| b.how.regex));
    // A field is a line of text typed onto the scheme's page, in its colours,
    // so a pattern's colours read on any scheme.
    let page = state.scheme().globals();
    // What a replacement says of the groups of the pattern beside it.
    let how = shelf.find().map(|f| f.how).or(shelf.buffer().map(|b| b.how)).filter(|how| how.regex && which == Which::Replacement);
    let mut painter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
        let mut job = match regex {
            _ if how.is_some_and(|_| text.as_str().contains(['$', '\\'])) => replacement(state, ui, how.unwrap_or_default(), shelf.query(), text.as_str(), size),
            true => pattern(state, text.as_str(), size),
            false => {
                let mut job = egui::text::LayoutJob::default();
                job.append(
                    text.as_str(),
                    0.0,
                    egui::TextFormat::simple(egui::FontId::proportional(size), page.foreground),
                );
                job
            }
        };
        // One line, scrolled along: wrapped, a long question grew out of its row.
        job.break_on_newline = false;
        ui.fonts_mut(|fonts| fonts.layout_job(job))
    };
    // No ring and no box around it. The row it is in is already a band of
    // chrome against the page, and a rectangle drawn inside that is a second
    // edge a few pixels from the first — the palette's field is bare for the
    // same reason. What has the keyboard is said by the caret, which is in it.
    ui.scope(|ui| {
            let visuals = ui.visuals_mut();
            visuals.extreme_bg_color = page.background;
            visuals.override_text_color = Some(page.foreground);
            visuals.selection.bg_fill = page.selection;
            visuals.selection.stroke.color = match page.selection_foreground.a() {
                0 => page.foreground,
                _ => page.selection_foreground,
            };
            visuals.widgets.inactive.bg_stroke = egui::Stroke::NONE;
            visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
            visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
            crate::ui::caret::text_edit(
                state,
                ui,
                egui::TextEdit::singleline(&mut text)
                    .id(field_id(view, which))
                    .desired_width(width)
                    .margin(state.theme().metrics.shelf_field_padding.margin())
                    .min_size(egui::vec2(0.0, ui.spacing().interact_size.y))
                    .align(egui::Align2::LEFT_CENTER)
                    .font(egui::FontId::proportional(size))
                    .layouter(&mut painter)
                    .hint_text(egui::RichText::new(hint).size(size).color(page.gutter_foreground)),
            )
        });
    if text != was {
        actions.push(match which {
            Which::Query => Action::SetShelfQuery { view, text },
            Which::Replacement => Action::SetShelfReplacement { view, text },
            Which::Include => Action::SetShelfInclude { view, text },
            Which::Context => {
                let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                // Digits that will not parse are a number past the most there is.
                let lines = (!digits.is_empty()).then(|| digits.parse().unwrap_or(crate::user::find::MAX_CONTEXT));
                Action::SetShelfContext { view, lines }
            }
        });
    }
    if grab {
        actions.push(Action::ShelfFieldFocused { view });
    }
    actions
}

/// What can be done about it, in the order the shelf put them in.
/// `forwards` is whether the row fills from the left: the shelf's order is the
/// order they are read in, so a row that fills from the *right* draws them
/// backwards to arrive at the same reading. The caller knows which way it laid
/// the `Ui` out, and is asked rather than the layout being interrogated.
fn buttons(
    state: &AppState,
    ui: &mut egui::Ui,
    view: TabId,
    shelf: &crate::state::shelf::Shelf,
    row: Row,
    forwards: bool,
) -> Vec<Action> {
    use crate::state::shelf::Look;
    let mut actions = Vec::new();
    let theme = state.theme();
    let size = state.ui_font_size();
    let here = shelf.buttons.iter().filter(|button| button.row == row);
    let order: Vec<&crate::state::shelf::Button> = match forwards {
        true => here.collect(),
        false => here.rev().collect(),
    };
    for button in order {
        let caption = egui::RichText::new(&button.caption).size(size).color(theme.text);
        let response = match button.look {
            Look::Press => ui.add(egui::Button::new(caption).selected(button.on)),
            // The box is drawn from the answer the shelf holds; what it means
            // to tick it is the command, like everything else on the row, so
            // the copy egui writes into is thrown away.
            Look::Check => {
                let mut on = button.on;
                ui.checkbox(&mut on, caption)
            }
        };
        if let Some(hint) = &button.hint {
            super::tooltip::on(state, &response, hint.clone());
        }
        if response.clicked() {
            press(state, view, &button.command, &mut actions);
        }
        if button.command == Command::ShelfContext {
            actions.extend(field(state, ui, view, shelf, Which::Context));
        }
    }
    actions
}

/// The sentence: what this row is about, in what is left.
///
/// Cropped rather than wrapped: a row of the shelf is one line high, and a
/// message that decided otherwise would shove the document down the window. When there is no
/// room for it at all it is left out rather than drawn over the things it is
/// telling you about.
fn message(state: &AppState, ui: &mut egui::Ui, shelf: &crate::state::shelf::Shelf) {
    if shelf.message.is_empty() {
        return;
    }
    let theme = state.theme();
    let color = match shelf.busy {
        // Running says so by colour as well as by words: the row is
        // glanced at, not read, while something is happening.
        true => theme.accent,
        false => theme.text_dim,
    };
    super::words::line(state, ui, egui::RichText::new(&shelf.message).size(state.ui_font_size()).color(color));
}

/// A regular expression, coloured as the editor colours code: through the
/// scheme, by naming scopes, so it follows whatever the code is coloured with.
///
/// A tokeniser of a dozen lines rather than the colourer: the colourer answers
/// from a worker, one document at a time, about text that has a version — and
/// this is one short line being typed, needed on the frame it changes. What it
/// says is deliberately coarse: what is a *literal* here and what is machinery,
/// which is the mistake a pattern is typed with (a dot that meant a dot).
fn pattern(state: &AppState, text: &str, size: f32) -> egui::text::LayoutJob {
    let theme = state.theme();
    let colors = state.scheme();
    let literal = colors.globals().foreground;
    let escape = colors.of_named("constant").unwrap_or(literal);
    let class = colors.of_named("string").unwrap_or(literal);
    let operator = colors.of_named("keyword.operator").unwrap_or(theme.accent);
    let group = colors.of_named("keyword").unwrap_or(theme.accent);

    let mut job = egui::text::LayoutJob::default();
    let font = egui::FontId::proportional(size);
    let mut put = |run: &str, color: egui::Color32| {
        job.append(run, 0.0, egui::TextFormat::simple(font.clone(), color));
    };
    let mut chars = text.chars().peekable();
    // Inside `[…]`, where every character but the closing bracket is literal.
    let mut in_class = false;
    while let Some(c) = chars.next() {
        let mut run = String::new();
        run.push(c);
        let color = match c {
            // The backslash and what it escapes are one thing: `\.` is a dot,
            // and colouring the two halves differently would say otherwise.
            '\\' => {
                if let Some(next) = chars.next() {
                    run.push(next);
                }
                escape
            }
            '[' if !in_class => {
                in_class = true;
                class
            }
            ']' if in_class => {
                in_class = false;
                class
            }
            _ if in_class => class,
            '(' | ')' => group,
            '*' | '+' | '?' | '|' | '^' | '$' | '.' | '{' | '}' => operator,
            _ => literal,
        };
        put(&run, color);
    }
    job
}

/// A replacement with its groups and its escapes in the colours they have in the
/// pattern. A group the pattern has not is left as text.
fn replacement(state: &AppState, ui: &egui::Ui, how: Matching, query: &str, text: &str, size: f32) -> egui::text::LayoutJob {
    type Marks = Vec<(std::ops::Range<usize>, bool)>;
    let colors = state.scheme();
    let literal = colors.globals().foreground;
    let escape = colors.of_named("constant").unwrap_or(literal);
    let group = colors.of_named("keyword").unwrap_or(state.theme().accent);
    // Asked every frame, and the pattern is compiled to answer it.
    let key = egui::Id::unique(("replacement marks", ui.ctx().viewport_id()));
    let asked = (how, query.to_string(), text.to_string());
    let known = ui.data(|d| d.get_temp::<((Matching, String, String), Marks)>(key)).filter(|(of, _)| *of == asked);
    let marks = known.map(|(_, marks)| marks).unwrap_or_else(|| {
        let pattern = crate::state::needle::Pattern::new(query, how, &state.settings().word_separators);
        let marks = pattern.map(|pattern| pattern.replacement_marks(text)).unwrap_or_default();
        ui.data_mut(|d| d.insert_temp(key, (asked, marks.clone())));
        marks
    });
    let mut job = egui::text::LayoutJob::default();
    let font = egui::FontId::proportional(size);
    let mut put = |run: &str, color| job.append(run, 0.0, egui::TextFormat::simple(font.clone(), color));
    let mut at = 0;
    for (mark, is_group) in marks {
        put(&text[at..mark.start], literal);
        put(&text[mark.clone()], if is_group { group } else { escape });
        at = mark.end;
    }
    put(&text[at..], literal);
    job
}

/// What pressing one of these means: the command resolved against the state,
/// exactly as a chord or the palette resolves it.
///
/// Through the command and never around it — that is the rule the whole row is
/// built on, and the close button is not an exception to it.
/// How much of a row its buttons take, the gap before each included.
fn buttons_width(state: &AppState, ui: &egui::Ui, shelf: &crate::state::shelf::Shelf, row: Row) -> f32 {
    use crate::state::shelf::Look;
    let font = egui::FontId::proportional(state.ui_font_size());
    let spacing = ui.spacing();
    let width = |button: &crate::state::shelf::Button| {
        let caption = ui.fonts_mut(|fonts| fonts.layout_no_wrap(button.caption.to_string(), font.clone(), egui::Color32::PLACEHOLDER)).size().x;
        spacing.item_spacing.x + caption + match button.look {
            Look::Press => spacing.button_padding.x * 2.0,
            Look::Check => spacing.icon_width + spacing.icon_spacing,
        }
    };
    shelf.buttons.iter().filter(|button| button.row == row).map(width).sum()
}

fn press(state: &AppState, view: TabId, command: &Command, actions: &mut Vec<Action>) {
    // Of its own tab: another split may be the one worked in.
    let target = state.win().tabs.iter().position(|tab| tab.id == view).map_or(Target::None, Target::Tab);
    if let Some(action) = command.to_action_for(state, &target) {
        actions.push(action);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows' own edges are as far from the band as they are from each other.
    #[test]
    fn a_field_has_the_same_air_on_every_side() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let view = state.active_tab_id().unwrap();
        state.apply(Action::FindInFile { view, pick: false }, &w);
        let in_file = (view, vec![Which::Query, Which::Replacement]);
        for scale in [1.0, 1.25, 1.9] {
            check(&state, &in_file, scale);
        }
        state.apply(Action::StartSearch { scopes: Vec::new() }, &w);
        let view = state.active_tab_id().unwrap();
        check(&state, &(view, vec![Which::Query, Which::Replacement, Which::Include]), 1.25);
    }

    fn check(state: &AppState, (view, fields): &(TabId, Vec<Which>), scale: f32) {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(scale);
        let mut band = egui::Rect::NOTHING;
        for _ in 0..3 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 300.0))),
                ..Default::default()
            };
            crate::testing::frame(&ctx, raw, |ui| {
                let shown = egui::Panel::top("band")
                    .exact_size(height(state, ui.ctx(), *view))
                    .show_separator_line(false)
                    .frame(egui::Frame::NONE.inner_margin(state.theme().metrics.shelf_padding.margin()))
                    .show(ui, |ui| super::ui(state, ui, *view));
                band = shown.response.rect;
            });
        }
        let mut above = band.top();
        for which in fields {
            let rect = ctx.read_response(field_id(*view, *which)).expect("it is drawn").rect;
            let left = rect.left() - band.left();
            assert!((rect.top() - above - left).abs() < 1.01 / scale, "{which:?} at {scale}: {rect:?} in {band:?}, {above} above");
            above = rect.bottom();
        }
        // Under them, the row of boxes a search in files has.
        let boxes = state.shelves[view].rows().len() - fields.len();
        let above = above + boxes as f32 * (row_height(state, &ctx) + state.theme().metrics.shelf_padding.top);
        assert!((band.bottom() - above - state.theme().metrics.shelf_padding.bottom).abs() < 1.01 / scale, "{band:?} {above}");
    }
}
