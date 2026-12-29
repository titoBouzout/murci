//! Icons and captions set on one line by what is drawn, not by the line box
//! around it: the box is sized for the text font and the icon font sits high
//! in it, so centring boxes leaves every icon above the name beside it.

use std::sync::Arc;

use crate::user::color_scheme::Corner;
use egui::{Align, Atom, Color32, FontId, Galley, Painter, Pos2, Vec2, emath::Rot2, epaint::TextShape};

/// An icon with the middle of its ink at `center`.
pub fn mark(painter: &Painter, center: Pos2, glyph: &str, size: f32, color: Color32) {
    turned(painter, center, glyph, size, color, 0.0);
}

/// The icon of something that is a link: `glyph` with a chain over its bottom
/// left corner, part of it hanging out. `paper` is what the icon lies on, and is
/// left showing around the chain so the two do not run together.
pub fn linked(painter: &Painter, center: Pos2, glyph: &str, size: f32, color: Color32, chain: Color32, paper: Color32) {
    mark(painter, center, glyph, size, color);
    let ink = |glyph: &str, size: f32| painter.layout_no_wrap(glyph.to_owned(), FontId::proportional(size), color).mesh_bounds.size();
    let (icon, link) = (ink(glyph, size), ink(super::icon::LINK, size * CHAIN));
    let at = center + Vec2::new(size * CHAIN_IN - icon.x * 0.5, (icon.y - link.y) * 0.5 - size * CHAIN_LIFT);
    let scale = painter.pixels_per_point();
    let edge = (size * CHAIN_EDGE * scale).round().max(1.0) / scale;
    for (x, y) in [(-1.0, -1.0), (0.0, -1.0), (1.0, -1.0), (-1.0, 0.0), (1.0, 0.0), (-1.0, 1.0), (0.0, 1.0), (1.0, 1.0)] {
        mark(painter, at + Vec2::new(x, y) * edge, super::icon::LINK, size * CHAIN, paper);
    }
    mark(painter, at, super::icon::LINK, size * CHAIN, chain);
}

/// The icon of something unsaved: the dot a tab has, where a link has its chain.
pub fn dotted(painter: &Painter, center: Pos2, glyph: &str, size: f32, color: Color32, dot: Color32, paper: Color32) {
    mark(painter, center, glyph, size, color);
    let icon = painter.layout_no_wrap(glyph.to_owned(), FontId::proportional(size), color).mesh_bounds.size();
    let radius = size * DOT;
    let at = center + Vec2::new(size * CHAIN_IN - icon.x * 0.5, icon.y * 0.5 - radius);
    painter.circle_filled(at, radius + size * CHAIN_EDGE, paper);
    painter.circle_filled(at, radius, dot);
}

/// Of the icon's size: how far the dot reaches from its middle.
const DOT: f32 = 0.2;

/// Of the icon's size: the chain, how far its middle is inside the left edge, how
/// far it is off the bottom, and the gap around it.
const CHAIN: f32 = 0.62;
const CHAIN_IN: f32 = 0.1;
const CHAIN_LIFT: f32 = 0.06;
const CHAIN_EDGE: f32 = 0.07;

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

/// How far to the right the same glyphs are drawn again to be bold: a bold face
/// would be wider, and what is beside them would move.
pub const BOLD: f32 = 0.4;

/// The same with these of its characters in `lit`, bold and underlined.
pub fn caption_marked(painter: &Painter, at: Pos2, galley: Arc<Galley>, letters: &[usize], font: &FontId, color: Color32, lit: Color32) {
    if letters.is_empty() {
        caption_galley(painter, at, galley, font, color);
        return;
    }
    let (line, alone) = marked(&galley, letters, lit);
    let corner = caption_galley(painter, at, line, font, color).min;
    painter.galley(corner + egui::vec2(BOLD, 0.0), alone, color);
    let height = 1.0 / painter.pixels_per_point();
    for (from, to, baseline) in runs(&galley, letters) {
        let top = settle(painter, corner.y + baseline + font.size * UNDER);
        let line = egui::Rect::from_min_max(Pos2::new(corner.x + from, top), Pos2::new(corner.x + to + BOLD, top + height.max(1.0)));
        painter.rect_filled(line, 0.0, lit);
    }
}

