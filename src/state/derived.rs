//! Version-guarded derived values.
//!
//! Anything expensive to compute lives in one of these, tagged with the
//! authoritative version it was computed from. Render draws the best available
//! value and moves on; a reply that lost a race is dropped rather than applied.
//! Staleness is confined here and can never reach the authoritative state.

#[derive(Clone, Debug)]
pub struct Derived<T> {
    value: Option<T>,
    version: u64,
}

impl<T> Default for Derived<T> {
    fn default() -> Self {
        Self { value: None, version: 0 }
    }
}

impl<T> Derived<T> {
    pub fn get(&self) -> Option<&T> {
        self.value.as_ref()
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_that_lost_the_race_is_dropped() {
        let mut derived: Derived<&str> = Derived::default();
        assert!(derived.accept(7, "new"));
        assert!(!derived.accept(6, "old"));
        assert_eq!(derived.get(), Some(&"new"));
        assert!(derived.is_stale(8) && !derived.is_stale(7));
        derived.clear();
        assert_eq!(derived.get(), None);
    }
}
