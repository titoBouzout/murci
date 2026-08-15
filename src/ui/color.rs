//! The colour wheel, over the value it is editing.
//!
//! Not a [`crate::state::popup::Popup`], for the reason
//! [`crate::ui::report`] is not one either: a popup is a *view* — a rope,
//! carets, the editor widget — and this is a wheel and two sliders. Nothing
//! here takes the keyboard; the caret stays where it was, and Escape
//! (`close_popup`, which answers the picker first) puts it away.
//!
//! What is dragged is written straight into the document, in the notation that
//! was there — so the colour is seen in its place, next to the ones around it,
//! which is the only way to choose one. The whole drag is one undo
//! ([`crate::state::document::Grouping::Picking`]).

use egui::Pos2;

use crate::state::action::Action;
use crate::state::popup::ColorPick;
use crate::state::AppState;

pub fn show(state: &AppState, ui: &egui::Ui, pick: &ColorPick, anchor: Pos2) -> Vec<Action> {
    let mut actions: Vec<Action> = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let screen = ui.ctx().content_rect();
    let width = metrics.picker_width.min(screen.width() - 8.0);

    // The four columns, worked out before the box is placed, because they are
    // what says how tall it is: the square is what the swatch and the two bars
    // leave of the width, and it is as tall as it is wide. So one number —
    // `picker_width`, which is what the edge drags — is the whole size of the
    // thing, and there is no second one to disagree with it.
    let pad = metrics.report_padding;
    let square = columns(state, width - pad.horizontal()).2;
    let height = square + pad.vertical();

    // Under the value, or above it when there is more room up there — the same
    // flip a popup does. A pointer-opened one is placed around the pointer
    // instead, which is where the hand already is.
    let mut pos = match pick.pointer {
        Some((x, y)) => Pos2::new(x - width * 0.5, y + metrics.aim_gap),
        None => anchor,
    };
    if screen.bottom() - pos.y < height && pos.y - screen.top() > screen.bottom() - pos.y {
        let over = match pick.pointer {
            Some((_, y)) => y - metrics.aim_gap,
            None => anchor.y - state.ui_font_size(),
        };
        pos.y = (over - height).max(screen.top());
    }
    pos.x = pos
        .x
        .min(screen.right() - width - 4.0)
        .max(screen.left() + 4.0);

    // What the picker is being asked about, and what it hands back. The
    // squares below want somewhere to write to; the answer is an `Action` like
    // every other thing the interface can do, so the buffer is a local and the
    // change is reported rather than applied here.
    //
    // In HSV, because that is what a wheel is: the picked colour is the one
    // thing the document holds, and going back and forth through it loses the
    // hue of a colour with no saturation left — black is every hue at once, so
    // dragging the value to nothing and back would come up red. The
    // *conversion* is what is remembered, under the colour it is a conversion
    // of: it stands while the document still says that colour, and a value
    // that arrives from anywhere else is converted afresh.
    let response = egui::Area::new(egui::Id::new(("picker", pick.view)))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .constrain_to(screen)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(theme.chrome)
                .stroke(egui::Stroke::new(metrics.border, theme.border))
                .corner_radius(metrics.rounding(metrics.popup_rounding))
                .inner_margin(metrics.report_padding)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 2],
                    blur: 12,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(96),
                })
                .show(ui, |ui| {
                    // Four columns, side by side: what it is now, the square
                    // that picks it, and the two bars. Stacked they were a
                    // tower of full-width strips with the colour at the top and
                    // the alpha a reach away at the bottom; beside each other
                    // the whole thing is one glance and one short drag between
                    // any two of its parts.
                    if let Some(rgba) =
                        wheel(state, ui, memory(pick), width - pad.horizontal(), pick.rgba)
                    {
                        actions.push(Action::ColorPicked { rgba });
                    }
                });
            actions.extend(grip(ui, width, metrics.grip));
        })
        .response;

    // A click anywhere else is the user going back to what they were doing.
    // Not a press *inside* it — the wheel is in there — and not the click that
    // opened it, which egui reports on the frame the area first exists.
    // Grown by the grips, which straddle the right edge and the bottom-right
    // corner: a drag that starts on the outer half of one is a resize, and
    // closing the box out from under it would be the interface taking away the
    // thing being dragged.
    let clicked_out = ui.ctx().input(|i| i.pointer.any_pressed())
        && !response.rect.expand(metrics.grip).contains(
            ui.ctx()
                .pointer_interact_pos()
                .unwrap_or(Pos2::new(f32::MIN, f32::MIN)),
        );
    if clicked_out {
        actions.push(Action::ClosePicker);
    }
    actions
}

