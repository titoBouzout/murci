//! The ghost as pixels, for a compositor to carry.
//!
//! On X11 the thing in the pointer's hand is a window of ours and egui draws
//! it: `ui::ghost` shows a viewport at the pointer and replays the shapes into
//! it. Wayland has no such thing — a client is never told where its windows
//! are on the desktop and cannot put one anywhere — and what it offers instead
//! is that you hand the compositor a *picture* and it draws it under the
//! cursor itself. So on that display server the ghost has to be rendered here,
//! by us, into a buffer of bytes.
//!
//! It is rendered from exactly the shapes the X11 ghost is drawn from, through
//! egui's own tessellator and egui's own font atlas, so the two are the same
//! picture and not two drawings of one thing that drift apart. What differs is
//! only who does the last step: a GPU there, this file here.
//!
//! **Once per drag**, and a drag is a gesture — this is not on the frame path.
//! The picture does not follow the pointer; the compositor does that with the
//! picture it already has.

use crate::ui::Ghost;

/// A rendered ghost: premultiplied ARGB, little-endian — byte order B, G, R, A
/// — which is `wl_shm`'s `Argb8888` and what egui's own colours already are.
pub struct GhostImage {
    pub argb: Vec<u8>,
    pub width: i32,
    pub height: i32,
    /// How many pixels of air stand around the thing on every side. egui
    /// feathers every edge it draws — about a pixel of soft alpha *outside*
    /// the shape — and a carried tab has a shadow that reaches past its bottom
    /// as well. A buffer exactly the size of the tab cuts both off, and the
    /// picture the compositor carries then has hard, slightly cropped corners
    /// where the one inside the window has soft ones: the drawing visibly
    /// changing at the window's edge, which is the one thing the gesture must
    /// not do. So the buffer is bigger than the thing and the thing sits in
    /// the middle of it — which moves where the pointer is holding it, and is
    /// why the caller has to know.
    pub pad: i32,
    /// The buffer's scale: how many of these pixels the *display* has to a
    /// unit of the desktop's own coordinates.
    ///
    /// Not egui's `pixels_per_point`, which is that times the editor's zoom —
    /// a zoomed editor draws a bigger tab, and a bigger tab is bigger on the
    /// desktop too, not the same size at a finer resolution. Saying the zoom
    /// here would have the compositor shrink the picture back by exactly the
    /// zoom, which is a tab that changes size as it leaves the window.
    pub scale: i32,
}

