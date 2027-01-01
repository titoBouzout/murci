//! The virtual desktops: which one is shown, which one each window is on, and
//! putting a window back on its own.
//!
//! X11 says so as it changes (`x11`); Windows only answers when asked, which is
//! when the focus moves and before a launch is served (`windows`). Wayland tells
//! no program, and brings windows back itself where it can; macOS has no call
//! for it. There nothing is ever said, and every window counts as in sight.

use crossbeam_channel::{Receiver, Sender};

use crate::state::action::Action;
use crate::state::window::WindowId;
use crate::user::session::Desktop;

#[cfg(target_os = "linux")]
mod x11;
#[cfg(windows)]
mod windows;

/// Where a viewport leaves which window of the system it is
/// (`vendor/egui-winit`).
pub fn native_id(viewport: egui::ViewportId) -> egui::Id {
    egui::Id::unique(("native-window", viewport))
}

/// A window of ours, by the name the system has for it.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct Held {
    pub window: WindowId,
    pub native: u64,
    /// Where it was last known to be, which is where it goes back to.
    pub to: Option<Desktop>,
}

enum Ask {
    /// These are the windows there are.
    Follow(Vec<Held>),
    #[cfg_attr(not(windows), allow(dead_code))]
    Look,
    Then(Box<Action>),
}

#[derive(Clone)]
pub struct DesktopsHandle {
    tx: Sender<Ask>,
}

impl DesktopsHandle {
    /// Say which windows there are. Those not known yet go where they were.
    pub fn follow(&self, held: Vec<Held>) {
        let _ = self.tx.send(Ask::Follow(held));
    }

    /// Say again where every window is, on a system that does not by itself.
    #[cfg(windows)]
    pub fn look(&self) {
        let _ = self.tx.send(Ask::Look);
    }

    /// Hand this over once it has been said where every window is.
    pub fn then(&self, action: Action) {
        let _ = self.tx.send(Ask::Then(Box::new(action)));
    }
}

/// What a system can be asked about its desktops.
trait System {
    /// These windows are new: put them where they were, and in sight.
    fn meet(&mut self, held: &[Held]);
    /// Say where every window is, if nobody else does.
    fn look(&mut self, held: &[Held]);
    /// The desktop that is shown, where windows just made are.
    fn shown(&self, made: &[Held]) -> Option<Desktop>;
}

/// Where nobody is asked anything.
struct Silent;

impl System for Silent {
    fn meet(&mut self, _: &[Held]) {}
    fn look(&mut self, _: &[Held]) {}
    fn shown(&self, _: &[Held]) -> Option<Desktop> {
        None
    }
}

pub fn spawn(actions: Sender<Action>) -> DesktopsHandle {
    let (tx, rx) = crossbeam_channel::unbounded();
    crate::workers::start("desktops", move || {
        let connect = |actions: &Sender<Action>| -> Box<dyn System> {
            #[cfg(target_os = "linux")]
            match x11::Desktops::connect(actions.clone()) {
                Ok(x11) => return Box::new(x11),
                Err(why) => complain!("desktops: {why}"),
            }
            #[cfg(windows)]
            match windows::Desktops::new(actions.clone()) {
                Ok(windows) => return Box::new(windows),
                Err(why) => complain!("desktops: {why}"),
            }
            let _ = actions;
            Box::new(Silent)
        };
        run(&rx, &actions, connect);
    });
    DesktopsHandle { tx }
}

