//! The film and the pictures of the website: `make film`.
//!
//! It is the editor itself, drawn a frame at a time into memory and told what a
//! mouse and a keyboard would tell it. No window is opened, no screen is read
//! and nothing of the desktop is touched, so they are the same on any machine.

mod raster;
mod scenes;

use super::*;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Vec2, pos2, vec2};
use raster::{Canvas, Textures};
use std::time::{Duration, Instant};

const FPS: f64 = 30.0;
/// Pixels to a point: as sharp as a screen of twice the pixels.
const SCALE: f32 = 2.0;
/// The band over the editor that says what is seen, in points.
const BAND: f32 = 72.0;

/// Where the frames go.
enum Reel {
    /// To the encoder, under a band that says what is seen.
    Film { encoder: std::process::Child, frames: usize },
    /// Nowhere: only a picture is taken, at the end.
    Picture,
}

/// The editor, with what sits where it is drawn and who is at the mouse.
struct Stage {
    state: AppState,
    workers: Workers,
    replies: crossbeam_channel::Receiver<Action>,
    ctx: egui::Context,
    textures: Textures,
    /// What is written over it: the band and the pointer.
    notes: egui::Context,
    note_textures: Textures,
    size: Vec2,
    band: f32,
    /// How many times finer it is drawn than it is shown, to be looked at closely.
    detail: f32,
    /// The part of the editor that is seen.
    seen: Rect,
    time: f64,
    pointer: Pos2,
    is_pointer_shown: bool,
    caption: String,
    texts: Vec<(std::sync::Arc<egui::Galley>, Pos2, Rect)>,
    /// The editor as last drawn, and what it was drawn from.
    canvas: Canvas,
    meshes: Vec<egui::ClippedPrimitive>,
    /// What is seen of it, and the same with the notes over it.
    shown: Option<(Rect, Canvas)>,
    print: Canvas,
    dressed: (u64, u64, bool),
}

impl Stage {
    fn new(size: Vec2, band: f32) -> Stage {
        let (workers, replies) = Workers::new();
        let mut state = AppState::default();
        // Of these one is asked for real, and the status line offers no other.
        let none = ["typescript", "markdown"].map(|language| (language.to_string(), Vec::new()));
        let mut lsp = crate::user::lsp::Lsp { chosen: none.into(), ..Default::default() };
        lsp.servers.entry("rust-analyzer".into()).or_default().command = "rust-analyzer".into();
        state.set_lsp_settings(lsp, &workers);
        let ctx = egui::Context::default();
        let notes = egui::Context::default();
        for ctx in [&ctx, &notes] {
            ctx.set_pixels_per_point(SCALE);
            crate::ui::icon::install(ctx, &Default::default(), &[]);
        }
        state.theme().apply(&ctx, false);
        let mut stage = Stage {
            state,
            workers,
            replies,
            ctx,
            textures: Textures::default(),
            notes,
            note_textures: Textures::default(),
            size,
            band,
            detail: 1.0,
            seen: Rect::from_min_size(Pos2::ZERO, size),
            time: 0.0,
            pointer: pos2(size.x * 0.6, size.y * 0.75),
            is_pointer_shown: false,
            caption: String::new(),
            texts: Vec::new(),
            canvas: Canvas::of(size * SCALE),
            meshes: Vec::new(),
            shown: None,
            print: Canvas::of(Vec2::ZERO),
            dressed: (0, 0, false),
        };
        // As in every other text: a caret that is there whichever frame is looked at.
        stage.state.settings_mut().caret_blink_ms = 0;
        stage.state.menus = crate::user::menus::Menus::load(&Default::default());
        // Its first frame is not at its scale yet.
        stage.annotate();
        stage
    }

    /// Draw it finer than it is shown from here on.
    fn sharpen(&mut self, detail: f32) {
        self.detail = detail;
        self.ctx.set_pixels_per_point(SCALE * detail);
        self.canvas = Canvas::of(self.size * SCALE * detail);
    }

    fn apply(&mut self, action: Action) {
        self.state.apply(action, &self.workers);
    }

    /// Do what a command says, as the palette would.
    fn command(&mut self, name: &str) {
        let command = crate::keymap::Command::parse(name, &serde_json::Value::Null).unwrap_or_else(|why| panic!("{name}: {why}"));
        let action = command.to_action(&self.state).unwrap_or_else(|| panic!("{name} has nothing to do"));
        self.apply(action);
    }

