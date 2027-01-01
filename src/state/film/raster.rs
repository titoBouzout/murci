//! What a GPU would make of a frame's meshes, into memory: there is no screen
//! to look at, and none is looked at.

use egui::epaint::{ClippedPrimitive, ImageData, Mesh, Primitive, Vertex};
use egui::{Color32, ColorImage, TextureId};
use std::collections::HashMap;

/// The textures egui has handed over so far, as its backend would hold them.
#[derive(Default)]
pub struct Textures(HashMap<TextureId, ColorImage>);

impl Textures {
    /// Take what a frame changed. What it lets go of is let go of after it is
    /// drawn, with `forget`.
    pub fn take(&mut self, delta: &egui::TexturesDelta) {
        for (id, change) in delta.set.iter().flat_map(|(id, changes)| changes.iter().map(move |change| (id, change))) {
            let ImageData::Color(image) = &change.image;
            let Some([left, top]) = change.pos else {
                self.0.insert(*id, (**image).clone());
                continue;
            };
            let Some(held) = self.0.get_mut(id) else { continue };
            let ([wide, _], [w, h]) = (held.resolution(), image.resolution());
            for row in 0..h {
                let at = (top + row) * wide + left;
                held.pixels_mut()[at..at + w].copy_from_slice(&image.pixels()[row * w..(row + 1) * w]);
            }
        }
    }

    pub fn forget(&mut self, mut delta: egui::TexturesDelta) {
        for id in &delta.free {
            self.0.remove(id);
        }
        delta.clear();
    }
}

/// Whether two frames come out the same, given the same textures.
pub fn are_same(one: &[ClippedPrimitive], other: &[ClippedPrimitive]) -> bool {
    one.len() == other.len()
        && one.iter().zip(other).all(|(one, other)| match (&one.primitive, &other.primitive) {
            (Primitive::Mesh(a), Primitive::Mesh(b)) => one.clip_rect == other.clip_rect && a == b,
            _ => false,
        })
}

/// A picture, whose rows are drawn by several threads at once.
#[derive(Clone)]
pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Color32>,
}

impl Canvas {
    pub fn of(size: egui::Vec2) -> Canvas {
        let (width, height) = (size.x.round() as usize, size.y.round() as usize);
        Canvas { width, height, pixels: vec![Color32::BLACK; width * height] }
    }

    /// Red, green, blue and one that says nothing, for each pixel.
    pub fn write_to(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        out.write_all(ColorImage::new([self.width, self.height], self.pixels.clone()).as_raw())
    }

    /// The same with so many black rows over it.
    pub fn under(&self, rows: usize) -> Canvas {
        let mut pixels = vec![Color32::BLACK; rows * self.width];
        pixels.extend_from_slice(&self.pixels);
        Canvas { width: self.width, height: self.height + rows, pixels }
    }

    /// A part of it, as a picture of this size.
    pub fn part(&self, part: egui::Rect, size: egui::Vec2) -> Canvas {
        let mut out = Canvas::of(size);
        let step = egui::vec2(part.width() / out.width as f32, part.height() / out.height as f32);
        if step == egui::Vec2::splat(1.0) && part.min == egui::Pos2::ZERO {
            return self.clone();
        }
        // So many points looked at a side that no pixel under one is left out.
        let side = (step.x.max(step.y) - 0.01).ceil().max(1.0) as usize;
        let inside: Vec<f32> = (0..side).map(|nth| (nth as f32 + 0.5) / side as f32).collect();
        let threads = std::thread::available_parallelism().map_or(4, usize::from);
        let strip = out.height.div_ceil(threads).max(1);
        let width = out.width;
        std::thread::scope(|scope| {
            for (nth, rows) in out.pixels.chunks_mut(width * strip).enumerate() {
                let inside = &inside;
                scope.spawn(move || {
                    for (at, pixel) in rows.iter_mut().enumerate() {
                        let (x, y) = ((at % width) as f32, (nth * strip + at / width) as f32);
                        let mut sum = [0.0; 3];
                        for down in inside {
                            for along in inside {
                                let found = self.between(part.min.x + (x + along) * step.x, part.min.y + (y + down) * step.y);
                                sum = [sum[0] + found[0], sum[1] + found[1], sum[2] + found[2]];
                            }
                        }
                        let [r, g, b] = sum.map(|sum| (sum / (side * side) as f32).round() as u8);
                        *pixel = Color32::from_rgb(r, g, b);
                    }
                });
            }
        });
        out
    }

    /// The color at a point, of the pixels around it.
    fn between(&self, x: f32, y: f32) -> [f32; 3] {
        let (x, y) = ((x - 0.5).clamp(0.0, (self.width - 1) as f32), (y - 0.5).clamp(0.0, (self.height - 1) as f32));
        let (left, top) = (x as usize, y as usize);
        let (right, bottom) = ((left + 1).min(self.width - 1), (top + 1).min(self.height - 1));
        let (along, down) = (x.fract(), y.fract());
        let [a, b, c, d] = [(left, top), (right, top), (left, bottom), (right, bottom)].map(|(x, y)| self.pixels[y * self.width + x]);
        [0, 1, 2].map(|n| {
            let mix = |from: Color32, to: Color32| f32::from(from[n]) * (1.0 - along) + f32::from(to[n]) * along;
            mix(a, b) * (1.0 - down) + mix(c, d) * down
        })
    }