/// How far under the letters the line is, as a part of their size.
const UNDER: f32 = 0.12;

/// Whether the glyph at `at` is one of `letters`, and not what a line too long
/// ends in, which stands where its own characters were.
fn is_marked(text: &[char], letters: &[usize], at: usize, glyph: &egui::epaint::text::Glyph) -> bool {
    letters.binary_search(&at).is_ok() && text.get(at) == Some(&glyph.chr)
}

/// Where each run of `letters` starts and ends in a line, and its baseline.
fn runs(galley: &Galley, letters: &[usize]) -> Vec<(f32, f32, f32)> {
    let text: Vec<char> = galley.job.text.chars().collect();
    let mut out: Vec<(f32, f32, f32)> = Vec::new();
    let Some(row) = galley.rows.first() else { return out };
    let mut before = None;
    for (at, glyph) in row.glyphs.iter().enumerate().filter(|(at, glyph)| is_marked(&text, letters, *at, glyph)) {
        let (from, to) = (row.pos.x + glyph.pos.x, row.pos.x + glyph.max_x());
        match out.last_mut() {
            Some(run) if before.is_some_and(|before| before + 1 == at) => run.1 = to,
            _ => out.push((from, to, row.pos.y + glyph.pos.y)),
        }
        before = Some(at);
    }
    out
}

