//! The caret: its shape, its blink, and the text fields that wear both.
//!
//! One caret is drawn the same way wherever the user can type — a document, the
//! command palette, the find row, a field on the settings page — because
//! `caret_style` and `caret_blink_ms` are answers about *the editor* and not
//! about the widget that happens to have the keyboard. egui draws a bar of its
//! own and knows nothing of the other two shapes, so a field here hands it a
//! caret of nothing (`Stroke::NONE`) and this paints the real one over the top.

use std::time::Duration;

use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, Vec2};

use crate::state::AppState;
use crate::user::color_scheme::Corner;
use crate::user::settings::CaretStyle;

/// Where one caret is and what it may cover: the row it sits on, from its left
/// edge to the far side of the character under it — which is what a block fills
/// and an underline underlines, and which a bar ignores.
pub struct Shape {
    pub style: CaretStyle,
    pub colour: Color32,
    /// Round a block, and how its corners are.
    pub border: Color32,
    pub corner: (Corner, f32),
    pub over: Rect,
    /// How far below the top of the row the glyphs start. A row is taller than
    /// its text, and a mark drawn on the row's own edge belongs to the line
    /// below as much as to this one.
    pub lead: f32,
    /// The character a block covers, which has to be drawn again on top of it
    /// or the caret is a hole in the text.
    pub under: Option<Under>,
}

/// The glyph a block is painted over, in the colour of the page behind it.
pub struct Under {
    pub ch: char,
    pub font: FontId,
    pub colour: Color32,
}

/// Bars, in the two widths: a hairline, which is a position rather than a mark,
/// and the width most editors draw.
fn bar_width(style: CaretStyle) -> f32 {
    match style == CaretStyle::Thin {
        true => 1.0,
        false => 2.0,
    }
}

/// How thick the underline is. Enough to read as a caret rather than as the
/// underline a link wears.
const UNDERLINE: f32 = 2.0;

/// How solid a caret is where typing does not land: still there to say where it
/// was, too faint to be taken for the one that has the keyboard. It holds still.
pub const AWAY: f32 = 0.35;

/// Paint one caret, `alpha` deep — the blink, which every caret on the screen
/// is in step with.
pub fn paint(painter: &egui::Painter, shape: &Shape, alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let colour = shape.colour.gamma_multiply(alpha);
    let Shape { over, lead, .. } = *shape;
    match shape.style {
        CaretStyle::Thin | CaretStyle::Line => {
            let size = Vec2::new(bar_width(shape.style), over.height());
            painter.rect_filled(Rect::from_min_size(over.min, size), 0.0, colour);
        }
        CaretStyle::Block => {
            crate::ui::ink::panel(painter, over, shape.corner, [true; 4], colour, Stroke::new(1.0, shape.border.gamma_multiply(alpha)));
            if let Some(under) = shape.under.as_ref().filter(|u| !u.ch.is_whitespace()) {
                painter.text(
                    over.min + Vec2::new(0.0, lead),
                    Align2::LEFT_TOP,
                    under.ch,
                    under.font.clone(),
                    under.colour.gamma_multiply(alpha),
                );
            }
        }
        CaretStyle::Underline => {
            let at = Pos2::new(over.left(), over.bottom() - lead * 0.5 - UNDERLINE);
            let size = Vec2::new(over.width(), UNDERLINE);
            painter.rect_filled(Rect::from_min_size(at, size), 0.0, colour);
        }
    }
}

/// How long the caret has been in the phase it is in — restarted the moment
/// `beat` changes, so a caret that just moved is fully drawn where it landed
/// rather than blinked off the instant it arrived.
///
/// In egui's transient memory, like the other properties of a gesture: it is a
/// phase, and a phase that is lost is one blink out of step.
pub fn phase<B>(ui: &egui::Ui, id: egui::Id, beat: B, now: f64) -> f64
where
    B: Clone + Send + Sync + PartialEq + 'static,
{
    let started = match ui.data(|d| d.get_temp::<(B, f64)>(id)) {
        Some((was, since)) if was == beat => since,
        _ => {
            ui.data_mut(|d| d.insert_temp(id, (beat, now)));
            now
        }
    };
    now - started
}

