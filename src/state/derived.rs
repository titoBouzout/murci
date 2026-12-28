//! Version-guarded derived values.
//!
//! Anything expensive to compute lives in one of these, tagged with the
//! authoritative version it was computed from. Render draws the best available
//! value and moves on; a reply that lost a race is dropped rather than applied.
//! Staleness is confined here and can never reach the authoritative state.

#[derive(Debug)]
pub struct Derived<T> {
    value: Option<T>,
    version: u64,
    /// A job is currently running for this value.
    pub inflight: bool,
    /// The value changed while a job was running; redispatch on completion.
    pub dirty: bool,
}

impl<T> Default for Derived<T> {
    fn default() -> Self {
        Self {
            value: None,
            version: 0,
            inflight: false,
            dirty: false,
        }
    }
}

/// Cloned with the view that holds one: a second view of a file is a second
/// place with the same answers in it until something asks again. What is
/// cloned is the *value and its version*, so the copy is exactly as stale as
/// the original and no more.
///
/// The two flags are deliberately *not* copied, because they are not about the
/// value: they are about a job, and a job belongs to the view that asked for
/// it. A worker's reply names one view, so a copy that inherited `inflight`
/// would be waiting for an answer addressed to somebody else — and since
/// `inflight` is what stops a second dispatch, it would wait forever and never
/// ask again. A fresh copy has no job outstanding, which is what `false` says.
impl<T: Clone> Clone for Derived<T> {
    fn clone(&self) -> Self {
        Derived {
            value: self.value.clone(),
            version: self.version,
            inflight: false,
            dirty: false,
        }
    }
}

impl<T> Derived<T> {
    pub fn get(&self) -> Option<&T> {
        self.value.as_ref()
    }

    /// The version of what this was worked out from.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn is_stale(&self, current: u64) -> bool {
        self.version != current
    }

    /// Accept a worker reply. Returns false if it lost a race and was dropped.
    pub fn accept(&mut self, version: u64, value: T) -> bool {
        if self.value.is_none() || version >= self.version {
            self.value = Some(value);
            self.version = version;
            true
        } else {
            false
        }
    }

    /// The value, to be corrected in place by whoever owns it.
    ///
    /// Not a way around versioning: it is for the case where the *state* layer
    /// knows something the worker's answer no longer reflects — a suggestion
    /// the user has just applied, whose squiggle would otherwise sit there
    /// until the next reply arrives from across a network.
    pub fn get_mut(&mut self) -> Option<&mut T> {
        self.value.as_mut()
    }

    pub fn clear(&mut self) {
        self.value = None;
        self.version = 0;
    }

    /// Keep the value, but say plainly that it describes text that is gone.
    ///
    /// For the case where the old answer is still a better thing to show than
    /// nothing: a file reloaded from disk is usually a few lines different from
    /// the one that was on screen, so its colours are mostly still right, and
    /// dropping them makes the whole view flash white and come back a frame
    /// later. This is the one thing `clear` cannot express — "no value" and "a
    /// value that is out of date" are different, and only the second one can be
    /// drawn.
    ///
    /// It is still *stale*, and everything that guards against staleness still
    /// applies: `is_stale` is true against any real version, and the reply for
    /// the current version replaces it.
    pub fn stale(&mut self) {
        self.version = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `stale` keeps something to draw and says it is out of date; `clear`
    /// leaves nothing to draw at all. The difference is a screen that flashes
    /// white on reload and one that does not.
    #[test]
    fn stale_keeps_the_value_and_clear_does_not() {
        let mut derived: Derived<&str> = Derived::default();
        assert!(derived.accept(7, "colours"));
        assert!(!derived.is_stale(7));

        derived.stale();
        assert_eq!(derived.get(), Some(&"colours"), "still something to draw");
        assert!(derived.is_stale(7), "and honestly described as out of date");
        assert!(derived.is_stale(8));

        // The answer for the text that is actually there replaces it.
        assert!(derived.accept(8, "new colours"));
        assert_eq!(derived.get(), Some(&"new colours"));
        assert!(!derived.is_stale(8));

        derived.clear();
        assert_eq!(derived.get(), None);
    }

    /// A copy takes the answer and not the job.
    ///
    /// The reply a worker sends names the view that asked, so a clone that
    /// inherited `inflight` would be waiting on an answer addressed to
    /// somebody else — and since `inflight` is what stops a second dispatch,
    /// it would wait forever. `Action::CloneTab` clones a whole `EditorView`,
    /// which is how a tab cloned mid-search would get one.
    #[test]
    fn a_copy_takes_the_value_and_not_the_job() {
        let mut derived: Derived<&str> = Derived::default();
        assert!(derived.accept(7, "matches"));
        derived.inflight = true;
        derived.dirty = true;

        let copy = derived.clone();
        assert_eq!(copy.get(), Some(&"matches"), "exactly as stale, and no more");
        assert!(!copy.is_stale(7));
        assert!(!copy.inflight, "no job of its own to wait for");
        assert!(!copy.dirty, "and nothing outstanding to redispatch");
    }
}
