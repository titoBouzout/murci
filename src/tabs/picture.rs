//! A picture in a tab: in the middle of it, whole, and no larger than it is,
//! until the wheel brings it closer.

use egui::emath::GuiRounding as _;
use egui::{Color32, Pos2, Rect, Sense, TextureOptions, Vec2};

use crate::keymap::command::{Command, Target};
use crate::state::action::Action;
use crate::state::tab::{Framing, TabId};
use crate::state::window::Pane;
use crate::ui::Ctx;
use crate::workers::pictures::{Picture, Shown};

use super::TabContent;

/// The side of a square of the board drawn behind what can be seen through.
const SQUARE: f32 = 8.0;

pub struct PictureTab;

impl TabContent for PictureTab {
    fn title(&self, cx: &Ctx<'_>) -> String {
        super::title_of(cx)
    }

    fn tooltip(&self, cx: &Ctx<'_>) -> Option<String> {
        super::path_of(cx)
    }

    fn ui(&self, cx: &Ctx<'_>, ui: &mut egui::Ui) -> Vec<Action> {
        let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let painter = painter.with_clip_rect(response.rect);
        let mut actions = Vec::new();
        let page = cx.state.scheme().globals();
        painter.rect_filled(response.rect, 0.0, page.background);
        if let Some(picture) = cx.tab.and_then(|tab| cx.state.doc_of(tab)).and_then(|doc| doc.picture.as_deref()) {
            let room = response.rect.shrink(cx.state.metrics().editor_padding.left.max(SQUARE));
            // A pixel of it is one of the screen's, however large the editor is drawn.
            let scale = ui.ctx().pixels_per_point();
            let size = Vec2::new(picture.width as f32, picture.height as f32) / scale;
            let framing = cx.tab.and_then(|tab| cx.state.views.get(&tab)).map(|view| view.framing).unwrap_or_default();
            let at = placed(room, size, framing, scale);
            if let Some(tab) = cx.tab {
                note_zoom(ui.ctx(), tab, fit(room, size) * framing.zoom);
            }
            if let Some(tab) = cx.tab {
                actions.extend(turned(ui, &response, room, size, framing).map(|framing| Action::FramePicture { view: tab, framing }));
                if response.double_clicked() {
                    actions.extend(Command::FitPicture.to_action_for(cx.state, &Target::Char { view: tab, pos: 0 }));
                }
            }
            if at.width() > response.rect.width() || at.height() > response.rect.height() {
                response.clone().on_hover_and_drag_cursor(if response.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
            }
            if picture.is_clear {
                board(&painter, at, page.background, page.guide);
            }
            if let Some(texture) = texture_of(ui.ctx(), picture) {
                painter.image(texture, at, whole(Vec2::splat(1.0)), Color32::WHITE);
            }
        }
        if response.clicked() || response.drag_started() {
            if cx.state.win().pane != Pane::Editor {
                actions.push(Action::FocusPane(Pane::Editor));
            }
            if !cx.state.win().chosen.is_empty() {
                actions.push(Action::ChooseTabs(Vec::new()));
            }
        }
        actions
    }
}

fn zoom_id(tab: TabId) -> egui::Id {
    egui::Id::unique(("picture zoom", tab))
}

/// How large the picture in a tab was last drawn, 1 being as large as it is.
/// The status line says so, and only the page knows the room there was.
pub fn zoom_of(ctx: &egui::Context, tab: TabId) -> Option<f32> {
    ctx.data(|d| d.get_temp(zoom_id(tab)))
}

fn note_zoom(ctx: &egui::Context, tab: TabId, zoom: f32) {
    if zoom_of(ctx, tab) != Some(zoom) {
        ctx.data_mut(|d| d.insert_temp(zoom_id(tab), zoom));
        ctx.request_repaint();
    }
}

/// How far a touchpad goes for what a notch of a wheel does.
const POINTS_PER_NOTCH: f32 = 60.0;

/// What the wheel and a drag make of what is seen: closer where the pointer is,
/// and moved along with it.
fn turned(ui: &egui::Ui, response: &egui::Response, room: Rect, size: Vec2, framing: Framing) -> Option<Framing> {
    let fitted = size * fit(room, size);
    let framing = framing.within(room.size() / fitted);
    if response.dragged_by(egui::PointerButton::Primary) && response.drag_delta() != Vec2::ZERO {
        return Some(Framing { middle: framing.middle - response.drag_delta() / (fitted * framing.zoom), ..framing }.within(room.size() / fitted));
    }
    let pointer = response.hover_pos()?;
    let notches: f32 = ui.input(|i| {
        let turns = i.events.iter().filter_map(|event| match event {
            egui::Event::MouseWheel { unit, delta, .. } => Some(match unit {
                egui::MouseWheelUnit::Line => delta.y,
                egui::MouseWheelUnit::Point => delta.y / POINTS_PER_NOTCH,
                egui::MouseWheelUnit::Page => delta.y * 3.0,
            }),
            _ => None,
        });
        turns.sum()
    });
    (notches != 0.0).then(|| framing.zoomed(notches, (pointer - room.center()) / fitted))
}

/// How large it is drawn for all of it to be seen, and never larger than it is.
fn fit(room: Rect, size: Vec2) -> f32 {
    (room.width() / size.x).min(room.height() / size.y).clamp(f32::MIN_POSITIVE, 1.0)
}

/// Where one of this size goes: on whole pixels, and centred where there is room.
fn placed(room: Rect, size: Vec2, framing: Framing, scale: f32) -> Rect {
    let fitted = size * fit(room, size);
    let shown = (fitted * framing.zoom).max(Vec2::splat(1.0));
    let middle = framing.within(room.size() / fitted).middle;
    Rect::from_min_size((room.center() - shown * middle).round_to_pixels(scale), shown)
}

fn whole(size: Vec2) -> Rect {
    Rect::from_min_size(Pos2::ZERO, size)
}

/// Handed over the first time it is drawn, and let go of with the picture.
/// `None` where the card takes nothing that long.
fn texture_of(ctx: &egui::Context, picture: &Picture) -> Option<egui::TextureId> {
    let mut shown = picture.shown.borrow_mut();
    if let Shown::Pixels(pixels) = &mut *shown {
        if pixels.resolution().iter().any(|side| *side > ctx.input(|i| i.max_texture_side)) {
            return None;
        }
        let pixels = std::mem::take(pixels);
        *shown = Shown::Texture(ctx.load_texture("picture", pixels, TextureOptions::LINEAR));
    }
    match &*shown {
        Shown::Texture(texture) => Some(texture.id()),
        Shown::Pixels(_) => None,
    }
}

/// Squares behind a picture, as one texture repeated.
fn board(painter: &egui::Painter, at: Rect, light: Color32, dark: Color32) {
    let key = egui::Id::unique("picture board");
    type Board = ([Color32; 2], egui::TextureHandle);
    let known = painter.ctx().data(|d| d.get_temp::<Board>(key)).filter(|(of, _)| *of == [light, dark]);
    let texture = known.map(|(_, texture)| texture).unwrap_or_else(|| {
        let squares = egui::ColorImage::new([2, 2], vec![light, dark, dark, light]);
        let options = TextureOptions { wrap_mode: egui::TextureWrapMode::Repeat, ..TextureOptions::NEAREST };
        let texture = painter.ctx().load_texture("picture board", squares, options);
        painter.ctx().data_mut(|d| d.insert_temp(key, ([light, dark], texture.clone())));
        texture
    });
    painter.image(texture.id(), at, whole(at.size() / (SQUARE * 2.0)), Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_centred_and_never_larger_than_it_is() {
        let room = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(400.0, 200.0));
        let small = placed(room, Vec2::new(100.0, 50.0), Framing::default(), 1.0);
        assert_eq!((small.size(), small.center()), (Vec2::new(100.0, 50.0), room.center()));
        let wide = placed(room, Vec2::new(4000.0, 1000.0), Framing::default(), 1.0);
        assert_eq!((wide.size(), wide.center()), (Vec2::new(400.0, 100.0), room.center()));
        let tall = placed(room, Vec2::new(100.0, 800.0), Framing::default(), 1.0);
        assert_eq!((tall.size(), tall.center()), (Vec2::new(25.0, 200.0), Pos2::new(210.5, 120.0)));
        // A line of one point is still seen, and no room is no crash.
        assert_eq!(placed(room, Vec2::new(8000.0, 2.0), Framing::default(), 1.0).height(), 1.0);
        assert!(placed(Rect::from_min_size(Pos2::ZERO, Vec2::ZERO), Vec2::new(5.0, 5.0), Framing::default(), 1.0).is_finite());
    }

    /// What is under the pointer stays there, and no edge comes in past the room's
    /// while there is more to see.
    #[test]
    fn the_wheel_zooms_where_the_pointer_is() {
        use egui::{Event, Modifiers, MouseWheelUnit, PointerButton};
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        let picture = Picture {
            width: 4000,
            height: 2000,
            format: "PNG",
            bytes: 1,
            is_clear: false,
            shown: std::cell::RefCell::new(Shown::Pixels(egui::ColorImage::filled([2, 1], Color32::RED))),
        };
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        assert!(Command::ZoomPicture(1.0).to_action(&state).is_none(), "of text");
        let doc = state.views[&tab].doc;
        state.docs.get_mut(doc).unwrap().picture = Some(Box::new(picture));
        let ctx = egui::Context::default();
        let clock = std::cell::Cell::new(0.0);
        let frame = |state: &mut crate::state::AppState, events: Vec<Event>| {
            clock.set(clock.get() + 1.0);
            let raw = egui::RawInput { time: Some(clock.get()), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))), events, ..Default::default() };
            let mut actions = Vec::new();
            let mut full = Rect::NOTHING;
            crate::testing::frame(&ctx, raw, |ui| {
                full = ui.available_rect_before_wrap();
                actions.extend(PictureTab.ui(&Ctx { state, tab: Some(tab), is_active_tab: true }, ui));
            });
            for action in actions {
                state.apply(action, &w);
            }
            full.shrink(state.metrics().editor_padding.left.max(SQUARE))
        };
        let size = Vec2::new(4000.0, 2000.0);
        let wheel = |by: f32| Event::MouseWheel { unit: MouseWheelUnit::Line, delta: Vec2::new(0.0, by), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Modifiers::NONE };
        let pointer = Pos2::new(500.0, 350.0);
        let room = frame(&mut state, vec![Event::PointerMoved(pointer)]);
        frame(&mut state, vec![]);
        let part = |state: &crate::state::AppState| {
            let at = placed(room, size, state.views[&tab].framing, 1.0);
            (pointer - at.min) / at.size()
        };
        let before = part(&state);
        for _ in 0..8 {
            frame(&mut state, vec![wheel(1.0)]);
        }
        let framing = state.views[&tab].framing;
        assert!((framing.zoom - 1.2f32.powi(8)).abs() < 0.01, "{framing:?}");
        // Up and down it was centred until there was more to see than room.
        let now = part(&state);
        assert!((now.x - before.x).abs() < 0.005 && (now.y - before.y).abs() < 0.06, "{now:?} was {before:?}");
        frame(&mut state, vec![wheel(3.0)]);
        assert!((part(&state) - now).length() < 0.005, "{:?} was {now:?}", part(&state));

        // Dragged past its edge, it stops there.
        let button = |pos: Pos2, pressed: bool| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let still = placed(room, size, state.views[&tab].framing, 1.0);
        frame(&mut state, vec![button(pointer, true)]);
        frame(&mut state, vec![Event::PointerMoved(pointer + Vec2::new(30.0, 0.0))]);
        let moved = placed(room, size, state.views[&tab].framing, 1.0);
        assert!((moved.min.x - still.min.x - 30.0).abs() <= 1.0 && (moved.min.y - still.min.y).abs() <= 1.0, "it follows the hand: {still:?} {moved:?}");
        frame(&mut state, vec![Event::PointerMoved(pointer + Vec2::new(9000.0, 9000.0))]);
        frame(&mut state, vec![button(pointer, false)]);
        assert_eq!(placed(room, size, state.views[&tab].framing, 1.0).min, room.min.round());

        // As small as it goes it is in the middle, and one command brings it back.
        frame(&mut state, vec![Event::PointerMoved(pointer), wheel(-500.0)]);
        let small = placed(room, size, state.views[&tab].framing, 1.0);
        assert!((small.center() - room.center()).length() < 1.0 && small.width() < room.width() / 9.0, "{small:?}");
        state.apply(Command::ZoomPicture(1.0).to_action(&state).unwrap(), &w);
        assert!(state.views[&tab].framing.zoom > 0.1);
        state.apply(Command::FitPicture.to_action(&state).unwrap(), &w);
        assert_eq!(state.views[&tab].framing, Framing::default());
    }

    /// One that fits is as many pixels of the screen as it has, with the editor
    /// drawn at any size; and one that does not is all seen.
    #[test]
    fn the_editors_zoom_does_not_change_a_picture() {
        let (w, _rx) = crate::workers::Workers::new();
        for (zoom, screen) in [(1.0, 1.0), (1.5, 1.0), (0.7, 1.0), (1.3, 2.0)] {
            for (width, whole) in [(300, true), (6000, false)] {
                let mut state = crate::state::AppState::default();
                state.apply(Action::NewFile, &w);
                let tab = state.active_tab_id().unwrap();
                let shown = std::cell::RefCell::new(Shown::Pixels(egui::ColorImage::filled([1, 1], Color32::RED)));
                let picture = Picture { width, height: 100, format: "PNG", bytes: 1, is_clear: false, shown };
                let doc = state.views[&tab].doc;
                state.docs.get_mut(doc).unwrap().picture = Some(Box::new(picture));
                let ctx = egui::Context::default();
                ctx.set_zoom_factor(zoom);
                let mut drawn = Vec::new();
                for _ in 0..2 {
                    let mut raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 900.0) / (zoom * screen))), ..Default::default() };
                    raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(screen);
                    let out = crate::testing::frame(&ctx, raw, |ui| {
                        PictureTab.ui(&Ctx { state: &state, tab: Some(tab), is_active_tab: true }, ui);
                    });
                    drawn = out.shapes.iter().filter_map(|shape| match &shape.shape {
                        egui::Shape::Rect(rect) if rect.brush.is_some() => Some(rect.rect),
                        egui::Shape::Mesh(mesh) => Some(mesh.calc_bounds()),
                        _ => None,
                    }).collect();
                }
                let at = drawn.last().unwrap_or_else(|| panic!("no picture at {zoom}"));
                let pixels = at.size() * zoom * screen;
                match whole {
                    true => assert!((pixels - Vec2::new(300.0, 100.0)).length() < 0.1, "{pixels:?} at {zoom} on {screen}"),
                    false => assert!(pixels.x < 1600.0 && pixels.x > 1400.0, "{pixels:?} at {zoom} on {screen}"),
                }
            }
        }
    }
}
