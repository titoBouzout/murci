//! The one place the editor says it is busy: a button on the status line, and
//! the list of what is taking time behind it.
//!
//! Everything about it is written so that the ordinary case — nothing is
//! taking time, which is nearly always — costs nothing and shows nothing. The
//! button exists while there is something on `AppState::tasks`, and a job only
//! reaches that list once it has outlived `progress::Reporter::DELAY`. So a
//! paste of one file never moves anything on the line, and a paste of a folder
//! of ten thousand grows a button a fifth of a second in.
//!
//! What the button says, in the order it is read: how far along *everything*
//! is, as one bar across its foot and one percentage beside the mark; and
//! whether anything is still going, as the mark turning. It turns while a job
//! runs and stops the moment the last one ends — the same glyph either way, so
//! there is nothing to recognise, only motion to notice.
//!
//! Clicking it opens the list, centred over the button: one row per job, each
//! with what it is, what it is on right now, and its own bar. A row is a
//! report, not an entry — nothing here is clickable, because the answer to
//! "what is it doing" is the row itself.
//!
//! The list is `egui::Popup::menu`, like the status line's other two menus, so
//! it closes the way every other menu in the editor closes and this file holds
//! no open/closed state of its own.

use std::time::Instant;

use crate::state::AppState;
use crate::state::action::Action;
use crate::state::progress::Task;

/// How long the mark takes to come round once, in seconds. Slow enough not to
/// blur, fast enough that a glance says it is moving.
const TURN: f32 = 1.4;

/// How often the turning mark is drawn: each time is the whole window, and a
/// language server can be indexing for minutes.
const STEP: std::time::Duration = std::time::Duration::from_millis(100);

/// The button, and the list behind it. Draws nothing and returns nothing while
/// nothing is happening.
///
/// It goes to the left of the status line's message, which is where the editor
/// already says what it has just done — so "what it is doing" and "what it
/// did" are read as one thing, at the end of the line, rather than from two
/// corners of the window.
pub fn button(state: &AppState, ui: &mut egui::Ui) -> Vec<Action> {
    let mut actions = Vec::new();
    let tasks = state.tasks();
    if tasks.is_empty() {
        return actions;
    }
    let theme = state.theme();
    let running = tasks.running();
    // Nothing running and a list that is not empty is the linger: everything
    // on it is done, so the button says so — a full bar and no number — until
    // it sweeps itself away.
    let fraction = match running {
        0 => Some(1.0),
        _ => tasks.fraction(),
    };

    // A frame every `STEP` while something is running, because the mark is
    // turning and nothing else would ask for one; and one more when the last
    // job's linger runs out, so the button takes itself off the line without
    // the user having to move the pointer to find out it is gone.
    match running {
        0 => ui.ctx().request_repaint_after(crate::state::progress::LINGER),
        _ => ui.ctx().request_repaint_after(STEP),
    }

    let pad = theme.metrics.statusbar_item_padding;
    let font = egui::FontId::proportional(state.ui_font_size());
    // The percentage only when there is one to give: a job that does not know
    // how big it is has the mark and the moving bar, which is what "working,
    // no idea how long" honestly looks like.
    let caption = match (fraction, running) {
        (_, 0) => String::new(),
        (Some(fraction), 1) => percent(fraction),
        // How many jobs, then how far along they are together. The count is
        // there because one bar standing for three jobs is a bar that says
        // less than it appears to, and because "3" is the reason to open the
        // list.
        (Some(fraction), n) => format!("{n} · {}", percent(fraction)),
        (None, 1) => String::new(),
        (None, n) => format!("{n}"),
    };
    let mark = ui
        .painter()
        .layout_no_wrap(super::icon::PROGRESS.into(), font.clone(), theme.text_dim);
    let words = ui
        .painter()
        .layout_no_wrap(caption, font, theme.text_dim);
    let gap = match words.size().x {
        0.0 => 0.0,
        _ => pad,
    };
    let width = pad * 2.0 + mark.size().x + gap + words.size().x;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, ui.available_height()),
        egui::Sense::click(),
    );

    // The plate the rest of the line's clickable items wear, asked for the
    // same way they ask for it: a `selectable_label` that is never selected,
    // hovered or held. Painted rather than laid out because the caption is a
    // turning glyph rather than a string.
    let visuals = ui.style().interact_selectable(&response, false);
    if response.hovered() || response.is_pointer_button_down_on() {
        ui.painter()
            .rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
    }

    // The mark, turning while anything is running and still when nothing is.
    // `i.time` rather than a counter of frames: it is the clock, so the turn
    // takes the same time on a machine painting sixty frames a second and on
    // one painting six.
    let angle = match running {
        0 => 0.0,
        _ => (ui.input(|i| i.time) as f32 / TURN).fract() * std::f32::consts::TAU,
    };
    let centre = egui::pos2(rect.left() + pad + mark.size().x / 2.0, rect.center().y);
    ui.painter().add(
        egui::epaint::TextShape::new(centre - mark.size() / 2.0, mark.clone(), theme.text_dim)
            .with_angle_and_anchor(angle, egui::Align2::CENTER_CENTER),
    );
    if words.size().x > 0.0 {
        let at = egui::pos2(
            rect.left() + pad + mark.size().x + gap,
            rect.center().y - words.size().y / 2.0,
        );
        ui.painter().galley(at, words, theme.text_dim);
    }

    // The bar: across the foot of the whole button, so it is read as belonging
    // to the line rather than as an underline of the number. The track is the
    // accent it fills with, faintly, so there is something to fill even at 0%
    // and the pair moves when the accent does.
    bar(ui.painter(), foot(rect, &theme.metrics), fraction, theme);

    super::tooltip::on(
        state,
        &response,
        match running {
            0 => "what the editor was doing: click for the list",
            _ => "what the editor is doing: click for the list",
        },
    );

    // Centred over the button, which is what a report about the thing under it
    // should be: `TOP` rather than `TOP_START`, and the only align in the
    // editor that is neither.
    let open = egui::Popup::menu(&response)
        .align(egui::RectAlign::TOP)
        .show(|ui| {
            super::menu::scrolled(state, ui, |ui| {
                for task in tasks.tasks() {
                    row(state, ui, task);
                }
            });
        })
        .is_some();

    // Nothing else in the editor is watching the clock these are measured
    // against, so the button that draws them is what says one has gone stale.
    // Never while the list is open: a row vanishing from under the pointer of
    // somebody reading it is the one moment a finished job is worth keeping.
    if !open && tasks.expired(Instant::now()) {
        actions.push(Action::SweepTasks);
    }
    actions
}

