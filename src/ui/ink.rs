//! Icons and captions set on one line by what is drawn, not by the line box
//! around it: the box is sized for the text font and the icon font sits high
//! in it, so centring boxes leaves every icon above the name beside it.

use std::sync::Arc;

use egui::{Align, Atom, Color32, FontId, Galley, Painter, Pos2, Vec2, emath::Rot2, epaint::TextShape};

/// An icon with the middle of its ink at `center`.
pub fn mark(painter: &Painter, center: Pos2, glyph: &str, size: f32, color: Color32) {
    turned(painter, center, glyph, size, color, 0.0);
}

/// The icon of something that is a link: `glyph` with a chain cut out of its
/// lower part, where a folder is solid whether it is shut or open. `paper` is
/// what the icon lies on.
pub fn linked(painter: &Painter, center: Pos2, glyph: &str, size: f32, color: Color32, paper: Color32) {
    mark(painter, center, glyph, size, color);
    mark(painter, center + Vec2::new(0.0, size * CHAIN_DROP), super::icon::LINK, size * CHAIN, paper);
}

/// The chain's size and how far under the middle it goes, of the icon's size.
const CHAIN: f32 = 0.62;
const CHAIN_DROP: f32 = 0.125;

/// An icon turned about the middle of its ink by `angle` radians.
pub fn turned(painter: &Painter, center: Pos2, glyph: &str, size: f32, color: Color32, angle: f32) {
    let galley = painter.layout_no_wrap(glyph.to_owned(), FontId::proportional(size), color);
    let corner = center - Rot2::from_angle(angle) * middle(&galley).to_vec2();
    let corner = Pos2::new(settle(painter, corner.x), settle(painter, corner.y));
    painter.add(TextShape::new(corner, galley, color).with_angle(angle));
}

