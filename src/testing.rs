//! The one folder the tests are allowed to write in.
//!
//! Before this, ninety-odd tests wrote straight into `std::env::temp_dir()`
//! under fixed names — `/tmp/murci-undo-restart`, and a document at
//! `/tmp/does-not-need-to-exist.rs` that a save in one of them turned into a
//! real file. Three things were wrong with that, and only the third is about
//! tidiness:
//!
//! - **A fixed name in a shared directory is not this run's.** `/tmp` belongs
//!   to everyone on the machine: two runs at once are one run reading the
//!   other's files, and a folder left by another account is a run that fails
//!   at the first write with no way to fix it but `rm`.
//! - **A leftover is state a later run reads.** A test that writes
//!   `undo.bin` and is killed leaves it there, and the next run starts from a
//!   file it did not write — which passes or fails for a reason nobody can
//!   see in the code.
//! - **And it littered.** Ten folders and a stray `.rs` file were sitting in
//!   `/tmp` when this was written.
//!
//! So: one root per *process*, named with the pid, made on demand. Tests are
//! threaded and share it, exactly as they shared `/tmp` — what they no longer
//! share is the machine.
//!
//! **Cleaning up is done on the way in, not on the way out.** There is no
//! teardown in `cargo test` — no place that runs after the last test — and a
//! guard per folder would have to be held by every test that made one, which
//! is the kind of bookkeeping a test forgets. Instead the first call sweeps
//! the roots of *other* runs that have not been touched for an hour: no run
//! here is anywhere near that (the corpus is the longest and has a five
//! minute budget), so an hour cannot be a run still going, and the worst case
//! is one root left behind until somebody next runs the tests.

use crate::state::action::Action;
use std::path::{Path, PathBuf};

/// Numbers below what is asked for, the same ones every run for one seed, so
/// that a random test that fails fails again.
pub fn dice(mut seed: u64) -> impl FnMut(usize) -> usize {
    move |below| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % below
    }
}

/// Where this run writes. `<temp>/murci-tests-<pid>`, made on first
/// use.
///
/// Answered once: it makes a directory, and the answer cannot change while
/// the process runs.
pub fn temp_root() -> &'static Path {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let base = std::env::temp_dir();
        // The name a file opened from there goes by: a Mac's is through a link,
        // and Windows' has a short name.
        let base = crate::disk::real(&base).unwrap_or(base);
        sweep(&base);
        let root = base.join(format!("murci-tests-{}", std::process::id()));
        // Whatever a previous process with this pid left — pids are reused —
        // is not ours and is not to be read.
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(&root).expect("a temp folder for the tests");
        root
    })
}

/// Where an install of the tests' own is: its user folder, its servers and the
/// place its launches meet are all found from here.
pub fn install() -> &'static Path {
    static INSTALL: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    INSTALL.get_or_init(|| {
        let install = temp_root().join("install");
        std::fs::create_dir_all(&install).expect("a folder for the tests' install");
        install
    })
}

/// How long a root has to have sat untouched before it is taken to be a run
/// that is over. See the note at the top: longer than any run here can be.
const STALE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Delete the roots other runs left behind. Failures are ignored throughout:
/// another account's folder is not ours to remove, and not removing it costs
/// nothing — the name it would clash with has our own pid in it.
fn sweep(base: &Path) {
    let Ok(entries) = std::fs::read_dir(base) else { return };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("murci-tests-") {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > STALE);
        if old {
            let _ = crate::workers::delete::dir_all(&entry.path());
        }
    }
}

/// A path in this run's folder that no other caller has.
///
/// For the tests that write: a name shared by ten of them is a file two
/// threads are saving at once, which is only harmless while they happen to be
/// writing the same bytes. The counter is the whole of it — the folder is
/// already this process's.
pub fn temp_path(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    temp_root().join(format!("{n}-{name}"))
}

/// Rename as a program beside the editor would. On Windows one that comes while
/// a folder is being looked into, by us or by a virus scanner, is refused, and
/// whoever asked asks again; what stays refused is a folder kept open. There a
/// file being saved has no name for an instant, too: one still gone is lost.
pub fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    loop {
        match crate::disk::patiently(|| std::fs::rename(from, to)) {
            Err(why) if cfg!(windows) && why.kind() == std::io::ErrorKind::NotFound && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            done => return done,
        }
    }
}

/// For a machine busy with every other test too: only what hangs takes this long.
pub const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

/// The next thing a worker says other than how far along it is, which it says
/// or not by how fast the machine is.
pub fn said(rx: &crossbeam_channel::Receiver<Action>, patience: std::time::Duration) -> Option<Action> {
    loop {
        match rx.recv_timeout(patience).ok()? {
            Action::Task { .. } => {}
            action => return Some(action),
        }
    }
}

/// One frame of `ctx`, as the backend would run it, minus the GPU.
///
/// egui asserts the frame's texture changes were uploaded before they are
/// dropped; no test here has a GPU to upload them to, so they are let go.
pub fn frame(
    ctx: &egui::Context,
    raw: egui::RawInput,
    ui: impl FnMut(&mut egui::Ui),
) -> egui::FullOutput {
    let mut out = ctx.run_ui(raw, ui);
    out.textures_delta.clear();
    out
}

/// The same for a frame a test drove by hand with `begin_pass`.
pub fn end_frame(ctx: &egui::Context) -> egui::FullOutput {
    let mut out = ctx.end_pass();
    out.textures_delta.clear();
    out
}