/// Draw the ghost. `None` when there is nothing to draw, or when it would be
/// so large that something has gone wrong upstream of here.
///
/// The ceiling is on the *picture*, not on the thing: a tab is a couple of
/// hundred points across, and anything past this is a bug that would otherwise
/// ask the compositor for a buffer the size of a screen.
pub fn render(ctx: &egui::Context, ghost: &Ghost) -> Option<GhostImage> {
    const MAX_SIDE: i32 = 4096;
    /// Room around the thing, in points, for what egui draws outside the
    /// rectangle it was asked for: see `GhostImage::pad`. Feathering is about
    /// a point of it, and a carried tab's shadow one more — which is why that
    /// shadow is the one that does not use `ui::shadow`'s blur.
    const PAD: f32 = 3.0;

    // Two different numbers, and using one for the other is a tab that changes
    // size as it crosses the window's edge.
    //
    // `pixels_per_point` is how many pixels egui puts down for a point, which
    // is the display's scale *times the editor's zoom*. That is what the
    // picture is rendered at: the same pixels the window would have drawn.
    //
    // The buffer's scale is the display's alone. It is what the compositor
    // divides the picture by to find how big it is on the desktop, and the
    // answer wanted is the size the tab has on the desktop — which a zoomed
    // editor makes bigger, not finer. Told the zoom as well, the compositor
    // would shrink the picture back by exactly the zoom.
    let points_per_pixel = ctx.pixels_per_point();
    let display = ctx
        .native_pixels_per_point()
        .unwrap_or_else(|| points_per_pixel / ctx.zoom_factor().max(f32::EPSILON));
    // A Wayland buffer's scale is a whole number. On a fractional display the
    // nearest one is what the picture is measured against; the pixels in it
    // are still the screen's own, so nothing is resampled that was not going
    // to be.
    let scale = display.round().max(1.0);
    let pad = (PAD * points_per_pixel).ceil() as i32;
    // A multiple of the scale on every side, because a buffer that is not one
    // has no whole size on the desktop and a compositor is entitled to refuse
    // it.
    let round_up = |size: f32| {
        let pixels = (size * points_per_pixel).round() as i32 + pad * 2;
        let scale = scale as i32;
        pixels + (scale - pixels % scale) % scale
    };
    let width = round_up(ghost.size.x);
    let height = round_up(ghost.size.y);
    if width <= 0 || height <= 0 || width > MAX_SIDE || height > MAX_SIDE {
        return None;
    }

    // Tessellated at the real scale, not the rounded one: the shapes were
    // measured in points against this context, and feathering — the width of
    // the soft edge egui puts on everything — is a fraction of a *pixel* of
    // the screen it was laid out for.
    let mut tessellator = egui::epaint::Tessellator::new(
        points_per_pixel,
        // This context's own options, not the defaults: feathering — the width
        // of the soft edge egui puts on everything — is one of them, and a
        // ghost tessellated with a different answer than the tab it came out
        // of is the drawing changing at the window's edge.
        ctx.tessellation_options(|options| *options),
        ctx.fonts(|fonts| fonts.font_image_resolution()),
        Vec::new(),
    );
    let primitives = tessellator.tessellate_shapes(ghost.shapes.clone());

    // The atlas, copied once. It is the only texture a tab is drawn from —
    // egui puts a white pixel in it for everything that is not a glyph, so
    // solid fills and text sample the same image — and a copy per *drag* is a
    // memcpy nobody can feel, where borrowing it would mean holding egui's
    // font lock for the whole of the rasterising below.
    let atlas = ctx.fonts(|fonts| fonts.image());

    let mut pixels = vec![egui::Color32::TRANSPARENT; (width * height) as usize];
    for primitive in &primitives {
        let egui::epaint::Primitive::Mesh(mesh) = &primitive.primitive else {
            // A paint callback: something a renderer was going to draw with
            // its own shader. Nothing in a tab is one, and there is nothing
            // here that could run it.
            continue;
        };
        // Everything a tab is made of comes out of the font atlas. Anything
        // else is a texture this file was never given.
        if mesh.texture_id != egui::TextureId::Managed(0) {
            continue;
        }
        let clip = clip_of(primitive.clip_rect, points_per_pixel, pad, width, height);
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let vertices = triangle.map(|index| mesh.vertices[index as usize]);
            fill(&mut pixels, width, &clip, &atlas, vertices, points_per_pixel, pad as f32);
        }
    }

    Some(GhostImage {
        argb: pixels.iter().flat_map(|pixel| [pixel.b(), pixel.g(), pixel.r(), pixel.a()]).collect(),
        width,
        height,
        pad,
        scale: scale as i32,
    })
}

/// A clip rectangle in the picture's own pixels, and never outside it.
fn clip_of(rect: egui::Rect, scale: f32, pad: i32, width: i32, height: i32) -> [i32; 4] {
    let pad = pad as f32;
    [
        (rect.min.x * scale + pad).floor().max(0.0) as i32,
        (rect.min.y * scale + pad).floor().max(0.0) as i32,
        (rect.max.x * scale + pad).ceil().min(width as f32) as i32,
        (rect.max.y * scale + pad).ceil().min(height as f32) as i32,
    ]
}

