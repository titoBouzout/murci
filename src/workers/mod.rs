pub mod format;
pub mod fs;
pub mod git;
pub mod highlight;
pub mod install;
pub mod ipc;
pub mod languagetool;
pub mod lsp;
pub mod os;
pub mod syntaxes;

use crossbeam_channel::{Receiver, Sender};

use crate::state::action::Action;

/// Handles to every background thread. Requests are fire-and-forget; replies
/// arrive as `Action`s on a single channel, drained at the top of each frame.
pub struct Workers {
    pub fs: fs::FsHandle,
    pub highlight: highlight::HighlightHandle,
    pub lsp: lsp::LspHandle,
    /// Spelling and grammar, from a LanguageTool server the user runs.
    pub prose: languagetool::ProseHandle,
    /// The other windows: who holds which file open, so no file is ever held
    /// by two of them.
    pub ipc: ipc::IpcHandle,
    /// Kept so the UI can push synthetic actions (e.g. from a file dialog).
    pub actions: Sender<Action>,
}

impl Workers {
    pub fn new() -> (Workers, Receiver<Action>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let workers = Workers {
            fs: fs::spawn(tx.clone()),
            highlight: highlight::spawn(tx.clone()),
            lsp: lsp::spawn(tx.clone()),
            prose: languagetool::spawn(tx.clone()),
            ipc: ipc::spawn(tx.clone()),
            actions: tx,
        };
        (workers, rx)
    }
}
