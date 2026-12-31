//! The one place the editor says it is busy: an indicator on the status line,
//! and the list behind it of what is taking time and what last did.
//!
//! Unless taken off the line, it is there dimmed and still while nothing is running, so there is
//! somewhere to look before there is something to see. While something runs it
//! turns, and says no more than that. What counts as running is
//! `state::progress`'s to say.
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

/// How far round the mark has come at `time`. Brought down to one turn first: a
/// long session's clock is past what an `f32` can tell a step in.
fn angle(time: f64) -> f32 {
    time.rem_euclid(f64::from(TURN)) as f32 / TURN * std::f32::consts::TAU
}

/// The indicator, and the list behind it.
pub fn button(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let tasks = state.tasks();
    let theme = state.theme();
    let now = Instant::now();
    let background = state.settings().background_tasks;
    let running = tasks.running(now, background).count();
    // What has only just begun is drawn once it has gone on for long enough,
    // which nothing but the clock will say.
    if let Some(left) = tasks.next_shown(now, background) {
        ui.ctx().request_repaint_after(left);
    }

    let pad = theme.metrics.statusbar_item_padding;
    // An icon is as wide as its font is tall.
    let mark = state.ui_font_size();
    let (_, rect) = ui.allocate_space(egui::vec2(pad * 2.0 + mark, ui.available_height()));
    // A name of its own: one counted from what is drawn before it changes with
    // the tab, and an open list would be another button's.
    let window = state.win().id.0;
    let response = ui.interact(rect, egui::Id::unique(("progress", window)), egui::Sense::click());
    let hint = match running {
        0 => "nothing is running: click for what last did",
        _ => "what the editor is doing: click for the list",
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hint));

    if response.hovered() || response.is_pointer_button_down_on() {
        let visuals = ui.style().interact_selectable(&response, false);
        ui.painter().rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    }
    match running {
        0 => super::ink::mark(ui.painter(), rect.center(), super::icon::PROGRESS_REST, mark, theme.text_dim.gamma_multiply(0.45)),
        _ => {
            // Nothing else asks for the next frame, and a mark drawn once stands still.
            ui.ctx().request_repaint_after(STEP);
            let angle = angle(ui.input(|i| i.time));
            super::ink::turned(ui.painter(), rect.center(), super::icon::PROGRESS, mark, theme.accent, angle);
        }
    }
    super::tooltip::on(state, &response, hint);
    super::statusbar::menu_on(state, ui, &response);

    // Going from tab to tab is no reason to stop looking at it.
    let tabs = ui.data(|d| d.get_temp::<egui::Rect>(super::tabs_id(window)));
    let at_tabs = ui.input(|i| i.pointer.interact_pos()).zip(tabs).is_some_and(|(at, tabs)| tabs.contains(at));
    let closing = match at_tabs {
        true => egui::PopupCloseBehavior::IgnoreClicks,
        // Stopping one of several leaves the rest there to be stopped.
        false => egui::PopupCloseBehavior::CloseOnClickOutside,
    };
    egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP_END)
        .close_behavior(closing)
        .show(|ui| {
            super::menu::scrolled_to_end(state, ui, |ui| {
                // The newest last, next to what was clicked to see it.
                for task in tasks.finished(background).rev() {
                    actions.extend(row(state, ui, task, now));
                }
                if tasks.finished(background).next().is_some() {
                    ui.separator();
                }
                if running == 0 {
                    super::menu::note(ui, "Nothing is running");
                }
                for task in tasks.running(now, background) {
                    let asked = row(state, ui, task, now);
                    if matches!(asked, Some(Action::ShowTaskLog(_))) {
                        ui.close();
                    }
                    actions.extend(asked);
                }
                ui.separator();
                let chord = state.keymaps.chord_for(&Command::ShowLog, &Target::None);
                if super::menu::item(state, ui, super::menu::Mark::None, "Open Log", chord).clicked() {
                    ui.close();
                    actions.push(Action::RunCommand(Command::ShowLog));
                }
            });
        });
    actions
}

/// One job, on one row of the list: what it is, how long it has taken, then how
/// far along or what came of it, then what can be done about it.
fn row(state: &AppState, ui: &mut egui::Ui, task: &Task, now: Instant) -> Option<Action> {
    let theme = state.theme();
    let size = state.ui_font_size();
    let mut action = None;
    // A fixed width, or the menu would change size as a job walked the tree.
    let across = egui::vec2(theme.metrics.progress_row_width, ui.spacing().interact_size.y);
    ui.push_id(task.id, |ui| {
        ui.set_width(across.x);
        // From the right, so the name is cropped to what the rest leaves it.
        let from_the_right = egui::Layout::right_to_left(egui::Align::Center);
        ui.allocate_ui_with_layout(across, from_the_right, |ui| {
            if task.stoppable() && ui.button("Cancel").clicked() {
                action = Some(Action::StopTask(task.id));
            }
            if task.ended.is_none() && task.work.server.is_some() && ui.button("Log").clicked() {
                action = Some(Action::ShowTaskLog(task.id));
            }
            let (note, color) = match &task.ended {
                Some(ended) => {
                    let color = if matches!(ended, Ended::Failed(_)) { theme.error } else { theme.text_dim };
                    (super::statusbar::one_line(&ended.to_string()), color)
                }
                None if task.stopping => ("stopping…".into(), theme.text_dim),
                None => (going(task), theme.accent),
            };
            ui.allocate_ui_with_layout(egui::vec2((across.x / 2.0).min(ui.available_width()), across.y), from_the_right, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(note).size(size).color(color)).truncate());
            });
            ui.label(egui::RichText::new(time(task.taken(now))).size(size).color(theme.text_dim));
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(&task.work.what).size(size).color(theme.text)).truncate());
            });
        });
    });
    action
}