/// `connect` is only called once there is a window a system has a name for,
/// which on Wayland there never is.
fn run(rx: &Receiver<Ask>, actions: &Sender<Action>, connect: impl Fn(&Sender<Action>) -> Box<dyn System>) {
    let mut system: Option<Box<dyn System>> = None;
    let mut known: Vec<Held> = Vec::new();
    while let Ok(ask) = rx.recv() {
        match ask {
            Ask::Follow(held) => {
                let is_first = system.is_none();
                if held.is_empty() && is_first {
                    continue;
                }
                let system = system.get_or_insert_with(|| connect(actions));
                let mut new: Vec<Held> = held.iter().filter(|held| !known.iter().any(|old| (old.window, old.native) == (held.window, held.native))).copied().collect();
                if is_first {
                    let shown = system.shown(&new);
                    keep_one_here(&mut new, shown);
                }
                system.meet(&new);
                system.look(&held);
                known = held;
            }
            Ask::Look => {
                if let Some(system) = &mut system {
                    system.look(&known);
                }
            }
            Ask::Then(action) => {
                if let Some(system) = &mut system {
                    system.look(&known);
                }
                if actions.send(*action).is_err() {
                    return;
                }
            }
        }
    }
}

/// Somebody who starts the editor is looking at this desktop: when every window
/// would leave it, the first stays.
fn keep_one_here(new: &mut [Held], shown: Option<Desktop>) {
    let leaves = |held: &Held| held.to.is_some_and(|to| !to.is_shown(shown));
    if new.iter().all(leaves)
        && let Some(first) = new.first_mut()
    {
        first.to = None;
    }
}

/// A place on the screens, in their pixels.
#[cfg_attr(target_os = "macos", allow(dead_code))]
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
impl Area {
    /// The top edge of a window, which is what it is moved by.
    pub fn edge(self) -> Area {
        Area { bottom: self.top + 24, left: self.left + 24, right: (self.right - 24).max(self.left + 25), ..self }
    }

    #[cfg(any(target_os = "linux", test))]
    fn meets(self, other: Area) -> bool {
        self.left < other.right && other.left < self.right && self.top < other.bottom && other.top < self.bottom
    }

    /// The nearest place that is whole on a screen, no bigger than it.
    pub fn placed_in(self, screen: Area) -> Area {
        let along = |from: i32, to: i32, start: i32, end: i32| {
            let long = (to - from).min(end - start);
            let from = from.clamp(start, end - long);
            (from, from + long)
        };
        let (left, right) = along(self.left, self.right, screen.left, screen.right);
        let (top, bottom) = along(self.top, self.bottom, screen.top, screen.bottom);
        Area { left, top, right, bottom }
    }

