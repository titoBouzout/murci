//! The one place the editor says it is busy: an indicator on the status line,
//! and the list behind it of what is taking time and what last did.
//!
//! It is always there, dimmed and still while nothing is running, so there is
//! somewhere to look before there is something to see. While something runs it
//! turns, with how far along everything is as a bar across its foot and a
//! percentage beside it. What counts as running is `state::progress`'s to say.
//!
//! The list is an `egui::Popup::menu` like the status line's others, so this
//! file holds no open/closed state of its own.

use std::time::Instant;

use crate::keymap::command::{Command, Target};
use crate::state::AppState;
use crate::state::action::Action;
use crate::state::progress::{Ended, Task};

/// How long the mark takes to come round once, in seconds. Slow enough not to
/// blur, fast enough that a glance says it is moving.
const TURN: f32 = 1.4;

/// How often the turning mark is drawn: each time is the whole window, and a
/// language server can be indexing for minutes.
const STEP: std::time::Duration = std::time::Duration::from_millis(100);

/// How far round something that is turning has come, from 0 to 1. Asks for the
/// next frame: nothing else would, and a mark drawn once stands still.
fn turn(ctx: &egui::Context) -> f32 {
    ctx.request_repaint_after(STEP);
    // Brought down to one turn first: a long session's clock is past what an
    // `f32` can tell a step in.
    ctx.input(|i| i.time).rem_euclid(f64::from(TURN)) as f32 / TURN
}

/// The mark of something under way, turning about `centre`.
pub fn turning(painter: &egui::Painter, centre: egui::Pos2, size: f32, color: egui::Color32) {
    let angle = turn(painter.ctx()) * std::f32::consts::TAU;
    super::ink::turned(painter, centre, super::icon::PROGRESS, size, color, angle);
}

/// The indicator, and the list behind it.
pub fn button(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let tasks = state.tasks();
    let theme = state.theme();
    let now = Instant::now();
    let running = tasks.running(now).count();
    let fraction = tasks.fraction(now);
    // What has only just begun is drawn once it has gone on for long enough,
    // which nothing but the clock will say.
    if let Some(left) = tasks.next_shown(now) {
        ui.ctx().request_repaint_after(left);
    }

    let pad = theme.metrics.statusbar_item_padding;
    let font = egui::FontId::proportional(state.ui_font_size());
    // How many, when it is not the one: a bar standing for several says less
    // than it appears to.
    let count = (running > 1).then(|| running.to_string());
    let caption = count.into_iter().chain(fraction.map(percent)).collect::<Vec<_>>().join(" · ");
    // An icon is as wide as its font is tall.
    let mark = font.size;
    let words = ui.painter().layout_no_wrap(caption, font.clone(), theme.text_dim);
    let gap = if words.size().x > 0.0 { pad } else { 0.0 };
    let width = pad * 2.0 + mark + gap + words.size().x;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, ui.available_height()), egui::Sense::click());
    let hint = match running {
        0 => "nothing is running: click for what last did",
        _ => "what the editor is doing: click for the list",
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hint));

    if response.hovered() || response.is_pointer_button_down_on() {
        let visuals = ui.style().interact_selectable(&response, false);
        ui.painter().rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    }
    let centre = egui::pos2(rect.left() + pad + mark / 2.0, rect.center().y);
    match running {
        0 => super::ink::mark(ui.painter(), centre, super::icon::PROGRESS, font.size, theme.text_dim.gamma_multiply(0.45)),
        _ => {
            turning(ui.painter(), centre, font.size, theme.accent);
            bar(ui.painter(), foot(rect, &theme.metrics), fraction, theme);
        }
    }
    if words.size().x > 0.0 {
        let at = egui::pos2(rect.left() + pad + mark + gap, rect.center().y);
        super::ink::caption_galley(ui.painter(), at, words, &font, theme.text_dim);
    }
    super::tooltip::on(state, &response, hint);

    egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP)
        // Stopping one of several leaves the rest there to be stopped.
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            super::menu::scrolled(state, ui, |ui| {
                if running == 0 {
                    super::menu::note(ui, "Nothing is running");
                }
                for task in tasks.running(now) {
                    actions.extend(row(state, ui, task));
                }
                if tasks.finished().next().is_some() {
                    ui.separator();
                    for task in tasks.finished() {
                        actions.extend(row(state, ui, task));
                    }
                }
                ui.separator();
                let chord = state.keymaps.chord_for(&Command::ShowLog, &Target::None);
                if super::menu::item(state, ui, super::menu::Mark::None, "Show Log", chord).clicked() {
                    ui.close();
                    actions.push(Action::RunCommand(Command::ShowLog));
                }
            });
        });
    actions
}

