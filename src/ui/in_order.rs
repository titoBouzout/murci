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
        let (count, struck) = together(&events, &places);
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

/// What one frame can take more than one of without their order showing.
#[derive(PartialEq)]
enum Struck {
    Text,
    Chord(egui::Modifiers, egui::Key),
}

/// How many of `events` one frame may have, and where its keys were struck.
fn together(events: &[Event], places: &[Place]) -> (usize, keymap::Struck) {
    let mut before = None;
    let mut struck = keymap::Struck::default();
    let mut places = places.iter().copied();
    // A click is read under the keys held at the end of its frame.
    let mut clicked = false;
    for (at, event) in events.iter().enumerate() {
        if clicked && matches!(event, Event::ModifiersChanged(_)) {
            return (at, struck);
        }
        clicked |= matches!(event, Event::PointerButton { .. });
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
}
