//! What the editor costs, measured and printed: the `make bench-*` targets.

mod edits;
mod frame;
mod linked;
#[cfg(target_os = "linux")]
mod open;
mod opened;
#[cfg(target_os = "linux")]
mod memory;

use super::*;
use std::time::{Duration, Instant};

/// The editor without a window, run a frame at a time as `App` runs it.
struct Bench {
    state: AppState,
    workers: Workers,
    replies: crossbeam_channel::Receiver<Action>,
    ctx: egui::Context,
    time: f64,
}

/// What one frame took, by what it was doing.
#[derive(Clone, Copy)]
struct Took {
    /// Replies applied, and what is derived from them brought up to date.
    sync: Duration,
    pass: Duration,
    mesh: Duration,
    vertices: usize,
}

impl Bench {
    fn new() -> Bench {
        let (workers, replies) = Workers::new();
        Bench { state: AppState::default(), workers, replies, ctx: egui::Context::default(), time: 0.0 }
    }

    fn open(&mut self, name: &str, text: Rope) -> (DocId, TabId) {
        let doc = self.state.docs.insert(Document::new(Some(crate::testing::temp_path(name)), text));
        self.state.open_doc_tab(doc);
        (doc, self.state.active_tab_id().unwrap())
    }

    fn apply(&mut self, action: Action) {
        self.state.apply(action, &self.workers);
    }

    fn frame(&mut self) -> Took {
        let start = Instant::now();
        while let Ok(action) = self.replies.try_recv() {
            self.state.apply(action, &self.workers);
        }
        self.state.sync_folds();
        self.state.sync_tree_rows();
        self.state.sync_tab_labels();
        let sync = start.elapsed();

        self.time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 880.0))),
            time: Some(self.time),
            ..Default::default()
        };
        let start = Instant::now();
        let mut actions = Vec::new();
        let out = crate::testing::frame(&self.ctx, raw, |ui| actions = crate::ui::render(&self.state, ui));
        let pass = start.elapsed();

        let start = Instant::now();
        let meshes = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        let mesh = start.elapsed();
        let vertices = meshes
            .iter()
            .map(|m| match &m.primitive {
                egui::epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                egui::epaint::Primitive::Callback(_) | egui::epaint::Primitive::Clear(_) => 0,
            })
            .sum();

        for action in actions {
            self.state.apply(action, &self.workers);
        }
        self.state.sync_showing(&self.workers);
        self.state.sync_doc_watches(&self.workers);
        Took { sync, pass, mesh, vertices }
    }

    /// Frames until the colours on screen are those of the text as it is.
    fn until_coloured(&mut self, doc: DocId, wait: Duration) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.frame();
            let doc = &self.state.docs[doc];
            if doc.highlights.get().is_some_and(|map| !map.lines.is_empty()) && !doc.highlights.is_stale(doc.version) {
                return;
            }
            assert!(Instant::now() < deadline, "no colours arrived");
            std::thread::sleep(wait);
        }
    }
}

fn us(took: Duration) -> f64 {
    took.as_secs_f64() * 1e6
}

/// The sample `percent` of the way up, in microseconds.
fn percentile(samples: impl Iterator<Item = Duration>, percent: usize) -> f64 {
    let mut samples: Vec<Duration> = samples.collect();
    samples.sort();
    us(samples[samples.len() * percent / 100])
}