/// One job, in the list: what it is, what it is on, and how far along.
fn row(state: &AppState, ui: &mut egui::Ui, task: &Task) {
    let theme = state.theme();
    let metrics = &theme.metrics;
    let width = metrics.progress_row_width;
    ui.scope(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = metrics.menu_item_padding.top;
        ui.horizontal(|ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&task.what)
                        .size(state.ui_font_size())
                        .color(theme.text),
                )
                .truncate(),
            );
            // The number at the far end of the row, where the eye can run down
            // a column of them rather than hunting for each one after a name
            // of its own length.
            if let Some(fraction) = task.fraction() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(percent(fraction))
                            .size(state.ui_font_size())
                            .color(theme.text_dim),
                    );
                });
            }
        });
        // What it is on right now, or what went wrong with it. One line,
        // cropped: it is a path, and a menu that grew to hold the longest one
        // would be a menu that changed width as the job walked the tree.
        let (note, color) = match (&task.error, task.detail.as_str()) {
            (Some(error), _) => (error.as_str(), theme.error),
            (None, "") if task.running() => ("working…", theme.text_dim),
            (None, "") => ("done", theme.text_dim),
            (None, detail) => (detail, theme.text_dim),
        };
        ui.add(
            egui::Label::new(
                egui::RichText::new(note)
                    .size(state.ui_font_size())
                    .color(color),
            )
            .truncate(),
        );
        let (bar_rect, _) = ui.allocate_exact_size(
            egui::vec2(width, metrics.progress_bar_height),
            egui::Sense::hover(),
        );
        bar(ui.painter(), bar_rect, task.fraction(), theme);
    });
}

/// How far along, as a person reads it. Whole numbers: a bar is glanced at,
/// and a decimal place on it is a digit that changes for no reason anybody
/// can act on.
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
/// happening" without claiming to know how much of it is left. A bar that
/// guessed would be a bar that lies for as long as the job runs.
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
            let phase = (painter.ctx().input(|i| i.time) as f32 / TURN).fract();
            let sweep = 1.0 - (phase * 2.0 - 1.0).abs();
            egui::Rect::from_min_size(
                egui::pos2(rect.left() + (rect.width() - width) * sweep, rect.top()),
                egui::vec2(width, rect.height()),
            )
        }
    };
    painter.rect_filled(filled, radius, theme.accent);
}