/// An icon for a button or a label, level with the text in `font` that follows it.
pub fn atom(glyph: &'static str, font: FontId, color: Color32) -> Atom<'static> {
    Atom::paint(Vec2::splat(font.size), move |ui, args| {
        let painter = ui.painter();
        let center = args.rect.center() - Vec2::new(0.0, cap_drop(painter, &font));
        mark(painter, center, glyph, font.size, color);
    })
}

/// One line of text with its capitals centred on `at.y`, starting or ending
/// at `at.x`. Answers where the text ends up.
pub fn caption(painter: &Painter, at: Pos2, align: Align, text: impl ToString, font: &FontId, color: Color32) -> egui::Rect {
    let galley = painter.layout_no_wrap(text.to_string(), font.clone(), color);
    let left = align.align_size_within_range(galley.size().x, egui::Rangef::point(at.x)).min;
    caption_galley(painter, Pos2::new(left, at.y), galley, font, color)
}

/// The same for a line already laid out in `font`, from its left end.
pub fn caption_galley(painter: &Painter, at: Pos2, galley: Arc<Galley>, font: &FontId, color: Color32) -> egui::Rect {
    let corner = seat(painter, at, &galley, font);
    let rect = egui::Rect::from_min_size(corner, galley.size());
    painter.galley(corner, galley, color);
    rect
}

/// Where a line laid out in `font` is drawn for its capitals to be centred on `at.y`.
pub fn seat(painter: &Painter, at: Pos2, galley: &Galley, font: &FontId) -> Pos2 {
    Pos2::new(at.x, settle(painter, at.y - galley.size().y * 0.5 + cap_drop(painter, font)))
}

/// How far text moves down for its capitals to be centred where its line box
/// was. Measured off a fixed letter and never the text itself: names with and
/// without a descender would otherwise sit on different lines.
pub fn cap_drop(painter: &Painter, font: &FontId) -> f32 {
    let galley = painter.layout_no_wrap("H".to_owned(), font.clone(), Color32::WHITE);
    galley.rect.center().y - middle(&galley).y
}

/// The middle of the ink, or of the line box while the font has none to draw.
fn middle(galley: &Galley) -> Pos2 {
    match galley.mesh_bounds.is_positive() {
        true => galley.mesh_bounds.center(),
        false => galley.rect.center(),
    }
}

/// On a whole pixel, with halves always going down: left to float noise, an
/// icon and its name could round apart.
fn settle(painter: &Painter, at: f32) -> f32 {
    let scale = painter.pixels_per_point();
    (at * scale + 0.01).round() / scale
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icon;
    use egui::{Rect, Shape};

    /// The ink of every text drawn by `add`, in pixels, as egui snaps it.
    fn inks(scale: f32, mut add: impl FnMut(&mut egui::Ui)) -> Vec<Rect> {
        let ctx = egui::Context::default();
        icon::install(&ctx, None, &[]);
        ctx.set_pixels_per_point(scale);
        crate::testing::frame(&ctx, Default::default(), |_| {});
        let out = crate::testing::frame(&ctx, Default::default(), &mut add);
        assert_eq!(ctx.pixels_per_point(), scale);
        let mut found = Vec::new();
        for clipped in out.shapes {
            if let Shape::Text(text) = clipped.shape {
                let at = (text.pos.to_vec2() * scale).round();
                let ink = text.galley.mesh_bounds;
                found.push(Rect::from_min_max((ink.min.to_vec2() * scale + at).to_pos2(), (ink.max.to_vec2() * scale + at).to_pos2()));
            }
        }
        found
    }

    /// Half a pixel is what is left when one ink is an odd number of rows tall
    /// and the other an even one: nothing on whole pixels is closer.
    fn level(a: Rect, b: Rect, what: &str) {
        let odd = (a.height() - b.height()).round() as i32 % 2 != 0;
        let allowed = if odd { 0.5 } else { 0.0 };
        let off = (a.center().y - b.center().y).abs();
        assert!((off - allowed).abs() < 0.05, "{what}: {off} pixels apart, {a:?} {b:?}");
    }

    const SCALES: [f32; 8] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.2, 2.75, 3.0];
    const ICONS: [&str; 6] = [icon::FOLDER, icon::FOLDER_OPEN, icon::FILE, icon::LINK, icon::CLOSE, icon::WARNING];

    #[test]
    fn an_icon_is_level_with_the_name_beside_it() {
        let font = FontId::proportional(13.0);
        // Wherever a scrolled row falls between pixels.
        let rows: Vec<(&str, f32)> = ICONS.iter().flat_map(|glyph| (0..20).map(move |step| (*glyph, 40.0 + step as f32 * 0.05))).collect();
        for scale in SCALES {
            let found = inks(scale, |ui| {
                for (glyph, y) in &rows {
                    mark(ui.painter(), Pos2::new(20.0, *y), glyph, 15.0, Color32::WHITE);
                    caption(ui.painter(), Pos2::new(40.0, *y), Align::Min, "H", &font, Color32::WHITE);
                }
            });
            assert_eq!(found.len(), rows.len() * 2);
            for ((glyph, y), pair) in rows.iter().zip(found.chunks(2)) {
                level(pair[0], pair[1], &format!("{glyph:?} at {scale}, {y}"));
                assert!((pair[1].center().y - y * scale).abs() < 0.55, "the name is on its line");
            }
        }
    }

    /// The chain is cut out of something: every icon it goes on is solid there.
    #[test]
    fn a_chain_lies_on_the_solid_of_its_icon() {
        const SIZE: f32 = 96.0;
        let ctx = egui::Context::default();
        icon::install(&ctx, None, &[]);
        crate::testing::frame(&ctx, Default::default(), |_| {});
        for name in [icon::FOLDER, icon::FOLDER_OPEN, icon::PAGE] {
            let (uv, atlas) = ctx.fonts_mut(|fonts| {
                let galley = fonts.layout_no_wrap(name.to_owned(), FontId::proportional(SIZE), Color32::WHITE);
                (galley.rows[0].glyphs[0].uv_rect, fonts.image())
            });
            let [x0, y0, x1, y1] = [uv.min[0], uv.min[1], uv.max[0], uv.max[1]].map(f32::from);
            // The chain fills five sixths of its em across and under half of it down.
            let half = Vec2::new(5.0 / 12.0, 5.0 / 24.0) * SIZE * CHAIN;
            let middle = Pos2::new((x0 + x1) * 0.5, (y0 + y1) * 0.5 + SIZE * CHAIN_DROP);
            for (x, y) in [(0.0, 0.0), (-1.0, 0.0), (1.0, 0.0), (-0.7, -1.0), (0.7, -1.0), (-0.7, 1.0), (0.7, 1.0)] {
                let at = middle + half * Vec2::new(x, y);
                let ink = atlas.pixels()[at.y as usize * atlas.resolution()[0] + at.x as usize].a();
                assert!(ink >= 128, "{name:?} is empty under the chain at {x}, {y}");
            }
        }
    }

    #[test]
    fn an_icon_in_a_button_is_level_with_its_caption() {
        let font = FontId::proportional(13.0);
        for scale in SCALES {
            let found = inks(scale, |ui| {
                ui.add(egui::Button::new((atom(icon::CHECK_BOX, font.clone(), Color32::WHITE), egui::RichText::new("H").font(font.clone()))));
            });
            let [mark, name] = found[..] else { panic!("two texts, not {found:?}") };
            // egui rounds the caption's own corner, so the pair may part by one rounding.
            assert!((mark.center().y - name.center().y).abs() < 1.05, "at {scale}: {mark:?} {name:?}");
        }
    }
}