    #[cfg(any(target_os = "linux", test))]
    /// Where a window that can be reached on none of these goes.
    pub fn into_sight(self, screens: &[Area]) -> Option<Area> {
        if screens.iter().any(|screen| self.edge().meets(*screen)) {
            return None;
        }
        let (x, y) = (i64::from(self.left + (self.right - self.left) / 2), i64::from(self.top));
        let away = |screen: &&Area| {
            let along = |at: i64, start: i32, end: i32| (i64::from(start) - at).max(at - i64::from(end)).max(0);
            along(x, screen.left, screen.right).pow(2) + along(y, screen.top, screen.bottom).pow(2)
        };
        screens.iter().min_by_key(away).map(|screen| self.placed_in(*screen))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn area([left, top, right, bottom]: [i32; 4]) -> Area {
        Area { left, top, right, bottom }
    }

    #[test]
    fn a_window_is_moved_no_further_than_it_has_to_be() {
        let screen = [0, 0, 1920, 1040];
        for (at, to) in [
            // On a second screen, to the right or above, that is gone.
            ([2500, 100, 3300, 700], [1120, 100, 1920, 700]),
            ([100, -900, 900, -300], [100, 0, 900, 600]),
            // Bigger than what is left.
            ([-3000, -50, 0, 2000], [0, 0, 1920, 1040]),
        ] {
            assert_eq!(area(at).into_sight(&[area(screen)]), Some(area(to)), "{at:?}");
        }
        assert_eq!(area([0, 0, 100, 100]).placed_in(area([-1920, 0, -10, 1000])), area([-110, 0, -10, 100]));
    }

    #[test]
    fn a_window_that_can_be_reached_stays() {
        let screens = [area([0, 0, 1920, 1080]), area([1920, 200, 3200, 1000])];
        for at in [
            [5, 5, 50, 50],
            [1800, 100, 2600, 700],
            // Half out, by its side or its foot.
            [-700, 10, 100, 600],
            [1000, 1050, 1800, 1700],
        ] {
            assert_eq!(area(at).into_sight(&screens), None, "{at:?}");
        }
        // Its top is out of reach, whatever else shows; and the nearest is taken.
        assert_eq!(area([100, -300, 900, 300]).into_sight(&screens), Some(area([100, 0, 900, 600])));
        assert_eq!(area([4000, 300, 4400, 600]).into_sight(&screens), Some(area([2800, 300, 3200, 600])));
        assert_eq!(area([4000, 300, 4400, 600]).into_sight(&[]), None, "no screen is known");
    }

    fn held(window: u64, to: Option<u128>) -> Held {
        Held { window: WindowId(window), native: window + 100, to: to.map(Desktop) }
    }

    #[test]
    fn something_is_left_on_the_desktop_it_was_started_from() {
        let kept = |to: &[Option<u128>], shown: Option<u128>| {
            let mut new: Vec<Held> = to.iter().map(|to| held(0, *to)).collect();
            keep_one_here(&mut new, shown.map(Desktop));
            new.iter().map(|held| held.to.map(|to| to.0)).collect::<Vec<_>>()
        };
        assert_eq!(kept(&[Some(1), Some(2)], Some(0)), [None, Some(2)]);
        assert_eq!(kept(&[Some(1), Some(0)], Some(0)), [Some(1), Some(0)]);
        assert_eq!(kept(&[Some(1), None], Some(0)), [Some(1), None], "one that has no place of its own is here");
        assert_eq!(kept(&[Some(Desktop::ALL.0)], Some(0)), [Some(Desktop::ALL.0)]);
        assert!(kept(&[], Some(0)).is_empty());
    }

    type Asked = Vec<(&'static str, Vec<Held>)>;

    #[derive(Clone, Default)]
    struct Seen(Arc<Mutex<Asked>>);

    impl System for Seen {
        fn meet(&mut self, held: &[Held]) {
            self.0.lock().unwrap().push(("meet", held.to_vec()));
        }
        fn look(&mut self, held: &[Held]) {
            self.0.lock().unwrap().push(("look", held.to_vec()));
        }
        fn shown(&self, _: &[Held]) -> Option<Desktop> {
            Some(Desktop(0))
        }
    }

    /// A window is met once, again when it is another of the system's, and a
    /// launch is handed over after it was said where the windows are.
    #[test]
    fn each_window_is_put_back_once() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let (actions, inbox) = crossbeam_channel::unbounded();
        let handle = DesktopsHandle { tx };
        handle.then(Action::SetFont("early".into()));
        handle.follow(Vec::new());
        handle.follow(vec![held(1, Some(3)), held(2, Some(4))]);
        handle.follow(vec![held(1, None), held(2, None), held(3, None)]);
        // The root's window went to the third when the first was closed.
        let handed = Held { native: 101, ..held(3, Some(5)) };
        handle.follow(vec![handed]);
        handle.then(Action::SetFont("late".into()));
        drop(handle);
        let seen = Seen::default();
        run(&rx, &actions, |_| Box::new(seen.clone()));
        assert_eq!(
            *seen.0.lock().unwrap(),
            [
                ("meet", vec![held(1, None), held(2, Some(4))]),
                ("look", vec![held(1, Some(3)), held(2, Some(4))]),
                ("meet", vec![held(3, None)]),
                ("look", vec![held(1, None), held(2, None), held(3, None)]),
                ("meet", vec![handed]),
                ("look", vec![handed]),
                ("look", vec![handed]),
            ]
        );
        assert_eq!(inbox.try_iter().count(), 2, "with nobody to ask it is handed over all the same");
    }
}
