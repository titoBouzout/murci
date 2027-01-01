//! What is struck is answered in the order it was struck.
//!
//! A frame runs its commands before its text and reads both off the state it
//! began with, so what a slow frame gathered is handed over a frame at a time.

use std::collections::HashMap;

use egui::{Event, ImeEvent, RawInput, ViewportId};

use crate::keymap::{self, Place};

/// The events of each window still to be handed over.
#[derive(Default)]
pub struct InOrder {
    waiting: HashMap<ViewportId, Waiting>,
}

#[derive(Default)]
struct Waiting {
    events: Vec<Event>,
    /// Where each press among them was made.
    places: Vec<Place>,
}

/// Whether anything struck is still to be answered, in any window.
pub fn is_behind(ctx: &egui::Context) -> bool {
    ctx.with_plugin(|order: &mut InOrder| !order.waiting.is_empty()).unwrap_or(false)
}

impl egui::Plugin for InOrder {
    fn debug_name(&self) -> &'static str {
        "in order"
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut RawInput) {
        let Waiting { mut events, mut places } = self.waiting.remove(&input.viewport_id).unwrap_or_default();
        events.append(&mut input.events);
        places.append(&mut keymap::Struck::places(ctx, input.viewport_id));
        stay_while_held(&mut events, ctx.input(|input| input.pointer.any_down()));
        // egui counts from one frame to another, and a late one is no long press. Only a
        // finger has such a thing, which asks for the menu.
        let is_finger = ctx.input(|input| input.any_touches()) || events.iter().any(|event| matches!(event, Event::Touch { .. }));
        let most = if is_finger { egui::InputOptions::default().max_click_duration } else { f64::INFINITY };
        ctx.options_mut(|options| options.input_options.max_click_duration = most);
        let (count, struck) = together(&events, &places, Hand::of(ctx));
        struck.leave(ctx, input.viewport_id);
        let rest = events.split_off(count);
        if !rest.is_empty() {
            let presses = events.iter().filter(|event| matches!(event, Event::Key { pressed: true, .. })).count();
            let places = places.split_off(presses.min(places.len()));
            self.waiting.insert(input.viewport_id, Waiting { events: rest, places });
        }
        input.events = events;
    }

    // Not where they are held back: the frame about to begin would answer it.
    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        if self.waiting.contains_key(&ui.ctx().viewport_id()) {
            ui.ctx().request_repaint();
        }
    }
}

/// With a button held the pointer is followed outside the window too, and has not
/// left: a frame that ends with it gone has egui forget what it was dragging.
fn stay_while_held(events: &mut Vec<Event>, mut is_held: bool) {
    events.retain(|event| {
        if let Event::PointerButton { pressed, .. } = event {
            is_held = *pressed;
        }
        !(is_held && *event == Event::PointerGone)
    });
}

/// What one frame can take more than one of without their order showing.
#[derive(PartialEq)]
enum Struck {
    Text,
    Chord(egui::Modifiers, egui::Key),
}

/// What the pointer was doing before the frame.
struct Hand {
    is_dragging: bool,
    pressed_at: Option<egui::Pos2>,
    /// How far a click may go, as egui has it.
    reach: f32,
}

impl Hand {
    fn of(ctx: &egui::Context) -> Hand {
        Hand {
            is_dragging: ctx.dragged_id().is_some(),
            pressed_at: ctx.input(|input| input.pointer.press_origin()),
            reach: ctx.options(|options| options.input_options.max_click_dist),
        }
    }
}