/// Ask for the one frame the blink is worth: when the caret will next look
/// different, and nothing in between.
///
/// Asked for with the frame time added back: egui subtracts its predicted frame
/// time from every deadline so as not to overshoot, which turns a request for
/// the next fade step into a request for *now* and the whole idle editor into a
/// spin at refresh rate.
pub fn keep_blinking(ui: &egui::Ui, elapsed: f64, period_ms: u64, smooth: bool) {
    let Some(next) = wake(elapsed, period_ms, smooth) else {
        return;
    };
    let slack = Duration::from_secs_f32(ui.input(|i| i.predicted_dt));
    ui.ctx().request_repaint_after(next + slack);
}

/// Something typed into, with the outline `widgets.active` gives it while it has
/// the keyboard. egui has one stroke for that outline and for the colour of
/// selected text, so a field without one had text that vanished when selected.
pub fn ringed(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> egui::Response) -> egui::Response {
    let response = outlined(ui, add);
    super::words::field(ui, &response, "");
    response
}

fn outlined(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> egui::Response) -> egui::Response {
    let response = ui
        .scope(|ui| {
            ui.visuals_mut().selection.stroke.width = 0.0;
            add(ui)
        })
        .inner;
    if response.has_focus() {
        let active = &ui.visuals().widgets.active;
        ui.painter().rect_stroke(response.rect, active.corner_radius, active.bg_stroke, egui::StrokeKind::Inside);
    }
    response
}

/// A text field that draws the editor's caret rather than egui's.
///
/// Everything else about it is the field the caller built: this only takes the
/// bar away from egui and puts the shape the settings ask for back, in the
/// editor's own colour and on the editor's own beat.
pub fn text_edit(state: &AppState, ui: &mut egui::Ui, edit: egui::TextEdit<'_>) -> egui::Response {
    let mut shown = None;
    let response = outlined(ui, |ui| {
        ui.visuals_mut().text_cursor.stroke = Stroke::NONE;
        let out = edit.show(ui);
        let response = out.response.response.clone();
        shown = Some(out);
        response
    });
    let Some(out) = shown else {
        return response;
    };
    super::words::field(ui, &response, out.galley.text());
    let Some(range) = out.cursor_range.filter(|_| response.has_focus()) else {
        return response;
    };
    let settings = state.settings();
    // The blink is the window's, not the field's: a caret blinking where the
    // keyboard is not is the interface saying typing lands there.
    let has_keyboard = ui.ctx().input(|i| i.viewport().focused).unwrap_or(true);
    let period = match has_keyboard {
        true => settings.caret_blink_ms,
        false => 0,
    };
    let now = ui.input(|i| i.time);
    let galley = &out.galley;
    let cursor = range.primary;
    // What "moved" means here: where the caret is, what it has hold of, and how
    // much text is in front of it — an edit that leaves the index alone still
    // moved the text under it.
    let beat = (cursor.index, range.secondary.index, galley.text().len(), has_keyboard);
    let elapsed = phase(ui, response.id.with("caret_beat"), beat, now);
    let alpha = match has_keyboard {
        true => alpha(elapsed, period, settings.caret_blink_smooth),
        false => AWAY,
    };
    // Where the galley was painted, which is where its cursors are: egui hangs
    // it off the left of its own rect (`TextEdit::show`).
    let offset = out.galley_pos.to_vec2() - Vec2::new(galley.rect.left(), 0.0);
    let row = galley.pos_from_cursor(cursor).translate(offset);
    // In a field that scrolls it is gone along to, whoever moved it.
    if elapsed == 0.0 {
        ui.scroll_to_rect(row, None);
    }
    let placed = galley.rows.get(galley.layout_from_cursor(cursor).row);
    let glyph = placed
        .and_then(|placed| placed.row.glyphs.get(galley.layout_from_cursor(cursor).column.0));
    // The character the caret is on, and the box it was laid out in — the one
    // the block covers. Past the last character of a row there is no glyph and
    // nothing to cover, so the block takes half a row's height of width, which
    // is about a character in every font that is not a wide one.
    let (width, lead) = match (placed, glyph) {
        (Some(placed), Some(glyph)) => {
            let top = placed.pos.y + glyph.logical_rect().top() + offset.y;
            (glyph.advance_width, top - row.top())
        }
        _ => (row.height() * 0.5, 0.0),
    };
    let shape = Shape {
        style: settings.caret_style,
        // The field's own text colour, which is the page's in a field on it.
        colour: ui.visuals().text_color(),
        border: Color32::TRANSPARENT,
        corner: (Corner::Square, 0.0),
        over: Rect::from_min_size(row.min, Vec2::new(width, row.height())),
        lead,
        under: glyph.map(|glyph| Under {
            ch: glyph.chr,
            // One field is one font throughout — a layouter of ours colours
            // runs of it, never resizes them — so the first section is the
            // font every glyph in it was laid out in.
            font: galley
                .job
                .sections
                .first()
                .map(|section| section.format.font_id.clone())
                .unwrap_or_else(|| egui::TextStyle::Body.resolve(ui.style())),
            // The page behind the text, which is what a field is filled with.
            colour: ui.visuals().extreme_bg_color,
        }),
    };
    // To the field, not `text_clip_rect`: that ends where the text does, which
    // is where a caret after the last character starts.
    paint(&ui.painter_at(response.rect), &shape, alpha);
    keep_blinking(ui, elapsed, period, settings.caret_blink_smooth);
    response
}