/// What you drag to make the picker bigger: the bottom-right corner, and the
/// right edge above it.
///
/// The corner is the one to reach for, because this box grows in both
/// directions at once — unlike a popup, which is only ever made wider, and
/// unlike the sidebar, which is only ever an edge. Both handles are the same
/// width the sidebar's and the minimap's are, so the gesture is the one the
/// rest of the editor already teaches; the corner is simply square.
///
/// One number comes out of either. The box is square by construction — the
/// swatch and the bars take their share of the width and the square is what is
/// left, as tall as it is wide — so a diagonal drag is not two answers to
/// reconcile: it is whichever hand moved further, which is what a diagonal
/// drag means, and pulling the corner straight down grows it exactly as
/// pulling it straight out does.
///
/// What the drag leaves behind is `picker_width` in this window's `theme.json`
/// numbers, so the next colour opens at the size the last one was left at.
fn grip(ui: &egui::Ui, width: f32, size: f32) -> Vec<Action> {
    let mut actions = Vec::new();
    let frame = ui.min_rect();
    let corner = egui::Rect::from_min_max(
        Pos2::new(frame.right() - size * 2.0, frame.bottom() - size * 2.0),
        Pos2::new(frame.right() + size * 0.5, frame.bottom() + size * 0.5),
    );
    let response = ui.interact(corner, ui.id().with("picker_corner"), egui::Sense::drag());
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
    }
    if response.dragged() {
        let drag = response.drag_delta();
        // Whichever way the hand actually went. Taking the larger of the two
        // rather than one axis means a drag straight down is a resize and not a
        // gesture that quietly does nothing.
        let delta = match drag.x.abs() > drag.y.abs() {
            true => drag.x,
            false => drag.y,
        };
        actions.push(Action::SetPickerWidth(width + delta));
    }

    // The edge above the corner. Stops where the corner starts, so the two
    // never argue over a press.
    let edge = egui::Rect::from_min_max(
        Pos2::new(frame.right() - size * 0.5, frame.top()),
        Pos2::new(frame.right() + size * 0.5, corner.top()),
    );
    let response = ui.interact(edge, ui.id().with("picker_grip"), egui::Sense::drag());
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if response.dragged() {
        actions.push(Action::SetPickerWidth(width + response.drag_delta().x));
    }
    actions
}

/// What the four columns come to inside a box `width` wide: the swatch, one
/// bar, the square, and the gap between them. Worked out before the box is
/// placed, because the square is what says how tall it is — so one number is
/// the whole size of the thing and there is no second one to disagree.
pub fn columns(state: &AppState, width: f32) -> (f32, f32, f32, f32) {
    let gap = state.theme().metrics.report_gap;
    // Wide enough to put a thumb on: the bars follow the chrome's text size
    // like everything else here, half again as wide as a caption is tall, and
    // the swatch beside them is wider still because it is the thing being read
    // rather than dragged.
    let bar = state.ui_font_size() * 1.4;
    let swatch_w = bar * 1.5;
    let square = (width - swatch_w - bar * 2.0 - gap * 3.0).max(bar * 4.0);
    (swatch_w, bar, square, gap)
}

