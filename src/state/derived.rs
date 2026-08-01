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

    pub fn clear(&mut self) {
        self.value = None;
        self.version = 0;
    }
}