/// One triangle, the way a GPU would do it: walk the pixels its corners
/// enclose, keep the ones inside all three edges, and interpolate the colour
/// and the texture coordinate across it.
///
/// Bounded by the triangle's own bounding box intersected with the clip, so
/// the cost of the whole picture is the area drawn and not the area of
/// anything else.
fn fill(
    pixels: &mut [egui::Color32],
    width: i32,
    clip: &[i32; 4],
    atlas: &egui::ColorImage,
    vertices: [egui::epaint::Vertex; 3],
    scale: f32,
    pad: f32,
) {
    let at =
        |vertex: &egui::epaint::Vertex| (vertex.pos.x * scale + pad, vertex.pos.y * scale + pad);
    let (x0, y0) = at(&vertices[0]);
    let (x1, y1) = at(&vertices[1]);
    let (x2, y2) = at(&vertices[2]);

    // Twice the signed area. Zero is a triangle with no inside — three points
    // on a line, which tessellation produces at the ends of thin things — and
    // there is nothing to walk.
    let area = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
    if area.abs() < f32::EPSILON {
        return;
    }

    let left = (x0.min(x1).min(x2).floor() as i32).max(clip[0]);
    let top = (y0.min(y1).min(y2).floor() as i32).max(clip[1]);
    let right = (x0.max(x1).max(x2).ceil() as i32 + 1).min(clip[2]);
    let bottom = (y0.max(y1).max(y2).ceil() as i32 + 1).min(clip[3]);

    for y in top..bottom {
        for x in left..right {
            // The pixel's middle, which is what decides whether it is in.
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let w0 = ((x1 - px) * (y2 - py) - (x2 - px) * (y1 - py)) / area;
            let w1 = ((x2 - px) * (y0 - py) - (x0 - px) * (y2 - py)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }

            let color = weigh(&vertices, [w0, w1, w2]);
            let uv = [
                vertices[0].uv.x * w0 + vertices[1].uv.x * w1 + vertices[2].uv.x * w2,
                vertices[0].uv.y * w0 + vertices[1].uv.y * w1 + vertices[2].uv.y * w2,
            ];
            let texel = sample(atlas, uv);
            // Vertex colour times what the atlas has there. egui's own shader
            // does this multiply after converting to linear light; doing it in
            // the colours as they are costs a shade on the soft edge of a
            // glyph and nothing anywhere else, and a drag icon is a thing in
            // motion under the pointer.
            let src = egui::Color32::from_rgba_premultiplied(
                mul(color.r(), texel.r()),
                mul(color.g(), texel.g()),
                mul(color.b(), texel.b()),
                mul(color.a(), texel.a()),
            );
            let index = (y * width + x) as usize;
            pixels[index] = over(src, pixels[index]);
        }
    }
}

/// The colour at a point inside the triangle. Premultiplied throughout, which
/// is what makes a straight weighted sum the right answer.
fn weigh(vertices: &[egui::epaint::Vertex; 3], weights: [f32; 3]) -> egui::Color32 {
    let channel = |get: fn(&egui::Color32) -> u8| {
        (get(&vertices[0].color) as f32 * weights[0]
            + get(&vertices[1].color) as f32 * weights[1]
            + get(&vertices[2].color) as f32 * weights[2])
            .round()
            .clamp(0.0, 255.0) as u8
    };
    egui::Color32::from_rgba_premultiplied(
        channel(egui::Color32::r),
        channel(egui::Color32::g),
        channel(egui::Color32::b),
        channel(egui::Color32::a),
    )
}

/// The atlas at a texture coordinate. Nearest, because everything that is not
/// a glyph samples the one white pixel egui puts there for the purpose, and a
/// glyph is drawn at the size its atlas entry was rendered at.
fn sample(atlas: &egui::ColorImage, uv: [f32; 2]) -> egui::Color32 {
    let [width, height] = atlas.resolution();
    if width == 0 || height == 0 {
        return egui::Color32::WHITE;
    }
    let x = ((uv[0] * width as f32) as usize).min(width - 1);
    let y = ((uv[1] * height as f32) as usize).min(height - 1);
    atlas.pixels()[y * width + x]
}

/// Two premultiplied channels multiplied, which in these colours is a
/// multiply and a divide by 255.
fn mul(a: u8, b: u8) -> u8 {
    ((a as u32 * b as u32 + 127) / 255) as u8
}