    /// Draw over what is there.
    pub fn draw(&mut self, primitives: &[ClippedPrimitive], textures: &Textures, scale: f32) {
        let threads = std::thread::available_parallelism().map_or(4, usize::from);
        // Many more strips than threads: some of a picture is far busier.
        let strip = (self.height / (threads * 6)).max(1);
        let (width, height) = (self.width, self.height);
        let strips = std::sync::Mutex::new(self.pixels.chunks_mut(width * strip).enumerate());
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    loop {
                        let next = strips.lock().unwrap().next();
                        let Some((nth, pixels)) = next else { return };
                        let mut strip = Strip { pixels, width, top: nth * strip, height };
                        for primitive in primitives {
                            if let Primitive::Mesh(mesh) = &primitive.primitive {
                                strip.mesh(mesh, textures, primitive.clip_rect, scale);
                            }
                        }
                    }
                });
            }
        });
    }
}

struct Strip<'a> {
    pixels: &'a mut [Color32],
    width: usize,
    top: usize,
    height: usize,
}

impl Strip<'_> {
    fn mesh(&mut self, mesh: &Mesh, textures: &Textures, clip: egui::Rect, scale: f32) {
        let Some(texture) = textures.0.get(&mesh.texture_id) else { return };
        let bottom = self.top + self.pixels.len() / self.width;
        let pixel = |at: f32, most: usize| at.round().clamp(0.0, most as f32) as usize;
        let clip = [
            pixel(clip.min.x * scale, self.width),
            pixel(clip.min.y * scale, self.height).max(self.top),
            pixel(clip.max.x * scale, self.width),
            pixel(clip.max.y * scale, self.height).min(bottom),
        ];
        if clip[0] >= clip[2] || clip[1] >= clip[3] {
            return;
        }
        for corners in mesh.indices.as_chunks::<3>().0 {
            let corners = corners.map(|index| {
                let vertex = mesh.vertices[index as usize];
                Vertex { pos: egui::pos2(vertex.pos.x * scale, vertex.pos.y * scale), ..vertex }
            });
            self.triangle(corners, texture, clip);
        }
    }

    fn triangle(&mut self, [a, b, c]: [Vertex; 3], texture: &ColorImage, clip: [usize; 4]) {
        let area = (b.pos - a.pos).x * (c.pos - a.pos).y - (c.pos - a.pos).x * (b.pos - a.pos).y;
        if area.abs() < 1e-6 {
            return;
        }
        let (low, high) = (a.pos.y.min(b.pos.y).min(c.pos.y), a.pos.y.max(b.pos.y).max(c.pos.y));
        let (first, last) = ((low - 0.5).ceil().max(clip[1] as f32) as usize, (high.ceil().max(0.0) as usize).min(clip[3]));
        let [wide, tall] = texture.resolution();
        let is_flat = a.uv == b.uv && b.uv == c.uv && a.color == b.color && b.color == c.color;
        let texel = |u: f32, v: f32| {
            let x = ((u * wide as f32) as usize).min(wide - 1);
            let y = ((v * tall as f32) as usize).min(tall - 1);
            texture.pixels()[y * wide + x]
        };
        let flat = tinted(a.color, texel(a.uv.x, a.uv.y));
        // How much of each corner there is at a point, and by how much that
        // changes a pixel further along: a row is walked by adding.
        let weight = |from: Vertex, to: Vertex, x: f32, y: f32| ((from.pos.x - x) * (to.pos.y - y) - (to.pos.x - x) * (from.pos.y - y)) / area;
        let step = |from: Vertex, to: Vertex| (from.pos.y - to.pos.y) / area;
        let steps = [step(b, c), step(c, a), step(a, b)];
        for y in first..last {
            let middle = y as f32 + 0.5;
            let starts = [weight(b, c, 0.5, middle), weight(c, a, 0.5, middle), weight(a, b, 0.5, middle)];
            let (mut from, mut to) = (clip[0] as f32, clip[2] as f32);
            for (start, step) in starts.into_iter().zip(steps) {
                match step {
                    s if s > 0.0 => from = from.max((-start / s).ceil()),
                    // Up to it and not on it: the triangle beside has that one.
                    s if s < 0.0 => to = to.min((-start / s).ceil()),
                    _ if start < 0.0 => to = from,
                    _ => {}
                }
            }
            if from >= to {
                continue;
            }
            let row = (y - self.top) * self.width;
            for x in from as usize..to as usize {
                let color = match is_flat {
                    true => flat,
                    false => {
                        let [i, j, k] = [0, 1, 2].map(|n| starts[n] + steps[n] * x as f32);
                        let mix = |get: fn(Vertex) -> f32| get(a) * i + get(b) * j + get(c) * k;
                        let vertex = Color32::from_rgba_premultiplied(
                            mix(|v| v.color.r().into()).round() as u8,
                            mix(|v| v.color.g().into()).round() as u8,
                            mix(|v| v.color.b().into()).round() as u8,
                            mix(|v| v.color.a().into()).round() as u8,
                        );
                        tinted(vertex, texel(mix(|v| v.uv.x).max(0.0), mix(|v| v.uv.y).max(0.0)))
                    }
                };
                let under = &mut self.pixels[row + x];
                *under = match color.a() {
                    0 if color == Color32::TRANSPARENT => continue,
                    255 => color,
                    _ => over(color, *under),
                };
            }
        }
    }
}

fn tinted(a: Color32, b: Color32) -> Color32 {
    let times = |a: u8, b: u8| ((u32::from(a) * u32::from(b) + 127) / 255) as u8;
    Color32::from_rgba_premultiplied(times(a.r(), b.r()), times(a.g(), b.g()), times(a.b(), b.b()), times(a.a(), b.a()))
}

fn over(top: Color32, under: Color32) -> Color32 {
    let keep = 255 - u32::from(top.a());
    let mix = |a: u8, b: u8| (u32::from(a) + (u32::from(b) * keep + 127) / 255).min(255) as u8;
    Color32::from_rgba_premultiplied(mix(top.r(), under.r()), mix(top.g(), under.g()), mix(top.b(), under.b()), mix(top.a(), under.a()))
}
