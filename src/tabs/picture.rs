//! A picture in a tab: in the middle of it, whole, and no larger than it is.

use egui::{Color32, Pos2, Rect, Sense, TextureOptions, Vec2};

use crate::state::action::Action;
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
        let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click());
        let painter = painter.with_clip_rect(response.rect);
        let page = cx.state.scheme().globals();
        painter.rect_filled(response.rect, 0.0, page.background);
        if let Some(picture) = cx.tab.and_then(|tab| cx.state.doc_of(tab)).and_then(|doc| doc.picture.as_deref()) {
            let room = response.rect.shrink(cx.state.metrics().editor_padding.left.max(SQUARE));
            let at = placed(room, Vec2::new(picture.width as f32, picture.height as f32));
            if picture.is_clear {
                board(&painter, at, page.background, page.guide);
            }
            if let Some(texture) = texture_of(ui.ctx(), picture) {
                painter.image(texture, at, whole(Vec2::splat(1.0)), Color32::WHITE);
            }
        }
        match response.clicked() && cx.state.win().pane != Pane::Editor {
            true => vec![Action::FocusPane(Pane::Editor)],
            false => Vec::new(),
        }
    }
}

/// Where one of this size goes: centred, on whole points, smaller where it must be.
fn placed(room: Rect, size: Vec2) -> Rect {
    let scale = (room.width() / size.x).min(room.height() / size.y).clamp(0.0, 1.0);
    let size = (size * scale).max(Vec2::splat(1.0));
    Rect::from_min_size((room.center() - size / 2.0).round(), size)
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
        let small = placed(room, Vec2::new(100.0, 50.0));
        assert_eq!((small.size(), small.center()), (Vec2::new(100.0, 50.0), room.center()));
        let wide = placed(room, Vec2::new(4000.0, 1000.0));
        assert_eq!((wide.size(), wide.center()), (Vec2::new(400.0, 100.0), room.center()));
        let tall = placed(room, Vec2::new(100.0, 800.0));
        assert_eq!((tall.size(), tall.center()), (Vec2::new(25.0, 200.0), Pos2::new(210.5, 120.0)));
        // A line of one point is still seen, and no room is no crash.
        assert_eq!(placed(room, Vec2::new(8000.0, 2.0)).height(), 1.0);
        assert!(placed(Rect::from_min_size(Pos2::ZERO, Vec2::ZERO), Vec2::new(5.0, 5.0)).is_finite());
    }
}