/// A line laid out, with these of its characters in `color`, and those alone:
/// what is drawn over it, `BOLD` to the right, to thicken them.
fn marked(galley: &Galley, letters: &[usize], color: Color32) -> (Arc<Galley>, Arc<Galley>) {
    let (mut line, mut alone) = (galley.clone(), galley.clone());
    let text: Vec<char> = galley.job.text.chars().collect();
    let mut first = 0;
    for (row, over) in line.rows.iter_mut().zip(&mut alone.rows) {
        let (row, over) = (Arc::make_mut(&mut row.row), Arc::make_mut(&mut over.row));
        let end = row.visuals.glyph_vertex_range.end;
        for (at, glyph) in row.glyphs.iter().enumerate() {
            let from = glyph.first_vertex as usize;
            let to = row.glyphs.get(at + 1).map_or(end, |next| next.first_vertex as usize);
            let is_marked = is_marked(&text, letters, first + at, glyph);
            for vertex in from..to {
                match is_marked {
                    true if glyph.is_color => {}
                    true => {
                        row.visuals.mesh.vertices[vertex].color = color;
                        over.visuals.mesh.vertices[vertex].color = color;
                    }
                    false => over.visuals.mesh.vertices[vertex].color = Color32::TRANSPARENT,
                }
            }
        }
        first += row.glyphs.len();
    }
    (Arc::new(line), Arc::new(alone))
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

/// A box whose corners a color scheme shapes: those `shaped`, from the top left
/// clockwise, and the rest square.
pub fn panel(painter: &egui::Painter, rect: egui::Rect, (corner, radius): (Corner, f32), shaped: [bool; 4], fill: Color32, stroke: egui::Stroke) {
    let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let [nw, ne, se, sw] = shaped.map(|is_shaped| if is_shaped && corner != Corner::Square { radius } else { 0.0 });
    let has_stroke = stroke.width > 0.0 && stroke.color.a() > 0;
    if corner == Corner::Cut && [nw, ne, se, sw] != [0.0; 4] {
        // Inside, as the other is drawn.
        let rect = if has_stroke { rect.shrink(stroke.width / 2.0) } else { rect };
        let (min, max) = (rect.min, rect.max);
        let mut points = Vec::with_capacity(8);
        for (at, cut, from, to) in [
            (min, nw, egui::vec2(0.0, 1.0), egui::vec2(1.0, 0.0)),
            (Pos2::new(max.x, min.y), ne, egui::vec2(-1.0, 0.0), egui::vec2(0.0, 1.0)),
            (max, se, egui::vec2(0.0, -1.0), egui::vec2(-1.0, 0.0)),
            (Pos2::new(min.x, max.y), sw, egui::vec2(1.0, 0.0), egui::vec2(0.0, -1.0)),
        ] {
            match cut > 0.0 {
                true => points.extend([at + from * cut, at + to * cut]),
                false => points.push(at),
            }
        }
        let stroke = if has_stroke { stroke } else { egui::Stroke::NONE };
        painter.add(egui::Shape::convex_polygon(points, fill, stroke));
        return;
    }
    let rounding = egui::epaint::CornerRadiusF32 { nw, ne, se, sw };
    painter.rect_filled(rect, rounding, fill);
    if has_stroke {
        painter.rect_stroke(rect, rounding, stroke, egui::StrokeKind::Inside);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icon;
    use egui::{Rect, Shape};

    /// The ink of every text drawn by `add`, in pixels, as egui snaps it.
    fn inks(scale: f32, mut add: impl FnMut(&mut egui::Ui)) -> Vec<Rect> {
        let ctx = egui::Context::default();
        icon::install(&ctx, &Default::default(), &[]);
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

    /// Only the letters asked for are marked, none of them moves, and what a cut
    /// line ends in is not one of them.
    #[test]
    fn marked_letters_stay_where_they_were() {
        let ctx = egui::Context::default();
        crate::testing::frame(&ctx, Default::default(), |ui| {
            let lay = |width: f32| {
                let mut job = egui::text::LayoutJob::simple_singleline("Save As".into(), FontId::proportional(14.0), Color32::GRAY);
                job.wrap = egui::text::TextWrapping::truncate_at_width(width);
                ui.painter().layout_job(job)
            };
            let colored = |galley: &Galley, color: Color32| -> Vec<usize> {
                let row = &galley.rows[0].row;
                let of = |glyph: &egui::epaint::text::Glyph| row.visuals.mesh.vertices.get(glyph.first_vertex as usize).map(|vertex| vertex.color);
                row.glyphs.iter().enumerate().filter(|(_, glyph)| glyph.chr != ' ' && of(glyph) == Some(color)).map(|(at, _)| at).collect()
            };
            let plain = lay(f32::INFINITY);
            let (line, alone) = marked(&plain, &[0, 5, 6], Color32::WHITE);
            assert_eq!(colored(&line, Color32::WHITE), [0, 5, 6]);
            assert_eq!(colored(&line, Color32::GRAY), [1, 2, 3]);
            assert_eq!(colored(&alone, Color32::WHITE), [0, 5, 6]);
            assert_eq!(colored(&alone, Color32::TRANSPARENT), [1, 2, 3]);
            assert_eq!(line.rows[0].glyphs.iter().map(|glyph| glyph.pos).collect::<Vec<_>>(), plain.rows[0].glyphs.iter().map(|glyph| glyph.pos).collect::<Vec<_>>());

            // One line under those together, another under the one apart.
            let lines = runs(&plain, &[0, 5, 6]);
            assert_eq!(lines.len(), 2, "{lines:?}");
            assert!(lines[0].0 < lines[0].1 && lines[0].1 < lines[1].0);
            assert_eq!(lines[1].1, plain.rows[0].glyphs[6].max_x());

            let cut = lay(plain.size().x * 0.6);
            let last = cut.rows[0].glyphs.len() - 1;
            assert!(last < 6 && cut.rows[0].glyphs[last].chr == '…');
            let every: Vec<usize> = (0..7).collect();
            assert!(!colored(&marked(&cut, &every, Color32::WHITE).0, Color32::WHITE).contains(&last));
        });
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

    /// The chain hangs out of the icon's left side and stops short of its
    /// bottom, without reaching past the room a row leaves before its icon.
    #[test]
    fn a_chain_hangs_off_the_bottom_left_of_its_icon() {
        let metrics = crate::user::theme::Metrics::default();
        let size = metrics.icon_size;
        for scale in SCALES {
            for glyph in [icon::FOLDER, icon::FOLDER_OPEN, icon::FILE] {
                let found = inks(scale, |ui| linked(ui.painter(), Pos2::new(40.0, 40.0), glyph, size, Color32::GRAY, Color32::WHITE, Color32::BLACK));
                let (icon, chain) = (found[0], found[found.len() - 1]);
                let what = format!("{glyph:?} at {scale}: {icon:?} {chain:?}");
                let out = (icon.left() - chain.left()) / chain.width();
                assert!((0.15..0.5).contains(&out), "{what}");
                assert!(chain.bottom() < icon.bottom() && chain.center().y > icon.center().y, "{what}");
                let row = (40.0 - size * 0.5 - metrics.row_padding.left) * scale;
                assert!(chain.left() >= row, "{what}");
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