/// The wheel itself: a swatch, the saturation-and-value square, and the hue
/// and alpha bars beside it. `Some` on the frame it was dragged, with the
/// colour it now says.
///
/// Split from the box around it so there is one colour picker in the editor
/// and not two that drift apart: this is what hangs under a value in a
/// document, and what a swatch in the settings window opens. `key` is where
/// its conversion to HSV is kept, and is the caller's because the two are
/// asking about different things.
pub fn wheel(
    state: &AppState,
    ui: &mut egui::Ui,
    key: egui::Id,
    width: f32,
    rgba: [u8; 4],
) -> Option<[u8; 4]> {
    // In HSV, because that is what a wheel is: the picked colour is the one
    // thing the caller holds, and going back and forth through it loses the
    // hue of a colour with no saturation left — black is every hue at once, so
    // dragging the value to nothing and back would come up red. The
    // *conversion* is what is remembered, under the colour it is a conversion
    // of: it stands while the caller still says that colour, and a value that
    // arrives from anywhere else is converted afresh.
    let mut hsv = remembered(ui, key, rgba);
    let (swatch_w, bar, square, gap) = columns(state, width);
    let mut changed = false;
    let mut ring = egui::Shape::Noop;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        // What it is now, at the height of everything else: no text under the
        // box saying it again — the value is where it lives, spelled the way
        // that place spells it.
        swatch(ui, egui::Vec2::new(swatch_w, square), hsv);
        let (moved, mark) = square_sv(ui, egui::Vec2::splat(square), &mut hsv);
        changed |= moved;
        ring = mark;
        changed |= bar_1d(ui, egui::Vec2::new(bar, square), &mut hsv.h, |t| {
            egui::ecolor::HsvaGamma { h: t, s: 1.0, v: 1.0, a: 1.0 }.into()
        });
        // Alpha is offered because CSS has it in every notation here, and a
        // value that had none simply grows one the moment it stops being
        // opaque — `rgb(…)` becomes `rgba(…)`, `#abc` becomes `#aabbccdd`.
        let opaque = egui::ecolor::HsvaGamma { a: 1.0, ..hsv };
        changed |= bar_1d(ui, egui::Vec2::new(bar, square), &mut hsv.a, |t| {
            egui::ecolor::HsvaGamma { a: t, ..opaque }.into()
        });
    });
    // The ring on the square, after the columns beside it: it is drawn a
    // little wider than the colour it marks, so at the right-hand edge it laps
    // over the hue bar — and what is painted last is what is on top. Anywhere
    // else this is the same shape in the same place.
    ui.painter().add(ring);
    if !changed {
        return None;
    }
    let picked = egui::Color32::from(hsv).to_srgba_unmultiplied();
    // Remembered against the colour it produced, so the next frame — which
    // sees that colour where it came from — picks this conversion up rather
    // than making its own.
    ui.ctx().data_mut(|d| d.insert_temp(key, (picked, hsv)));
    Some(picked)
}

/// Where this picker's conversion to HSV is kept, and what it is about.
fn memory(pick: &ColorPick) -> egui::Id {
    egui::Id::new(("picker_hsv", pick.view))
}

/// The colour in hand, as hue, saturation and value.
///
/// The stored conversion when it is still a conversion *of this colour*, and a
/// fresh one otherwise. That is the whole of what the slot is for: two
/// different HSV triples say `#000000`, and the one the user has been dragging
/// is the one that keeps the wheel where they left it.
fn remembered(ui: &egui::Ui, key: egui::Id, rgba: [u8; 4]) -> egui::ecolor::HsvaGamma {
    let kept = ui
        .ctx()
        .data(|d| d.get_temp::<([u8; 4], egui::ecolor::HsvaGamma)>(key))
        .filter(|(kept, _)| *kept == rgba)
        .map(|(_, hsv)| hsv);
    kept.unwrap_or_else(|| {
        let [r, g, b, a] = rgba;
        egui::Color32::from_rgba_unmultiplied(r, g, b, a).into()
    })
}

/// How many quads a gradient is drawn as, along each axis it varies in. The
/// colour along one is smooth enough that a handful of stops is a gradient and
/// not a staircase, and it is a fixed number: a picker costs the same whatever
/// size it is dragged to.
const STOPS: u32 = 12;

/// The colour as it stands, over the checkers that show what is transparent.
fn swatch(ui: &mut egui::Ui, size: egui::Vec2, hsv: egui::ecolor::HsvaGamma) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    checkers(ui.painter(), rect);
    ui.painter().rect_filled(rect, 0.0, egui::Color32::from(hsv));
}

