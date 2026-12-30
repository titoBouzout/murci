//! Giving back the memory of a long text.
//!
//! A rope is a piece of memory per kilobyte of it: freeing a long one takes
//! many frames, and what is freed stays with the allocator, which hands back
//! only what happens to lie at the end of its heaps.

use std::time::Duration;

use ropey::Rope;

/// A text shorter than this is freed where it is.
const LONG: usize = 4 * 1024 * 1024;

/// How long the workers have to let go of their own snapshots of the text, so
/// that it is this one that frees it.
const OTHERS: Duration = Duration::from_secs(1);

/// Free a text nothing shows any more, off this thread when it is a long one.
pub fn text(text: Rope) {
    if text.len_bytes() < LONG {
        return;
    }
    crate::workers::start("release", move || {
        std::thread::sleep(OTHERS);
        drop(text);
        trim();
    });
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim() {
    // SAFETY: it takes no pointer and may be called from any thread.
    unsafe { libc::malloc_trim(0) };
}

/// The other allocators give back what is free by themselves.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn trim() {}