/// How many of `events` one frame may have, and where its keys were struck.
fn together(events: &[Event], places: &[Place], hand: Hand) -> (usize, keymap::Struck) {
    let mut before = None;
    let mut struck = keymap::Struck::default();
    let mut places = places.iter().copied();
    // A click is read under the keys held at the end of its frame.
    let mut clicked = None;
    let mut pressed_at = hand.pressed_at;
    let mut is_away = false;
    for (at, event) in events.iter().enumerate() {
        if clicked.is_some() && matches!(event, Event::ModifiersChanged(_)) {
            return (at, struck);
        }
        match event {
            // egui asks once a frame what is under the pointer, and where it is last.
            Event::PointerMoved(to) if clicked.is_some_and(|at| at != *to) => return (at, struck),
            Event::PointerMoved(to) => is_away |= pressed_at.is_some_and(|from| from.distance(*to) > hand.reach),
            // And what is let go of in the frame it is taken away was never taken.
            Event::PointerButton { pressed: false, .. } if is_away && !hand.is_dragging => return (at, struck),
            Event::PointerButton { pos, pressed, .. } => {
                clicked = Some(*pos);
                pressed_at = pressed.then_some(*pos);
            }
            _ => {}
        }
        let now = match event {
            Event::Key { pressed: true, key, modifiers, .. } => match events.get(at + 1) {
                Some(Event::Text(_)) => Some(Struck::Text),
                _ => Some(Struck::Chord(*modifiers, *key)),
            },
            Event::Text(_) | Event::Ime(ImeEvent::Commit(_)) => Some(Struck::Text),
            Event::Cut
            | Event::Copy
            | Event::Paste(_)
            | Event::PasteImage(_)
            | Event::MiddleClickPaste { .. }
            | Event::PointerButton { pressed: true, .. } => None,
            _ => continue,
        };
        if before.as_ref().is_some_and(|before| now.is_none() || *before != now) {
            return (at, struck);
        }
        if let Event::Key { key, modifiers, .. } = event
            && !struck.add(*modifiers, *key, places.next().unwrap_or_default())
        {
            return (at, struck);
        }
        before = Some(now);
    }
    (events.len(), struck)
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers};

    use crate::state::action::Action;
    use crate::state::AppState;
    use crate::workers::Workers;

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers }
    }

    fn typed(letter: Key, text: &str) -> [Event; 2] {
        [key(letter, Modifiers::NONE), Event::Text(text.into())]
    }

    /// A new file after one frame struck all of `events`, and those it took.
    fn after(events: Vec<Event>) -> AppState {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let ctx = egui::Context::default();
        ctx.add_plugin(super::InOrder::default());
        let mut struck = Some(events);
        for frame in 0..12 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))),
                // The keyboard is taken over the first frames.
                events: if frame == 2 { struck.take().unwrap_or_default() } else { Vec::new() },
                ..Default::default()
            };
            let mut actions = Vec::new();
            crate::testing::frame(&ctx, raw, |ui| actions.extend(crate::ui::render(&state, ui)));
            for action in actions {
                state.apply(action, &w);
            }
        }
        state
    }

    fn text(state: &AppState) -> String {
        state.active_doc().unwrap().text.to_string()
    }

    #[test]
    fn a_frame_of_keys_is_what_was_typed() {
        let mut events = Vec::new();
        events.extend(typed(Key::A, "a"));
        events.extend(typed(Key::B, "b"));
        events.push(key(Key::Enter, Modifiers::NONE));
        events.extend(typed(Key::C, "c"));
        events.push(key(Key::ArrowLeft, Modifiers::NONE));
        events.push(Event::Paste("d".into()));
        events.push(key(Key::Enter, Modifiers::NONE));
        events.push(key(Key::Enter, Modifiers::NONE));
        assert_eq!(text(&after(events)), "ab\nd\n\nc");
    }

    /// A quit waits for this: a Mac's ⌘Q is its menu's, and is heard first.
    #[test]
    fn what_was_struck_before_is_behind_until_answered() {
        let ctx = egui::Context::default();
        ctx.add_plugin(super::InOrder::default());
        let mut struck = Vec::from(typed(Key::A, "a"));
        struck.push(key(Key::Enter, Modifiers::NONE));
        struck.extend(typed(Key::B, "b"));
        let mut behind = Vec::new();
        for events in [struck, Vec::new(), Vec::new()] {
            let _ = crate::testing::frame(&ctx, egui::RawInput { events, ..Default::default() }, |ui| behind.push(super::is_behind(ui.ctx())));
        }
        behind.dedup();
        assert_eq!(behind, [true, false]);
    }

    /// What is typed after a chord goes where the chord took the keyboard.
    #[test]
    fn text_after_a_chord_is_the_fields() {
        for chord in [Key::P, Key::F] {
            let mut events = vec![key(chord, crate::keymap::PRIMARY)];
            events.extend(typed(Key::A, "a"));
            events.extend(typed(Key::B, "b"));
            let state = after(events);
            assert_eq!(text(&state), "", "{chord:?}");
            let palette = state.win().palette.as_ref().map(|palette| palette.query().to_string());
            let row = state.active_shelf().map(|view| state.shelves[&view].query().to_string());
            assert_eq!(palette.or(row).as_deref(), Some("ab"), "{chord:?}");
        }
    }

    /// What one frame's pointer did over two things beside each other, by name.
    fn pointed(events: Vec<Event>) -> Vec<&'static str> {
        let ctx = egui::Context::default();
        ctx.add_plugin(super::InOrder::default());
        let mut happened = Vec::new();
        for events in [Vec::new(), Vec::new(), events, Vec::new(), Vec::new(), Vec::new(), Vec::new()] {
            let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))), events, ..Default::default() };
            let _ = crate::testing::frame(&ctx, raw, |ui| {
                for (left, names) in [(0.0, ["left clicked", "left taken", "left let go"]), (400.0, ["right clicked", "right taken", "right let go"])] {
                    let rect = egui::Rect::from_min_size(egui::pos2(left, 0.0), egui::vec2(100.0, 100.0));
                    let one = ui.interact(rect, egui::Id::unique(names[0]), egui::Sense::click_and_drag());
                    let did = [one.clicked(), one.drag_started(), one.drag_stopped()];
                    happened.extend(names.into_iter().zip(did).filter(|(_, did)| *did).map(|(name, _)| name));
                }
            });
        }
        happened
    }

    /// Where the pointer is said to be again, or shook a little, is no way gone: each
    /// frame more would count towards the time a click may take.
    #[test]
    fn a_click_is_in_no_more_frames_than_it_was() {
        let at = egui::pos2(50.0, 50.0);
        let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let frames = |events: Vec<Event>| {
            let ctx = egui::Context::default();
            ctx.add_plugin(super::InOrder::default());
            let mut struck = Some(events);
            let mut count = 1;
            loop {
                let mut is_behind = false;
                let raw = egui::RawInput { events: struck.take().unwrap_or_default(), ..Default::default() };
                let _ = crate::testing::frame(&ctx, raw, |ui| is_behind = super::is_behind(ui.ctx()));
                if !is_behind {
                    return count;
                }
                count += 1;
            }
        };
        let to = |x| Event::PointerMoved(at + egui::vec2(x, 0.0));
        assert_eq!(frames(vec![to(0.0), button(true), to(0.0), button(false)]), 1);
        assert_eq!(frames(vec![to(0.0), button(true), to(2.0), button(false)]), 2);
        assert_eq!(frames(vec![to(0.0), button(true), to(200.0), button(false)]), 3);
    }

    /// A slow frame has all of a gesture, and it is of what it began on.
    #[test]
    fn a_press_is_of_what_was_under_it() {
        let (left, right) = (egui::pos2(50.0, 50.0), egui::pos2(450.0, 50.0));
        let to = Event::PointerMoved;
        let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        assert_eq!(pointed(vec![to(left), button(left, true), to(right)]), ["left taken"]);
        assert_eq!(pointed(vec![to(left), button(left, true), to(right), button(right, false)]), ["left taken", "left let go"]);
        assert_eq!(pointed(vec![to(left), button(left, true), button(left, false), to(right)]), ["left clicked"]);
        assert_eq!(pointed(vec![to(left), button(left, true), button(left, false), to(right), button(right, true), button(right, false)]), ["left clicked", "right clicked"]);
    }

    /// Out of the window, in whichever frame it is said to have left, a drag goes on.
    #[test]
    fn a_drag_goes_on_outside_the_window() {
        let (left, edge, out) = (egui::pos2(50.0, 50.0), egui::pos2(-10.0, 50.0), egui::pos2(-60.0, 50.0));
        let to = Event::PointerMoved;
        let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for left_with in [vec![to(edge), Event::PointerGone], vec![to(edge), Event::PointerGone, to(edge)]] {
            let ctx = egui::Context::default();
            ctx.add_plugin(super::InOrder::default());
            let mut is_at = None;
            let mut hovers = false;
            let mut frame = |events: Vec<Event>| {
                let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))), events, ..Default::default() };
                let _ = crate::testing::frame(&ctx, raw, |ui| {
                    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0));
                    let one = ui.interact(rect, egui::Id::unique("carried"), egui::Sense::click_and_drag());
                    is_at = one.interact_pointer_pos().filter(|_| one.dragged());
                    hovers = ui.input(|input| input.pointer.has_pointer());
                });
                (is_at, hovers)
            };
            frame(Vec::new());
            frame(vec![to(left), button(left, true)]);
            frame(vec![to(left + egui::vec2(20.0, 0.0))]);
            frame(left_with);
            assert_eq!(frame(vec![to(out)]).0, Some(out));
            // Let go of, it can leave.
            frame(vec![button(out, false), Event::PointerGone]);
            assert_eq!(frame(Vec::new()), (None, false));
        }
    }

    /// A frame that took long comes between the two, or the button was held. A
    /// finger held there is another thing: it asks for the menu.
    #[test]
    fn a_click_may_take_any_time() {
        let at = egui::pos2(50.0, 50.0);
        for by_finger in [false, true] {
            let ctx = egui::Context::default();
            ctx.add_plugin(super::InOrder::default());
            let press = |pressed| {
                let phase = if pressed { egui::TouchPhase::Start } else { egui::TouchPhase::End };
                let touch = Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(0), phase, pos: at, force: None };
                let button = Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
                by_finger.then_some(touch).into_iter().chain([Event::PointerMoved(at), button]).collect::<Vec<_>>()
            };
            let mut did = [false; 3];
            for (time, events) in [(0.0, Vec::new()), (0.1, press(true)), (5.0, Vec::new()), (5.1, press(false)), (5.2, Vec::new())] {
                let raw = egui::RawInput { time: Some(time), screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))), events, ..Default::default() };
                let _ = crate::testing::frame(&ctx, raw, |ui| {
                    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0));
                    let one = ui.interact(rect, egui::Id::unique("pressed"), egui::Sense::click_and_drag());
                    for (did, now) in did.iter_mut().zip([one.clicked(), one.secondary_clicked(), one.drag_started()]) {
                        *did |= now;
                    }
                });
            }
            assert_eq!(did[..2], [!by_finger, by_finger], "by finger: {by_finger}");
            assert!(by_finger || !did[2], "held still, it is not dragged");
        }
    }
}