/// One job, in the list: what it is, what it is on or what came of it, how far
/// along, and what can be done about it.
fn row(state: &AppState, ui: &mut egui::Ui, task: &Task) -> Option<Action> {
    let theme = state.theme();
    let metrics = &theme.metrics;
    let width = metrics.progress_row_width;
    let size = state.ui_font_size();
    let mut action = None;
    ui.push_id(task.id, |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = metrics.menu_item_padding.top;
        // From the right, so the name is cropped to what the rest leaves it.
        let across = egui::vec2(width, ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(across, egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if task.stoppable() && ui.button("Cancel").clicked() {
                action = Some(Action::StopTask(task.id));
            }
            if task.ended.is_none() && task.work.server.is_some() && ui.button("Log").clicked() {
                action = Some(Action::ShowTaskLog(task.id));
            }
            if let Some(fraction) = task.fraction().filter(|_| task.ended.is_none()) {
                ui.label(egui::RichText::new(percent(fraction)).size(size).color(theme.text_dim));
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(&task.work.what).size(size).color(theme.text)).truncate());
            });
        });
        // One line, cropped: a menu that grew to hold the longest path would
        // change width as a job walked the tree.
        let (note, color) = match &task.ended {
            Some(Ended::Failed(why)) => (why.as_str(), theme.error),
            Some(Ended::Stopped) => ("stopped", theme.text_dim),
            Some(Ended::Done) => ("done", theme.text_dim),
            None if task.stopping => ("stopping…", theme.text_dim),
            None if task.detail.is_empty() => ("working…", theme.text_dim),
            None => (task.detail.as_str(), theme.text_dim),
        };
        let note = super::statusbar::one_line(note);
        ui.add(egui::Label::new(egui::RichText::new(note).size(size).color(color)).truncate());
        if task.ended.is_none() {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, metrics.progress_bar_height), egui::Sense::hover());
            bar(ui.painter(), rect, task.fraction(), theme);
        }
    });
    action
}

/// How far along, as a person reads it: a decimal place would be a digit that
/// changes for no reason anybody can act on.
fn percent(fraction: f32) -> String {
    format!("{}%", (fraction.clamp(0.0, 1.0) * 100.0).round() as i32)
}

/// The strip along the bottom of the button the bar is drawn in.
fn foot(rect: egui::Rect, metrics: &crate::user::theme::Metrics) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(rect.left(), rect.bottom() - metrics.progress_bar_height),
        rect.right_bottom(),
    )
}