/// What a running job says of itself.
fn going(task: &Task) -> String {
    let detail = super::statusbar::one_line(&task.detail);
    match task.fraction() {
        Some(fraction) if detail.is_empty() => percent(fraction),
        Some(fraction) => format!("{} · {detail}", percent(fraction)),
        None if detail.is_empty() => "running".into(),
        None => detail,
    }
}

/// How long, as a person reads it: finer the shorter it is.
fn time(taken: std::time::Duration) -> String {
    let seconds = taken.as_secs();
    match seconds {
        0..10 => format!("{}.{} s", seconds, taken.subsec_millis() / 100),
        10..60 => format!("{seconds} s"),
        60..3600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
    }
}

/// How far along, as a person reads it: a decimal place would be a digit that
/// changes for no reason anybody can act on.
fn percent(fraction: f32) -> String {
    format!("{}%", (fraction.clamp(0.0, 1.0) * 100.0).round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::progress::{DELAY, Step, Work};
    use crate::ui::icon::{PROGRESS, PROGRESS_REST};

    /// The status line at `time`: the angle and color of its indicator's mark,
    /// and how soon it asked to be drawn again.
    fn drawn(state: &AppState, ctx: &egui::Context, time: f64) -> (f32, egui::Color32, std::time::Duration) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 300.0));
        let raw = egui::RawInput { screen_rect: Some(screen), time: Some(time), ..Default::default() };
        let out = crate::testing::frame(ctx, raw, |ui| {
            crate::ui::statusbar::ui(state, ui);
        });
        let mark = out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if [PROGRESS, PROGRESS_REST].contains(&text.galley.text()) => Some((text.angle, text.galley.job.sections[0].format.color)),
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
        let out = crate::testing::frame(ctx, raw, |ui| {
            let tabs = egui::Panel::top("tabs").exact_size(30.0).show(ui, |_| {});
            ui.data_mut(|d| d.insert_temp(crate::ui::tabs_id(state.win().id.0), tabs.response.rect));
            actions.extend(crate::ui::statusbar::ui(state, ui));
        });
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
    /// the next, keeps what is over, and leads to the log.
    #[test]
    fn the_list_says_what_runs_and_stops_it() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        words(&state, &ctx, Vec::new());
        let has = |drawn: &[String], word: &str| drawn.iter().any(|text| text == word);
        let (idle, _) = click(&state, &ctx, PROGRESS_REST);
        assert!(has(&idle, "Nothing is running") && has(&idle, "Open Log"), "{idle:?}");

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
        for word in ["Copying", "Indexing", "Pull", "failed: no such host", "running"] {
            assert!(has(&drawn, word), "{word} in {drawn:?}");
        }
        assert_eq!(drawn.iter().filter(|text| *text == "Cancel").count(), 1, "only what can be stopped");
        let (after, asked) = click(&state, &ctx, "Cancel");
        assert!(matches!(asked[..], [Action::StopTask(1)]), "asked for {} things", asked.len());
        assert!(has(&after, "Indexing"), "it closed: {after:?}");
        let (_, asked) = click(&state, &ctx, "Open Log");
        assert!(matches!(asked[..], [Action::RunCommand(Command::ShowLog)]), "asked for {} things", asked.len());
    }

    /// Another tab, however it is gone to, leaves the list open; a click on the
    /// page closes it.
    #[test]
    fn the_list_stays_open_from_tab_to_tab() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        words(&state, &ctx, Vec::new());
        click(&state, &ctx, PROGRESS_REST);
        let open = |state: &AppState| {
            words(state, &ctx, Vec::new());
            words(state, &ctx, Vec::new()).0.iter().any(|(text, _)| text == "Open Log")
        };
        assert!(open(&state));
        state.apply(Action::NewFile, &w);
        assert!(open(&state), "a tab with more on the status line closed it");
        let press = |state: &AppState, pos| {
            for pressed in [true, false] {
                let button = egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
                words(state, &ctx, vec![egui::Event::PointerMoved(pos), button]);
            }
        };
        press(&state, egui::pos2(600.0, 10.0));
        assert!(open(&state), "a click on the tabs closed it");
        press(&state, egui::pos2(1190.0, 690.0));
        assert!(!open(&state), "a click on the page left it open");
    }

    /// A job is one row whatever it has to say: its name, then what of it, on
    /// one line and apart.
    #[test]
    fn a_job_is_one_row() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let since = Instant::now().checked_sub(DELAY).unwrap();
        let long = "a very long name ".repeat(20);
        for (id, ended) in [(1, None), (2, Some(Ended::Failed("first line\nsecond ".repeat(30)))), (3, Some(Ended::Stopped))] {
            let work = Work::new(format!("job {id} {long}")).total(10).stopped_by(|| {});
            state.apply(Action::Task { id, step: Step::Started { work, since } }, &w);
            state.apply(Action::Task { id, step: Step::Advanced { done: 5, total: 10, detail: long.clone() } }, &w);
            if ended.is_some() {
                state.apply(Action::Task { id, step: Step::Finished(ended) }, &w);
            }
        }
        words(&state, &ctx, Vec::new());
        click(&state, &ctx, PROGRESS);
        for _ in 0..3 {
            words(&state, &ctx, Vec::new());
        }
        let (drawn, _) = words(&state, &ctx, Vec::new());
        let find = |word: &str| drawn.iter().find(|(text, _)| text.starts_with(word)).unwrap_or_else(|| panic!("no {word:?} in {drawn:?}")).1;
        let mut last = f32::MIN;
        for (name, note) in [("job 2", "failed: first line second"), ("job 3", "stopped"), ("job 1", "50%")] {
            let (name, note) = (find(name), find(note));
            assert!((name.center().y - note.center().y).abs() < 3.0, "{name:?} and {note:?} are on one line");
            assert!(name.right() <= note.left() && name.width() > 40.0, "{name:?} runs into {note:?}");
            assert!(name.top() >= last, "{name:?} is under the row before it");
            last = name.bottom();
        }
        assert!(find("50%").right() <= find("Cancel").left());
    }

    /// What runs goes on counting, and what is over keeps what it took.
    #[test]
    fn a_row_says_how_long_it_has_taken() {
        use std::time::Duration;
        for (millis, said) in [(0, "0.0 s"), (1_250, "1.2 s"), (9_999, "9.9 s"), (59_999, "59 s"), (125_000, "2 min 5 s"), (3_780_000, "1 h 3 min")] {
            assert_eq!(time(Duration::from_millis(millis)), said);
        }
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let begun = |ago| Instant::now().checked_sub(Duration::from_secs(ago)).unwrap();
        state.apply(Action::Task { id: 1, step: Step::Started { work: Work::new("Copying"), since: begun(125) } }, &w);
        state.apply(Action::Task { id: 2, step: Step::Started { work: Work::new("Pull"), since: begun(30) } }, &w);
        state.apply(Action::Task { id: 2, step: Step::Finished(None) }, &w);
        let later = Instant::now() + Duration::from_secs(60);
        assert_eq!([1, 2].map(|id| state.tasks().get(id).unwrap().taken(later).as_secs()), [185, 30]);
        words(&state, &ctx, Vec::new());
        click(&state, &ctx, PROGRESS);
        (0..3).for_each(|_| drop(words(&state, &ctx, Vec::new())));
        let (drawn, _) = words(&state, &ctx, Vec::new());
        let find = |word: &str| drawn.iter().find(|(text, _)| text.starts_with(word)).unwrap_or_else(|| panic!("no {word:?} in {drawn:?}")).1;
        for (name, took, note) in [("Copying", "2 min ", "running"), ("Pull", "30 s", "done")] {
            assert!(find(name).right() <= find(took).left() && find(took).right() <= find(note).left(), "{name}: {drawn:?}");
        }
    }

    /// Between what the language server says and how the file is indented, and
    /// as big at rest as it is turning.
    #[test]
    fn the_indicator_is_left_of_the_indentation() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        state.apply(Action::NewFile, &w);
        let doc = state.view(state.active_tab_id().unwrap()).unwrap().doc;
        let version = state.docs[doc].version;
        state.docs[doc].diagnostics.accept(version, Vec::new().into());
        words(&state, &ctx, Vec::new());
        let (drawn, _) = words(&state, &ctx, Vec::new());
        let left = |word: &str| drawn.iter().find(|(text, _)| text.starts_with(word)).unwrap_or_else(|| panic!("no {word:?} in {drawn:?}")).1.left();
        assert!(left(crate::ui::icon::ERROR) < left(PROGRESS_REST) && left(PROGRESS_REST) < left("Spaces"), "{drawn:?}");
        let ink = |glyph: &str| {
            let font = egui::FontId::proportional(48.0);
            ctx.fonts_mut(|fonts| fonts.layout_no_wrap(glyph.to_owned(), font, egui::Color32::WHITE)).mesh_bounds.size()
        };
        let (rest, turning) = (ink(PROGRESS_REST), ink(PROGRESS));
        assert!((rest - turning).abs().max_elem() < 3.0, "{rest:?} at rest, {turning:?} turning");
    }

    /// Dimmed and still while nothing runs, with or without a document, and
    /// asking for no frames; turning, and asking for the next, while something
    /// does, however long the editor has been open.
    #[test]
    fn the_indicator_turns_while_something_runs_and_rests_when_nothing_does() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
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