/// How solid the caret is drawn this frame: `1.0` on, `0.0` off, and a smooth
/// ramp between the two. `period` of zero is a caret that does not blink.
///
/// The raised cosine gives the ramp; stretching it and clipping gives the
/// plateaus, so most of a cycle is spent fully drawn or fully gone and only the
/// short passage between them costs frames.
pub fn alpha(time: f64, period_ms: u64, smooth: bool) -> f32 {
    if period_ms == 0 {
        return 1.0;
    }
    let phase = (time * 1000.0 / period_ms as f64).rem_euclid(1.0);
    // Snapping is the same cycle without the ramp: on for the first half of
    // it, gone for the second. What a terminal does, for people who read a
    // fading caret as one that is out of focus.
    if !smooth {
        return if phase < 0.5 { 1.0 } else { 0.0 };
    }
    let wave = (std::f64::consts::TAU * phase).cos() * 0.5 + 0.5;
    ((wave as f32) * FADE_SLOPE - FADE_LIFT).clamp(0.0, 1.0)
}

/// How steep the ramp is, and how far it is pushed down before clipping. Above
/// one, so the cosine reaches full and empty before its own turning points and
/// spends the rest of the cycle on the plateaus.
const FADE_SLOPE: f32 = 1.8;
const FADE_LIFT: f32 = 0.4;

/// How often the fade is redrawn, at most. A fade is a soft edge and nobody
/// reads its steps, so it does not deserve a frame per refresh: at 25 a second
/// a 1600 ms blink costs about a dozen frames in a whole cycle, and the two
/// plateaus either side of it cost nothing at all.
const FADE_STEP: Duration = Duration::from_millis(40);