/// How far along, drawn in the space it is given.
///
/// `None` — a job that does not know how big the work is — is a band sliding
/// along the track rather than a fill from the left, which says "something is
/// happening" without claiming to know how much of it is left.
fn bar(
    painter: &egui::Painter,
    rect: egui::Rect,
    fraction: Option<f32>,
    theme: &crate::ui::theme::Theme,
) {
    if rect.height() <= 0.0 || rect.width() <= 0.0 {
        return;
    }
    let radius = rect.height() / 2.0;
    painter.rect_filled(rect, radius, theme.accent.gamma_multiply(0.22));
    let filled = match fraction {
        Some(fraction) => egui::Rect::from_min_size(
            rect.min,
            egui::vec2(rect.width() * fraction.clamp(0.0, 1.0), rect.height()),
        ),
        None => {
            // A third of the track, walking from one end to the other and back
            // so it never jumps: `time` folded into a triangle wave.
            let width = rect.width() / 3.0;
            let sweep = 1.0 - (turn(painter.ctx()) * 2.0 - 1.0).abs();
            egui::Rect::from_min_size(
                egui::pos2(rect.left() + (rect.width() - width) * sweep, rect.top()),
                egui::vec2(width, rect.height()),
            )
        }
    };
    painter.rect_filled(filled, radius, theme.accent);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::progress::{DELAY, Step, Work};
    use crate::ui::icon::PROGRESS;

    /// The status line at `time`: the angle and color of its indicator's mark,
    /// and how soon it asked to be drawn again.
    fn drawn(state: &AppState, ctx: &egui::Context, time: f64) -> (f32, egui::Color32, std::time::Duration) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 300.0));
        let raw = egui::RawInput { screen_rect: Some(screen), time: Some(time), ..Default::default() };
        let out = crate::testing::frame(ctx, raw, |ui| {
            crate::ui::statusbar::ui(state, ui);
        });
        let mark = out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == PROGRESS => Some((text.angle, text.galley.job.sections[0].format.color)),
            _ => None,
        });
        let (angle, color) = mark.expect("the indicator is always there");
        (angle, color, out.viewport_output[&egui::ViewportId::ROOT].repaint_delay)
    }

    /// Every word a frame drew, and where.
    fn words(state: &AppState, ctx: &egui::Context, events: Vec<egui::Event>) -> (Vec<(String, egui::Rect)>, Vec<Action>) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let raw = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        let mut actions = Vec::new();
        let out = crate::testing::frame(ctx, raw, |ui| actions.extend(crate::ui::statusbar::ui(state, ui)));
        let words = out.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((text.galley.text().to_string(), text.visual_bounding_rect())),
            _ => None,
        });
        (words.collect(), actions)
    }

    /// Click the word, and answer what is drawn after and what was asked for.
    fn click(state: &AppState, ctx: &egui::Context, word: &str) -> (Vec<String>, Vec<Action>) {
        let (drawn, _) = words(state, ctx, Vec::new());
        let pos = drawn.iter().find(|(text, _)| text == word).unwrap_or_else(|| panic!("no {word:?} in {drawn:?}")).1.center();
        let mut asked = Vec::new();
        for pressed in [true, false] {
            let button = egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            asked.extend(words(state, ctx, vec![egui::Event::PointerMoved(pos), button]).1);
        }
        // A popup is measured before it is shown.
        words(state, ctx, Vec::new());
        (words(state, ctx, Vec::new()).0.into_iter().map(|(text, _)| text).collect(), asked)
    }

    /// The list says what runs, stops what can be stopped and stays open for
    /// the next, keeps what failed, and leads to the log; so does the message.
    #[test]
    fn the_list_says_what_runs_and_stops_it() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, None, &[]);
        words(&state, &ctx, Vec::new());
        let has = |drawn: &[String], word: &str| drawn.iter().any(|text| text == word);
        let (idle, _) = click(&state, &ctx, PROGRESS);
        assert!(has(&idle, "Nothing is running") && has(&idle, "Show Log"), "{idle:?}");

        let since = Instant::now().checked_sub(DELAY).unwrap();
        let begin = |state: &mut AppState, id, work| state.apply(Action::Task { id, step: Step::Started { work, since } }, &w);
        begin(&mut state, 1, Work::new("Copying").stopped_by(|| {}));
        begin(&mut state, 2, Work::new("Indexing"));
        begin(&mut state, 3, Work::new("Pull"));
        state.apply(Action::Task { id: 3, step: Step::Finished(Some(Ended::Failed("no such host".into()))) }, &w);
        // The popup takes a frame to be as tall as what is now in it.
        for _ in 0..3 {
            words(&state, &ctx, Vec::new());
        }
        let drawn: Vec<String> = words(&state, &ctx, Vec::new()).0.into_iter().map(|(text, _)| text).collect();
        for word in ["Copying", "Indexing", "Pull", "no such host"] {
            assert!(has(&drawn, word), "{word} in {drawn:?}");
        }
        assert_eq!(drawn.iter().filter(|text| *text == "Cancel").count(), 1, "only what can be stopped");
        let (after, asked) = click(&state, &ctx, "Cancel");
        assert!(matches!(asked[..], [Action::StopTask(1)]), "asked for {} things", asked.len());
        assert!(has(&after, "Indexing"), "it closed: {after:?}");
        let (_, asked) = click(&state, &ctx, "Show Log");
        assert!(matches!(asked[..], [Action::RunCommand(Command::ShowLog)]), "asked for {} things", asked.len());

        state.apply(Action::Status("saved".into()), &w);
        words(&state, &ctx, Vec::new());
        let (_, asked) = click(&state, &ctx, "saved");
        assert!(matches!(asked[..], [Action::RunCommand(Command::ShowLog)]), "asked for {} things", asked.len());
    }

    /// Dimmed and still while nothing runs, with or without a document, and
    /// asking for no frames; turning, and asking for the next, while something
    /// does, however long the editor has been open.
    #[test]
    fn the_indicator_turns_while_something_runs_and_rests_when_nothing_does() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, None, &[]);
        drawn(&state, &ctx, 1.0);
        drawn(&state, &ctx, 1.0);
        state.apply(Action::NewFile, &w);
        for n in 0..4 {
            drawn(&state, &ctx, 2.0 + f64::from(n));
        }
        let (angle, resting, delay) = drawn(&state, &ctx, 9.3);
        assert_eq!(angle, 0.0);
        assert!(delay > STEP, "nothing moves, so nothing is drawn: {delay:?}");

        let since = Instant::now().checked_sub(DELAY).unwrap();
        state.apply(Action::Task { id: 1, step: Step::Started { work: Work::new("Copying"), since } }, &w);
        for time in [10.0, 40_000_000.0] {
            let (first, color, delay) = drawn(&state, &ctx, time);
            let (second, ..) = drawn(&state, &ctx, time + STEP.as_secs_f64());
            assert_ne!(first, second, "it stands still at {time}");
            assert_ne!(color, resting);
            assert!(delay <= STEP, "{delay:?}");
        }
    }
}