    /// One frame of the editor, `seconds` after the last.
    fn draw(&mut self, seconds: f64, events: Vec<Event>) {
        while let Ok(action) = self.replies.try_recv() {
            self.state.apply(action, &self.workers);
        }
        self.state.sync_appearance();
        self.state.sync_folds();
        self.state.sync_tree_rows();
        self.state.sync_tab_labels();
        if self.dressed != self.state.style_key() {
            self.dressed = self.state.style_key();
            self.state.theme().apply(&self.ctx, false);
            // A tab's says where this run keeps its files, which is of no interest.
            self.ctx.all_styles_mut(|style| style.interaction.tooltip_delay = f32::INFINITY);
            // What egui marks for its own makers.
            #[cfg(debug_assertions)]
            self.ctx.all_styles_mut(|style| style.debug.show_unaligned = false);
        }
        self.time += seconds;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            predicted_dt: seconds as f32,
            focused: true,
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        let mut out = self.ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(self.state.theme().bg)).show(ui, |ui| actions = crate::ui::render(&self.state, ui));
        });
        let changed = std::mem::take(&mut out.textures_delta);
        self.textures.take(&changed);
        self.texts.clear();
        for shape in &out.shapes {
            gather(&shape.shape, shape.clip_rect, &mut self.texts);
        }
        let meshes = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        if !changed.set.is_empty() || !raster::are_same(&meshes, &self.meshes) {
            self.canvas.draw(&meshes, &self.textures, SCALE * self.detail);
            self.meshes = meshes;
            self.shown = None;
        }
        self.textures.forget(changed);
        for action in actions {
            self.state.apply(action, &self.workers);
        }
        self.state.sync_scheme(&self.workers);
        self.state.sync_showing(&self.workers);
        self.state.sync_doc_watches(&self.workers);
        self.state.sync_changes(&self.workers);
        self.state.sync_font(&self.workers);
    }

    /// The band and the pointer, over the frame just drawn.
    fn annotate(&mut self) {
        let (band, whole) = (self.band, self.size + vec2(0.0, self.band));
        let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, whole)), time: Some(self.time), ..Default::default() };
        let mut out = self.notes.run_ui(raw, |ui| {
            let painter = ui.painter();
            if band > 0.0 {
                let area = Rect::from_min_size(Pos2::ZERO, vec2(whole.x, band));
                painter.rect_filled(area, 0.0, egui::Color32::from_rgb(0x54, 0x60, 0xe6));
                painter.text(area.center(), egui::Align2::CENTER_CENTER, &self.caption, egui::FontId::proportional(30.0), egui::Color32::WHITE);
            }
            if self.is_pointer_shown {
                let times = self.size.x / self.seen.width();
                arrow(painter, ((self.pointer - self.seen.min) * times).to_pos2() + vec2(0.0, band));
            }
        });
        let changed = std::mem::take(&mut out.textures_delta);
        self.note_textures.take(&changed);
        let meshes = self.notes.tessellate(out.shapes, out.pixels_per_point);
        let shown = match self.shown.take() {
            Some((seen, shown)) if seen == self.seen => shown,
            _ => {
                let scale = SCALE * self.detail;
                let part = Rect::from_min_max((self.seen.min.to_vec2() * scale).to_pos2(), (self.seen.max.to_vec2() * scale).to_pos2());
                self.canvas.part(part, self.size * SCALE)
            }
        };
        self.print = shown.under((band * SCALE) as usize);
        self.shown = Some((self.seen, shown));
        self.print.draw(&meshes, &self.note_textures, SCALE);
        self.note_textures.forget(changed);
    }

    /// Frames nobody sees, until what is waited for is there.
    fn until(&mut self, what: &str, is_there: impl Fn(&Stage) -> bool) {
        let end = Instant::now() + Duration::from_secs(45);
        loop {
            self.draw(0.0, Vec::new());
            if is_there(self) {
                return;
            }
            assert!(Instant::now() < end, "waited too long for {what}");
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Until everything on show is in its colours.
    fn coloured(&mut self) {
        self.state.set_status("");
        self.until("the colours", |stage| {
            stage.state.win().fronts().filter_map(|tab| stage.state.doc_of(tab)).all(|doc| doc.colourer_answered() && !doc.highlights.inflight && !doc.highlights.is_stale(doc.version))
        });
    }

    /// Where what says exactly this is.
    fn button(&self, text: &str, area: Rect) -> Rect {
        let found = self.texts.iter().find(|(galley, at, _)| galley.text() == text && area.contains(*at));
        let (galley, at, _) = found.unwrap_or_else(|| panic!("no button says {text:?}"));
        galley.rect.translate(at.to_vec2())
    }

    /// Where the nth of a text on screen is, inside `area`.
    fn find(&self, text: &str, area: Rect, nth: usize) -> Rect {
        let mut found = Vec::new();
        for (galley, at, clip) in &self.texts {
            let said = galley.text();
            for (byte, _) in said.match_indices(text) {
                let start = said[..byte].chars().count();
                let edge = |index: usize| galley.pos_from_cursor(egui::text::CCursor::new(index)).translate(at.to_vec2());
                let place = edge(start).union(edge(start + text.chars().count()));
                if area.contains(place.center()) && clip.contains(place.center()) {
                    found.push(place);
                }
            }
        }
        found.sort_by(|a, b| (a.top(), a.left()).partial_cmp(&(b.top(), b.left())).unwrap());
        found.dedup();
        *found.get(nth).unwrap_or_else(|| panic!("no {text:?} in {area:?}, of {:?}", self.texts.iter().map(|(galley, at, _)| (galley.text().to_owned(), *at)).collect::<Vec<_>>()))
    }

}

/// The film being made: a stage, and where its frames go.
struct Film {
    stage: Stage,
    reel: Reel,
}

impl Film {
    /// The next scene, on a stage of its own.
    fn scene(&mut self, caption: &str) {
        let is_film = matches!(self.reel, Reel::Film { .. });
        self.stage = Stage::new(self.stage.size, if is_film { BAND } else { 0.0 });
        self.stage.caption = caption.to_owned();
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.stage.draw(1.0 / FPS, events);
        let Reel::Film { encoder, frames } = &mut self.reel else { return };
        // The colours of what is on it are a frame away in life, and none here.
        let end = Instant::now() + Duration::from_millis(400);
        while self.stage.state.win().fronts().filter_map(|tab| self.stage.state.doc_of(tab)).any(|doc| doc.highlights.inflight) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
            self.stage.draw(0.0, Vec::new());
        }
        self.stage.annotate();
        *frames += 1;
        self.stage.print.write_to(encoder.stdin.as_mut().unwrap()).expect("the encoder takes it");
    }

    fn wait(&mut self, seconds: f64) {
        for _ in 0..(seconds * FPS).round() as usize {
            self.frame(Vec::new());
        }
    }

    /// Look closer at a part of the editor, or at all of it again.
    fn look(&mut self, at: Rect, seconds: f64) {
        let whole = Rect::from_min_size(Pos2::ZERO, self.stage.size);
        // As wide as the editor is for its height, and inside of it.
        let times = (whole.width() / at.width()).min(whole.height() / at.height()).max(1.0);
        let half = whole.size() / times / 2.0;
        let middle = at.center().max(whole.min + half).min(whole.max - half);
        let (from, to) = (self.stage.seen, Rect::from_center_size(middle, half * 2.0));
        let steps = (seconds * FPS).round().max(1.0) as usize;
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            let t = t * t * (3.0 - 2.0 * t);
            self.stage.seen = if step == steps { to } else { Rect::from_min_max(from.min.lerp(to.min, t), from.max.lerp(to.max, t)) };
            self.frame(Vec::new());
        }
    }

    /// Nothing there, for a while, as between an editor and the next.
    fn blank(&mut self, seconds: f64) {
        self.stage.canvas.pixels.fill(egui::Color32::from_rgb(0x10, 0x11, 0x14));
        self.stage.shown = None;
        self.stage.annotate();
        let Reel::Film { encoder, frames } = &mut self.reel else { return };
        for _ in 0..(seconds * FPS).round() as usize {
            *frames += 1;
            self.stage.print.write_to(encoder.stdin.as_mut().unwrap()).expect("the encoder takes it");
        }
    }

    /// The pointer goes there, starting and arriving slowly.
    fn go(&mut self, to: Pos2, seconds: f64) {
        self.stage.is_pointer_shown = true;
        let from = self.stage.pointer;
        let steps = (seconds * FPS).round().max(1.0) as usize;
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            self.stage.pointer = from + (to - from) * (t * t * (3.0 - 2.0 * t));
            self.frame(vec![Event::PointerMoved(self.stage.pointer)]);
        }
    }

    fn press(&mut self, pressed: bool) {
        self.frame(vec![Event::PointerButton { pos: self.stage.pointer, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
    }

    fn click(&mut self) {
        self.press(true);
        self.press(false);
    }

    fn drag(&mut self, from: Pos2, to: Pos2, seconds: f64) {
        self.go(from, 0.6);
        self.wait(0.15);
        self.press(true);
        self.go(to, seconds);
        self.wait(0.5);
        self.press(false);
    }

    /// Typed a letter at a time.
    fn write(&mut self, text: &str) {
        for letter in text.chars() {
            self.frame(vec![Event::Text(letter.into())]);
            self.wait(0.05);
        }
    }

    /// One scene, into a clip that has lost nothing.
    fn shoot(clip: &Path, caption: &str, scene: impl FnOnce(&mut Film)) {
        let size = vec2(1280.0, 720.0);
        let encoder = ffmpeg()
            .args(["-f", "rawvideo", "-pix_fmt", "rgb0", "-s", &format!("{}x{}", size.x * SCALE, size.y * SCALE), "-r", &FPS.to_string(), "-i", "-"])
            .args(["-c:v", "libx264rgb", "-preset", "ultrafast", "-crf", "0"])
            .arg(clip)
            .spawn()
            .expect("ffmpeg");
        let mut film = Film { stage: Stage::new(size - vec2(0.0, BAND), BAND), reel: Reel::Film { encoder, frames: 0 } };
        film.stage.caption = caption.to_owned();
        scene(&mut film);
        let Reel::Film { mut encoder, frames } = film.reel else { unreachable!() };
        drop(encoder.stdin.take());
        assert!(encoder.wait().unwrap().success());
        println!("{caption}: {:.1} seconds", frames as f64 / FPS);
    }

    /// The clips one after another, as a browser plays them.
    fn join(clips: &[PathBuf], film: &Path) {
        let list = clips[0].with_extension("txt");
        std::fs::write(&list, clips.iter().map(|clip| format!("file '{}'\n", clip.display())).collect::<String>()).unwrap();
        let joined = ffmpeg()
            .args(["-f", "concat", "-safe", "0", "-i"])
            .arg(list)
            .args(["-vf", "scale=1920:-2:flags=lanczos:out_color_matrix=bt709:out_range=tv,format=yuv420p", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"])
            .args(["-c:v", "libx264", "-preset", "slow", "-tune", "animation", "-crf", "20", "-movflags", "+faststart"])
            .arg(film)
            .status()
            .expect("ffmpeg");
        assert!(joined.success());
    }

    /// How a clip ends, for before it is played.
    fn poster(clip: &Path, picture: &Path) {
        let taken = ffmpeg()
            .args(["-sseof", "-0.5", "-i"])
            .arg(clip)
            .args(["-frames:v", "1", "-vf", "format=rgb24,scale=iw/2:-1:flags=lanczos", "-c:v", "libwebp", "-lossless", "1", "-compression_level", "6"])
            .arg(picture)
            .status()
            .expect("ffmpeg");
        assert!(taken.success());
    }

    /// The frame there is, as a picture: at its size, and at half of it.
    fn picture(&mut self, name: &str) {
        self.stage.state.set_status("");
        self.stage.draw(0.0, Vec::new());
        self.stage.annotate();
        let canvas = &self.stage.print;
        let size = format!("{}x{}", canvas.width, canvas.height);
        let images = site().join("images");
        let (large, small) = (images.join(format!("{name}.webp")), images.join(format!("{name}-small.webp")));
        let mut encoder = ffmpeg()
            .args(["-f", "rawvideo", "-pix_fmt", "rgb0", "-s", &size, "-i", "-", "-filter_complex", "[0]format=rgb24,split[a][b];[b]scale=iw/2:-1:flags=lanczos[c]"])
            .args(["-map", "[a]", "-c:v", "libwebp", "-lossless", "1", "-compression_level", "6"])
            .arg(large)
            .args(["-map", "[c]", "-c:v", "libwebp", "-lossless", "1", "-compression_level", "6"])
            .arg(small)
            .spawn()
            .expect("ffmpeg");
        canvas.write_to(&mut encoder.stdin.take().unwrap()).unwrap();
        assert!(encoder.wait().unwrap().success());
    }
}

fn site() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("website/public")
}

fn ffmpeg() -> std::process::Command {
    let mut command = crate::workers::program::quiet("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error", "-y"]).stdin(std::process::Stdio::piped());
    command
}

fn gather(shape: &egui::Shape, clip: Rect, texts: &mut Vec<(std::sync::Arc<egui::Galley>, Pos2, Rect)>) {
    match shape {
        egui::Shape::Text(text) => texts.push((text.galley.clone(), text.pos, clip)),
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| gather(shape, clip, texts)),
        _ => {}
    }
}

/// The arrow of a desktop, with its tip at `at`.
fn arrow(painter: &egui::Painter, at: Pos2) {
    let corners = |points: &[(f32, f32)]| points.iter().map(|(x, y)| at + vec2(*x, *y) * 1.25).collect::<Vec<_>>();
    let outline = corners(&[(0.0, 0.0), (0.0, 16.0), (3.8, 12.4), (6.4, 18.4), (9.0, 17.3), (6.4, 11.4), (11.6, 11.4)]);
    for piece in [corners(&[(0.0, 0.0), (0.0, 16.0), (3.8, 12.4)]), corners(&[(0.0, 0.0), (3.8, 12.4), (6.4, 11.4), (11.6, 11.4)]), corners(&[(3.8, 12.4), (6.4, 18.4), (9.0, 17.3), (6.4, 11.4)])] {
        painter.add(egui::Shape::convex_polygon(piece, egui::Color32::BLACK, egui::Stroke::NONE));
    }
    painter.add(egui::Shape::closed_line(outline, egui::Stroke::new(1.3, egui::Color32::WHITE)));
}
