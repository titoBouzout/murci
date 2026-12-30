pub mod anything;
#[cfg(target_os = "linux")]
pub mod appearance;
#[cfg(target_os = "macos")]
mod ceiling;
pub mod check;
pub mod delete;
pub mod desktops;
pub mod disks;
pub mod find;
pub mod fonts;
pub mod format;
pub mod fs;
pub mod git;
pub mod glyphs;
pub mod highlight;
pub mod install;
pub mod ipc;
pub mod languagetool;
pub mod lsp;
pub mod os;
pub mod pictures;
pub mod release;
pub mod program;
pub mod project;
#[cfg(target_os = "linux")]
pub mod scope;
mod start;
pub mod syntaxes;
pub mod writes;

use std::sync::{Arc, OnceLock};

use crossbeam_channel::{Receiver, Sender};

use crate::state::action::Action;
pub use start::{at_once, start};

/// Handles to every background thread. Requests are fire-and-forget; replies
/// arrive as `Action`s on a single channel, drained at the top of each frame.
pub struct Workers {
    pub fs: fs::FsHandle,
    /// Every match of a search in one document — what the minimap and the rail
    /// mark, and the only thing here that reads a whole file to answer.
    pub find: find::FindHandle,
    pub highlight: highlight::HighlightHandle,
    pub lsp: lsp::LspHandle,
    /// Spelling and grammar, from a LanguageTool server the user runs.
    pub prose: languagetool::ProseHandle,
    /// A font for a character nothing installed has.
    pub glyphs: glyphs::GlyphsHandle,
    /// The other windows: who holds which file open, so no file is ever held
    /// by two of them.
    pub ipc: ipc::IpcHandle,
    /// Has the system ask for an administrator, so a test puts another here.
    pub administrator: fs::WriteAsAdministrator,
    /// The files of answers, each written in the order it was asked for.
    pub writes: writes::WritesHandle,
    /// Which virtual desktop each window is on.
    pub desktops: desktops::DesktopsHandle,
    /// Kept so the UI can push synthetic actions (e.g. from a file dialog).
    pub actions: Sender<Action>,
    /// The window to wake when a reply is posted. See [`Workers::wakes`].
    wake: Arc<OnceLock<egui::Context>>,
}

/// The others end with their handles. This one also hears from the threads it
/// starts, so it has to be told.
impl Drop for Workers {
    fn drop(&mut self) {
        self.lsp.shutdown();
    }
}

/// What the workers send on, what the frame loop reads, and the window that is
/// woken for what crosses.
fn crossing() -> (Sender<Action>, Receiver<Action>, Arc<OnceLock<egui::Context>>) {
        // A reply is drained at the top of a frame — so a reply that arrives
        // when no frame is coming is a reply nobody reads. egui only paints
        // when something asks it to, and the thing that usually asks is the
        // user moving the pointer; a pointer resting on a word is perfectly
        // still, which is exactly when a hover answer arrives. That is why the
        // popup for a word appeared only after nudging the mouse a pixel.
        //
        // So the channel the workers send on is not the one the frame loop
        // reads: this thread sits between them and wakes the window for what
        // it passes across. It is one hop and no lock, and no worker has to
        // know a window exists.
        let (tx, rx) = crossbeam_channel::unbounded::<Action>();
        let (out, inbox) = crossbeam_channel::unbounded::<Action>();
        let wake: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());
        crate::workers::start("workers", {
            let wake = wake.clone();
            move || {
                while let Ok(action) = rx.recv() {
                    if out.send(action).is_err() {
                        break;
                    }
                    // Whatever is already queued goes across with it, so a
                    // flood of diagnostics wakes the window once and not once
                    // per reply — the frame it wakes drains all of them.
                    while let Ok(more) = rx.try_recv() {
                        if out.send(more).is_err() {
                            return;
                        }
                    }
                    if let Some(ctx) = wake.get() {
                        ctx.request_repaint();
                    }
                }
            }
        });
        (tx, inbox, wake)
}

impl Workers {
    pub fn new() -> (Workers, Receiver<Action>) {
        let (tx, inbox, wake) = crossing();
        start::prepare(&tx);
        let desktops = desktops::spawn(tx.clone());
        let workers = Workers {
            administrator: fs::write_as_administrator,
            fs: fs::spawn(tx.clone()),
            find: find::spawn(tx.clone()),
            highlight: highlight::spawn(tx.clone()),
            lsp: lsp::spawn(tx.clone()),
            prose: languagetool::spawn(tx.clone()),
            glyphs: glyphs::spawn(tx.clone()),
            ipc: ipc::spawn(tx.clone(), desktops.clone()),
            writes: writes::spawn(tx.clone()),
            desktops,
            actions: tx,
            wake,
        };
        (workers, inbox)
    }

    /// Name the window a reply has to wake. Said once, at startup, before any
    /// worker can have answered; until it is said, replies still arrive, they
    /// just wait for a frame — which is what tests want and what the first
    /// frame does anyway.
    pub fn wakes(&self, ctx: &egui::Context) {
        let _ = self.wake.set(ctx.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The symptom this exists for: the pointer rests on a word, the answer
    /// comes back, and nothing paints — because a still pointer is no input,
    /// and no input is no frame. A reply has to be able to ask for one.
    #[test]
    fn a_reply_wakes_the_window() {
        let ctx = egui::Context::default();
        // Without the workers, some of which have something to say at once.
        let (replies, inbox, wake) = crossing();
        assert!(wake.set(ctx.clone()).is_ok());
        // Settle: egui asks for repaints of its own over the first few frames.
        for _ in 0..8 {
            let _ = crate::testing::frame(&ctx, Default::default(), |_| {});
        }
        assert!(!ctx.has_requested_repaint(), "nothing is waiting to paint");

        replies.send(Action::DropGaveUp { at_top: false }).unwrap();
        inbox
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the reply crossed to the frame loop");
        // The wake follows the reply across, so it may be an instant behind it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ctx.has_requested_repaint() && std::time::Instant::now() < deadline {
            std::hint::spin_loop();
        }
        assert!(ctx.has_requested_repaint(), "the reply asked for a frame");
    }
}