/// When the caret will next *look* different, `time` into its cycle — the only
/// moment a blink is a reason to paint again.
///
/// This is the whole of what the editor does while nothing is happening, so it
/// has to be exact rather than a poll: on the plateaus the answer is the far
/// end of the plateau, seconds away, and the frame loop sleeps until then.
/// `None` is a caret that is not going to change at all, and a frame that is
/// never asked for.
pub fn wake(time: f64, period_ms: u64, smooth: bool) -> Option<Duration> {
    if period_ms == 0 {
        return None;
    }
    let period = period_ms as f64 / 1000.0;
    let phase = (time / period).rem_euclid(1.0);
    // The phases where the caret's appearance changes. A blink that snaps has
    // two, on and off; one that fades has four, the two ends of each ramp —
    // found by asking the cosine where it passes the levels the ramp clips at,
    // so the curve above stays the one definition of the shape.
    let edge = |alpha: f32| {
        let wave = (alpha + FADE_LIFT) as f64 / FADE_SLOPE as f64;
        (wave * 2.0 - 1.0).clamp(-1.0, 1.0).acos() / std::f64::consts::TAU
    };
    let (full, gone) = (edge(1.0), edge(0.0));
    let edges: &[f64] = if smooth {
        &[full, gone, 1.0 - gone, 1.0 - full]
    } else {
        &[0.0, 0.5]
    };
    // The next one round the cycle, wrapping past the end of it. An edge this
    // frame is *at* is behind us: waking a millisecond before it is a whole
    // frame spent drawing the caret this frame already drew.
    let touching = 0.001 / period;
    let next = edges
        .iter()
        .find(|&&e| e > phase + touching)
        .copied()
        .unwrap_or(edges[0] + 1.0);
    let until = Duration::from_secs_f64((next - phase) * period);
    // Mid-fade there is a frame to draw before that edge arrives; on a plateau
    // the edge itself is the next thing that happens.
    let now = alpha(time, period_ms, smooth);
    Some(if now > 0.0 && now < 1.0 {
        until.min(FADE_STEP)
    } else {
        until
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Selected text can be read on its selection, in a field with an outline
    /// and in one without.
    #[test]
    fn selected_text_in_a_field_can_be_read() {
        use crate::state::action::Action;
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let view = state.active_tab_id().unwrap();
        let selected = |state: &AppState, what: &str, settings: bool, background: Color32| {
            let ctx = egui::Context::default();
            crate::ui::icon::install(&ctx, &Default::default(), &[]);
            state.theme().apply(&ctx, false);
            // The palette fades in, and no time passes here.
            ctx.all_styles_mut(|style| style.animation_time = 0.0);
            let frame = |events: Vec<egui::Event>| {
                let raw = egui::RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 700.0))),
                    ..Default::default()
                };
                crate::testing::frame(&ctx, raw, |ui| {
                    match settings {
                        true => crate::ui::settings::ui(state, ui),
                        false => crate::ui::render(state, ui),
                    };
                })
            };
            frame(Vec::new());
            frame(Vec::new());
            let id = ctx.memory(|m| m.focused()).expect("a field has the keyboard");
            if settings {
                frame(vec![egui::Event::Text("needle".into())]);
            }
            let mut field = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
            field.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(6))));
            field.store(&ctx, id);
            let shapes = frame(Vec::new()).shapes;
            let text = shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == "needle" && text.galley.rows[0].visuals.mesh.vertices.iter().any(|v| v.color == background) => Some(text),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("nothing is selected in {what}"));
            let light = |colour: Color32| {
                let [r, g, b, _] = egui::Rgba::from(colour).to_array();
                0.2126 * r + 0.7152 * g + 0.0722 * b
            };
            for vertex in text.galley.rows[0].visuals.mesh.vertices.iter().filter(|v| v.color != background) {
                assert_eq!(vertex.color.a(), 255, "{what}");
                let (a, b) = (light(vertex.color), light(background));
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(contrast > 4.5, "{what}: {contrast}");
            }
        };
        selected(&state, "the settings", true, state.theme().selection);
        state.apply(Action::FindInFile { view, pick: false }, &w);
        state.apply(Action::SetShelfQuery { view, text: "needle".into() }, &w);
        selected(&state, "the find row", false, state.scheme().globals().selection);
        state.apply(Action::DismissShelf { view }, &w);
        state.apply(Action::OpenPalette(crate::state::palette::Kind::Command), &w);
        state.apply(Action::SetPaletteQuery("needle".into()), &w);
        selected(&state, "the palette", false, state.theme().selection);
    }

    /// The find row's caret is drawn whole wherever it is in the text, the end
    /// of it included, and a question longer than the field stays on one line.
    #[test]
    fn a_field_shows_its_caret_at_every_place_in_the_text() {
        use crate::state::action::Action;
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        // Still, or it is not there in the frame that is looked at.
        let group = crate::state::settings_page::Group::Settings;
        state.apply(Action::SetSetting { group, name: "caret_blink_ms".into(), value: 0.into() }, &w);
        state.apply(Action::NewFile, &w);
        let view = state.active_tab_id().unwrap();
        state.apply(Action::FindInFile { view, pick: false }, &w);
        let ctx = egui::Context::default();
        let frame = |state: &AppState| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 500.0))),
                ..Default::default()
            };
            crate::testing::frame(&ctx, raw, |ui| {
                crate::ui::render(state, ui);
            })
        };
        frame(&state);
        state.apply(Action::ShelfFieldFocused { view }, &w);
        let id = ctx.memory(|m| m.focused()).expect("the field has the keyboard");
        let long = "a needle in a haystack ".repeat(12);
        for (text, scale) in ["", "x", "needle", &long].into_iter().flat_map(|text| [1.0, 1.25, 1.9].map(|scale| (text, scale))) {
            state.apply(Action::SetShelfQuery { view, text: text.into() }, &w);
            ctx.set_pixels_per_point(scale);
            frame(&state);
            frame(&state);
            let chars = text.chars().count();
            let tall = ctx.read_response(id).unwrap().rect.height();
            assert!(tall < 30.0, "{chars} characters are {tall} tall");
            for at in [0, chars / 2, chars] {
                let mut field = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
                field.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(at))));
                field.store(&ctx, id);
                // The field goes along to it, and asks for the frame that shows it there.
                frame(&state);
                let field = ctx.read_response(id).unwrap().rect;
                let colour = state.scheme().globals().foreground;
                let mut seen = Vec::new();
                for clipped in frame(&state).shapes {
                    if let egui::Shape::Rect(rect) = &clipped.shape
                        && rect.fill == colour
                        && field.expand(2.0).contains_rect(rect.rect)
                    {
                        seen.push((rect.rect, clipped.clip_rect.intersect(rect.rect)));
                    }
                }
                assert!(
                    seen.iter().any(|(whole, shown)| shown.width() * scale > whole.width() * scale - 0.5 && shown.height() * scale > whole.height() * scale - 0.5),
                    "caret {at} of {chars} at {scale}: {seen:?} in {field:?}"
                );
            }
        }
    }

    /// With the find row or the file tree holding the keyboard, the caret in
    /// the text is faint and asks for no frames; without them it is itself.
    #[test]
    fn the_caret_fades_where_typing_does_not_land() {
        use crate::state::action::Action;
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let view = state.active_tab_id().unwrap();
        let ctx = egui::Context::default();
        let shown = |state: &AppState, alpha: f32| {
            let mut found = false;
            for _ in 0..4 {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 500.0))),
                    ..Default::default()
                };
                let out = crate::testing::frame(&ctx, raw, |ui| {
                    crate::ui::render(state, ui);
                });
                let colour = state.scheme().globals().caret.gamma_multiply(alpha);
                found = out.shapes.iter().any(|clipped| match &clipped.shape {
                    egui::Shape::Rect(rect) => rect.fill == colour && rect.rect.width() == bar_width(state.settings().caret_style),
                    _ => false,
                });
            }
            found
        };
        assert!(shown(&state, 1.0) && !shown(&state, AWAY));
        state.apply(Action::FindInFile { view, pick: false }, &w);
        assert!(shown(&state, AWAY) && !shown(&state, 1.0), "the find row has it");
        state.apply(Action::DismissShelf { view }, &w);
        ctx.memory_mut(|m| m.stop_text_input());
        assert!(shown(&state, 1.0));
        state.apply(Action::FocusPane(crate::state::window::Pane::Sidebar), &w);
        assert!(shown(&state, AWAY) && !shown(&state, 1.0), "the sidebar has it");
    }

    /// A blink that is mostly plateau: solid at the start of the cycle, gone at
    /// the middle, and never stuck at some permanent half-drawn grey.
    #[test]
    fn the_caret_holds_at_both_ends_of_a_blink() {
        assert_eq!(alpha(0.0, 1000, true), 1.0);
        assert_eq!(alpha(0.5, 1000, true), 0.0);
        // A whole cycle later is the same caret.
        assert_eq!(alpha(3.0, 1000, true), 1.0);
        // The ramp between them is a ramp.
        let mid = alpha(0.25, 1000, true);
        assert!(mid > 0.0 && mid < 1.0, "{mid}");
        // Most of a cycle is spent at one end or the other.
        let held = (0..100)
            .filter(|i| {
                let a = alpha(*i as f64 / 100.0, 1000, true);
                a == 0.0 || a == 1.0
            })
            .count();
        assert!(held > 55, "only {held} of 100 samples were fully on or off");
    }

    /// And a blink that snaps has no ramp at all: on for half the cycle, gone
    /// for the other half, and never anything in between.
    #[test]
    fn a_blink_that_snaps_is_only_ever_on_or_off() {
        for i in 0..100 {
            let t = i as f64 / 100.0;
            let a = alpha(t, 1000, false);
            assert!(a == 0.0 || a == 1.0, "{t}: {a}");
            assert_eq!(a, if t % 1.0 < 0.5 { 1.0 } else { 0.0 }, "{t}");
        }
        // Solid is still solid, however it was asked to blink.
        assert_eq!(alpha(0.7, 0, false), 1.0);
    }

    /// Zero is a caret that stays put.
    #[test]
    fn a_blink_of_zero_never_blinks() {
        for i in 0..20 {
            assert_eq!(alpha(i as f64 * 0.13, 0, true), 1.0);
        }
    }

    /// What an idle editor costs: the caret is the only thing moving in it, so
    /// the frames it asks for are the whole bill. A cycle's worth of wakes,
    /// walked the way the frame loop walks them — each one asked for by the
    /// frame before it — is a couple of dozen frames a second at worst, and
    /// nothing at all on the plateaus.
    #[test]
    fn an_idle_caret_asks_for_few_frames() {
        for smooth in [true, false] {
            let mut t = 0.0;
            let mut wakes = 0;
            while t < 1.6 {
                let next = wake(t, 1600, smooth).expect("a blinking caret sleeps forever");
                assert!(next > Duration::ZERO, "a wake now is a spin: {t} {smooth}");
                t += next.as_secs_f64();
                wakes += 1;
            }
            // A fade costs its steps; a snap costs its two edges.
            let ceiling = if smooth { 40 } else { 4 };
            assert!(wakes <= ceiling, "{wakes} frames in one blink ({smooth})");
        }
        // The wake lands on the change: a step through the fade never skips
        // past the plateau it ends at.
        let mut t = 0.0;
        while t < 1.6 {
            let next = wake(t, 1600, true).unwrap();
            let (before, after) = (alpha(t, 1600, true), alpha(t + next.as_secs_f64(), 1600, true));
            assert!(
                before != after || next >= FADE_STEP,
                "a frame at {t} that drew the same caret"
            );
            t += next.as_secs_f64();
        }
        // A caret that does not blink is a caret that never needs a frame.
        assert_eq!(wake(0.3, 0, true), None);
        assert_eq!(wake(0.3, 0, false), None);
    }
}