/// `src` over `dst`, both premultiplied.
fn over(src: egui::Color32, dst: egui::Color32) -> egui::Color32 {
    let keep = 255 - src.a() as u32;
    let channel = |src: u8, dst: u8| (src as u32 + (dst as u32 * keep + 127) / 255).min(255) as u8;
    egui::Color32::from_rgba_premultiplied(
        channel(src.r(), dst.r()),
        channel(src.g(), dst.g()),
        channel(src.b(), dst.b()),
        channel(src.a(), dst.a()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ghost with nothing in it but one opaque rectangle, rendered.
    ///
    /// The only thing here that can be checked without a screen is that the
    /// rasteriser puts the colour where the shape is and nothing where it is
    /// not — which is the whole of what it does, and is exactly what a
    /// compositor will be drawing under the pointer. The ninth rule is why
    /// this is a test and not a look.
    fn render_one(shape: egui::Shape, size: egui::Vec2) -> GhostImage {
        let ctx = egui::Context::default();
        // Fonts only exist after a pass, and every glyph and every solid fill
        // is sampled out of the atlas they build.
        let _ = crate::testing::frame(&ctx, Default::default(), |_| {});
        let ghost = Ghost {
            at: None,
            size,
            grab: egui::Vec2::ZERO,
            window: crate::state::window::WindowId(0),
            shapes: vec![egui::epaint::ClippedShape {
                clip_rect: egui::Rect::EVERYTHING,
                shape,
                transform_after_tessellation: egui::emath::TSTransform::IDENTITY,
            }],
            payload: crate::ui::GhostPayload {
                what: crate::ui::Carrying::Paths(Vec::new()),
                paths: Vec::new(),
            },
        };
        render(&ctx, &ghost).expect("a ghost this size is renderable")
    }

    /// The pixel at `x, y`, as red, green, blue, alpha.
    fn pixel(image: &GhostImage, x: i32, y: i32) -> [u8; 4] {
        let at = ((y * image.width + x) * 4) as usize;
        let [b, g, r, a] = [
            image.argb[at],
            image.argb[at + 1],
            image.argb[at + 2],
            image.argb[at + 3],
        ];
        [r, g, b, a]
    }

    #[test]
    fn a_filled_rectangle_lands_where_it_is_and_nowhere_else() {
        let size = egui::vec2(40.0, 20.0);
        let image = render_one(
            egui::Shape::rect_filled(
                egui::Rect::from_min_size(egui::pos2(10.0, 5.0), egui::vec2(20.0, 10.0)),
                0.0,
                egui::Color32::from_rgb(200, 40, 60),
            ),
            size,
        );
        // The thing plus the air around it, which is where egui's feathering
        // and a carried tab's shadow live.
        let pad = image.pad;
        assert_eq!((image.width, image.height), (40 + pad * 2, 20 + pad * 2));

        // Inside it: the colour, opaque. Premultiplied by an alpha of 255 is
        // the colour itself, which is why this can be compared as it stands.
        assert_eq!(pixel(&image, 20 + pad, 10 + pad), [200, 40, 60, 255]);
        // Outside it: nothing at all. A ghost is a shape on the desktop, not a
        // rectangle of window, so everything the shape does not cover has to
        // come out fully transparent — the air included, or the tab would
        // travel in a faint box.
        assert_eq!(pixel(&image, 2, 2), [0, 0, 0, 0]);
        assert_eq!(pixel(&image, 37 + pad * 2, 17 + pad * 2), [0, 0, 0, 0]);
        assert_eq!(pixel(&image, 0, 0), [0, 0, 0, 0]);
    }

    /// The picture is in *pixels* and the shapes are in points, so a zoomed
    /// editor is twice the buffer for the same tab — and must *not* say so, or
    /// the compositor would divide the picture back down by the zoom and the
    /// tab would shrink as it left the window. The buffer's scale is the
    /// display's alone, and this context has no display at all.
    #[test]
    fn zoom_makes_the_picture_bigger_and_the_buffer_scale_is_not_told()  {
        let ctx = egui::Context::default();
        ctx.set_zoom_factor(2.0);
        let _ = crate::testing::frame(&ctx, Default::default(), |_| {});
        let ghost = Ghost {
            at: None,
            size: egui::vec2(30.0, 10.0),
            grab: egui::Vec2::ZERO,
            window: crate::state::window::WindowId(0),
            shapes: Vec::new(),
            payload: crate::ui::GhostPayload {
                what: crate::ui::Carrying::Paths(Vec::new()),
                paths: Vec::new(),
            },
        };
        let image = render(&ctx, &ghost).expect("renderable");
        // Twice the pixels for a tab drawn twice the size, and a buffer scale
        // of one, because nothing about the *display* changed.
        assert_eq!(image.scale, 1);
        let pad = image.pad;
        assert_eq!((image.width, image.height), (60 + pad * 2, 20 + pad * 2));
        assert_eq!(image.argb.len(), (image.width * image.height * 4) as usize);
        // And the air is measured in pixels, not in points: it is the same
        // amount of room whatever the zoom.
        assert_eq!(pad, 6);
    }

    /// Something has gone wrong upstream: a ghost the size of a screen is a
    /// bug, and asking a compositor for that buffer is a worse one.
    #[test]
    fn an_absurdly_large_ghost_is_refused() {
        let ctx = egui::Context::default();
        let _ = crate::testing::frame(&ctx, Default::default(), |_| {});
        let ghost = Ghost {
            at: None,
            size: egui::vec2(100_000.0, 10.0),
            grab: egui::Vec2::ZERO,
            window: crate::state::window::WindowId(0),
            shapes: Vec::new(),
            payload: crate::ui::GhostPayload {
                what: crate::ui::Carrying::Paths(Vec::new()),
                paths: Vec::new(),
            },
        };
        assert!(render(&ctx, &ghost).is_none());
    }
}
