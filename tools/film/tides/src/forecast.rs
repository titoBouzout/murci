use std::f32::consts::TAU;
use std::fmt;

use crate::harbor::{Boat, Harbor};

/// Minutes from one high tide to the next.
const PERIOD: f32 = 745.0;
const STEP: usize = 10;

/// A time of day, in minutes since midnight.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(pub u16);

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.0 / 60, self.0 % 60)
    }
}

/// While the water is high enough.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub opens: Time,
    pub closes: Time,
    pub highest: f32,
}

pub struct Forecast<'a> {
    harbor: &'a Harbor,
    phase: f32,
}

impl<'a> Forecast<'a> {
    pub fn for_day(harbor: &'a Harbor, day: u16) -> Self {
        // The tide comes fifty minutes later every day.
        let phase = f32::from(day) * 50.0 % PERIOD;
        Forecast { harbor, phase }
    }

    /// Meters above the lowest tide.
    pub fn tide_at(&self, time: Time) -> f32 {
        let angle = (f32::from(time.0) - self.phase) / PERIOD * TAU;
        1.6 * (1.0 + angle.cos()) / 2.0
    }

    /// Every stretch of the day a boat can leave in.
    pub fn windows(&self, boat: &Boat) -> Vec<Window> {
        let mut windows: Vec<Window> = Vec::new();
        let mut is_open = false;
        for minute in (0..1440).step_by(STEP) {
            let time = Time(minute);
            let tide = self.tide_at(time);
            if !self.harbor.is_deep_enough(boat, tide) {
                is_open = false;
                continue;
            }
            match windows.last_mut().filter(|_| is_open) {
                Some(window) => {
                    window.closes = time;
                    window.highest = window.highest.max(tide);
                }
                None => windows.push(Window { opens: time, closes: time, highest: tide }),
            }
            is_open = true;
        }
        windows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shallow_boat_leaves_whenever_it_wants() {
        let harbor = Harbor::new("Puerto Azul", 5.0);
        let boat = Boat { name: "Gaviota".into(), draft: 0.4 };
        let windows = Forecast::for_day(&harbor, 1).windows(&boat);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].opens.to_string(), "00:00");
    }

    #[test]
    fn a_deep_boat_waits_for_the_tide() {
        let harbor = Harbor::new("Puerto Azul", 1.5);
        let boat = Boat { name: "Ballena".into(), draft: 2.2 };
        assert!(Forecast::for_day(&harbor, 1).windows(&boat).len() > 1);
    }
}