/// Saturation across, value up: the square everything else is a modifier of.
fn square_sv(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    hsv: &mut egui::ecolor::HsvaGamma,
) -> (bool, egui::Shape) {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let mut changed = false;
    if let Some(at) = response.interact_pointer_pos() {
        hsv.s = remap(at.x, rect.left(), rect.right());
        hsv.v = remap(at.y, rect.bottom(), rect.top());
        changed = true;
    }
    if !ui.is_rect_visible(rect) {
        return (changed, egui::Shape::Noop);
    }
    let opaque = egui::ecolor::HsvaGamma { a: 1.0, ..*hsv };
    let at = |s: f32, v: f32| egui::Color32::from(egui::ecolor::HsvaGamma { s, v, ..opaque });
    let mut mesh = egui::Mesh::default();
    for xi in 0..=STOPS {
        for yi in 0..=STOPS {
            let (xt, yt) = (xi as f32 / STOPS as f32, yi as f32 / STOPS as f32);
            let x = lerp(rect.left(), rect.right(), xt);
            let y = lerp(rect.bottom(), rect.top(), yt);
            mesh.colored_vertex(Pos2::new(x, y), at(xt, yt));
            if xi < STOPS && yi < STOPS {
                let tl = yi * (STOPS + 1) + xi;
                mesh.add_triangle(tl, tl + 1, tl + STOPS + 1);
                mesh.add_triangle(tl + 1, tl + STOPS + 1, tl + STOPS + 2);
            }
        }
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    // Where it is: a ring rather than a dot, so the colour under it is the
    // colour being chosen and not the mark on top of it. Handed back rather
    // than painted, so it can go on last — see the call.
    let picked = at(hsv.s, hsv.v);
    let ring = egui::Shape::Circle(egui::epaint::CircleShape {
        center: Pos2::new(
            lerp(rect.left(), rect.right(), hsv.s),
            lerp(rect.bottom(), rect.top(), hsv.v),
        ),
        radius: (rect.width() / 16.0).clamp(3.0, 7.0),
        fill: egui::Color32::TRANSPARENT,
        stroke: egui::Stroke::new(2.0, contrast(picked)),
    });
    (changed, ring)
}

/// One of the two bars beside the square, top to bottom.
///
/// Vertical because that is what puts it *beside* the square: a horizontal bar
/// under one is a strip the width of the box, and two of them are the tower
/// this layout exists to be rid of.
fn bar_1d(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    value: &mut f32,
    color_at: impl Fn(f32) -> egui::Color32,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let mut changed = false;
    if let Some(at) = response.interact_pointer_pos() {
        *value = remap(at.y, rect.bottom(), rect.top());
        changed = true;
    }
    if !ui.is_rect_visible(rect) {
        return changed;
    }
    // The alpha bar is drawn over the checkers, so what it fades into is
    // visibly nothing rather than the colour of the box.
    checkers(ui.painter(), rect);
    let mut mesh = egui::Mesh::default();
    for i in 0..=STOPS {
        let t = i as f32 / STOPS as f32;
        let y = lerp(rect.bottom(), rect.top(), t);
        let color = color_at(t);
        mesh.colored_vertex(Pos2::new(rect.left(), y), color);
        mesh.colored_vertex(Pos2::new(rect.right(), y), color);
        if i < STOPS {
            mesh.add_triangle(2 * i, 2 * i + 1, 2 * i + 2);
            mesh.add_triangle(2 * i + 1, 2 * i + 2, 2 * i + 3);
        }
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    // A line right across it, in whatever reads against the colour it is on:
    // a pointer at one edge would be a pointer half hidden by the box.
    let y = lerp(rect.bottom(), rect.top(), *value);
    ui.painter().line_segment(
        [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
        egui::Stroke::new(2.0, contrast(color_at(*value))),
    );
    changed
}

/// Black or white, whichever can be seen on top of this colour.
fn contrast(color: egui::Color32) -> egui::Color32 {
    match egui::Rgba::from(color).intensity() < 0.5 {
        true => egui::Color32::WHITE,
        false => egui::Color32::BLACK,
    }
}

/// The grey chequerboard that says "nothing behind this", under anything drawn
/// with an alpha. Squares of a fixed size, so it reads as a texture rather than
/// as part of the colour.
fn checkers(painter: &egui::Painter, rect: egui::Rect) {
    const SIZE: f32 = 6.0;
    painter.rect_filled(rect, 0.0, egui::Color32::from_gray(60));
    let mut mesh = egui::Mesh::default();
    let (cols, rows) = (
        (rect.width() / SIZE).ceil() as usize,
        (rect.height() / SIZE).ceil() as usize,
    );
    for row in 0..rows {
        for col in 0..cols {
            if (row + col) % 2 == 0 {
                continue;
            }
            let min = Pos2::new(
                rect.left() + col as f32 * SIZE,
                rect.top() + row as f32 * SIZE,
            );
            let square = egui::Rect::from_min_max(
                min,
                Pos2::new(
                    (min.x + SIZE).min(rect.right()),
                    (min.y + SIZE).min(rect.bottom()),
                ),
            );
            mesh.add_colored_rect(square, egui::Color32::from_gray(110));
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

/// Where a pointer landed along an axis, as 0 to 1 — clamped, because a drag
/// that leaves the square is still a drag on it.
fn remap(at: f32, zero: f32, one: f32) -> f32 {
    match (one - zero).abs() < f32::EPSILON {
        true => 0.0,
        false => ((at - zero) / (one - zero)).clamp(0.0, 1.0),
    }
}
