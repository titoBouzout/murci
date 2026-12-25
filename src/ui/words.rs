//! The words the interface shows, which can be selected and copied wherever
//! they are: part of them by dragging, all of them by right-clicking.
//!
//! egui's own label selection is not used because any press drops it, the
//! right one included, so there would be nothing left for a menu to copy.

use std::sync::Arc;

use egui::text::CCursor;
use egui::text_selection::{TextCursorState, visuals::paint_text_selection};
use egui::{Color32, Context, Galley, Id, PointerButton, Pos2, Response, Sense, Ui};

use crate::keymap::command::Target;
use crate::state::AppState;
use crate::state::action::Action;
use crate::user::menus::MenuId;

/// What is selected in this window, and in which words. One at a time.
#[derive(Clone)]
struct Selected {
    label: Id,
    text: String,
    cursor: TextCursorState,
}

/// A right-click on some words: which menu it opens and where, and what that
/// copies.
#[derive(Clone)]
struct Asked {
    menu: Id,
    which: MenuId,
    at: Pos2,
    text: String,
}

fn selected_key(ctx: &Context) -> Id {
    Id::unique(("words-selected", ctx.viewport_id()))
}

fn asked_key(ctx: &Context) -> Id {
    Id::unique(("words-asked", ctx.viewport_id()))
}

/// What words that are only read sense: a drag to select, and never the Tab key.
pub fn read_only() -> Sense {
    Sense::click_and_drag() - Sense::FOCUSABLE
}

/// A run of words, wrapped where the room ends.
pub fn label(ui: &mut Ui, text: impl Into<egui::WidgetText>) -> Response {
    let (at, galley, response) = egui::Label::new(text).selectable(true).layout_in_ui(ui);
    let color = ui.visuals().text_color();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, galley.text()));
    if let Some(asked) = paint(ui, &response, at, galley, color) {
        ask_here(ui, asked);
    }
    response
}

/// The same on one line, cropped, with the whole of it in a tooltip then.
pub fn line(state: &AppState, ui: &mut Ui, text: impl Into<egui::WidgetText>) -> Response {
    let (at, galley, response) = egui::Label::new(text).selectable(true).truncate().layout_in_ui(ui);
    let color = ui.visuals().text_color();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, galley.text()));
    whole(state, &response, &galley);
    if let Some(asked) = paint(ui, &response, at, galley, color) {
        ask_here(ui, asked);
    }
    response
}

/// The whole of a line in a tooltip, when it was cropped.
pub fn whole(state: &AppState, response: &Response, galley: &Galley) {
    if galley.elided {
        super::tooltip::on(state, response, galley.text());
    }
}

/// Draw words already laid out at `at`, as something that can be selected.
/// `response` is the widget they are in, which has to sense a drag. Answers the
/// words a right click asked about, for the caller to open a menu on.
pub fn paint(ui: &Ui, response: &Response, at: Pos2, mut galley: Arc<Galley>, color: Color32) -> Option<String> {
    if !ui.is_rect_visible(response.rect) {
        return None;
    }
    let asked = select(ui, response, at, &mut galley);
    ui.painter().galley(at, galley, color);
    asked
}

fn ask_here(ui: &Ui, text: String) {
    if let Some(at) = ui.ctx().input(|i| i.pointer.interact_pos()) {
        ask(ui.ctx(), MenuId::Widget, at, text);
    }
}

/// Open a menu about these words, or about none.
pub fn ask(ctx: &Context, which: MenuId, at: Pos2, text: String) {
    // One of its own each time: one that only moved is closed by the click that moved it.
    let menu = Id::unique(("words-menu", ctx.viewport_id(), ctx.cumulative_pass_nr()));
    egui::Popup::open_id(ctx, menu);
    let key = asked_key(ctx);
    ctx.data_mut(|d| d.insert_temp(key, Asked { menu, which, at, text }));
}

fn select(ui: &Ui, response: &Response, at: Pos2, galley: &mut Arc<Galley>) -> Option<String> {
    let ctx = ui.ctx();
    let key = selected_key(ctx);
    let mut cursor = ctx
        .data(|d| d.get_temp::<Selected>(key))
        .filter(|held| held.label == response.id && held.text == galley.text())
        .map(|held| held.cursor);

    let (pressed, right, pointer, typed) = ctx.input(|i| {
        let typed = i.events.iter().any(|event| match event {
            egui::Event::Text(_) => true,
            egui::Event::Key { pressed, modifiers, .. } => *pressed && !modifiers.command && !modifiers.ctrl,
            _ => false,
        });
        (i.pointer.primary_pressed(), i.pointer.secondary_pressed(), i.pointer.interact_pos(), typed)
    });
    // A press anywhere else is about something else, and so is typing.
    if cursor.is_some() && (typed || (pressed && !response.hovered())) {
        cursor = None;
        ctx.data_mut(|d| d.remove::<Selected>(key));
    }
    let dragged = response.is_pointer_button_down_on() && ctx.input(|i| i.pointer.primary_down());
    let mine = dragged || (pressed && response.hovered()) || response.clicked_by(PointerButton::Primary);
    if mine && !right && let Some(pointer) = pointer {
        let under: CCursor = galley.cursor_from_pos(pointer - at);
        let mut now = cursor.take().unwrap_or_default();
        now.pointer_interaction(ui, response, under, galley, dragged);
        ctx.data_mut(|d| {
            d.insert_temp(key, Selected { label: response.id, text: galley.text().to_owned(), cursor: now });
        });
        cursor = Some(now);
    }

    let range = cursor.and_then(|cursor| cursor.range(galley)).filter(|range| !range.is_empty());
    let asked = response
        .secondary_clicked()
        .then(|| range.map_or(galley.text(), |range| range.slice_str(galley.text())).to_owned());
    if let Some(range) = range {
        // Taken, so the document does not answer the same key with its own selection.
        let copy = ctx.input_mut(|i| {
            let before = i.events.len();
            i.events.retain(|event| !matches!(event, egui::Event::Copy));
            i.events.len() < before
        });
        if copy {
            ctx.copy_text(range.slice_str(galley.text()).to_owned());
        }
        paint_text_selection(galley, ui.visuals(), &range, None);
    }
    asked
}

/// Whether the menu of some words is up, which a tooltip would cover.
pub fn menu_is_open(ctx: &Context) -> bool {
    let key = asked_key(ctx);
    ctx.data(|d| d.get_temp::<Asked>(key)).is_some_and(|asked| egui::Popup::is_id_open(ctx, asked.menu))
}

/// The menu of whatever words were right-clicked. Drawn once a window, by
/// itself, since the words may go while it is up: a tooltip's do.
pub fn menu(state: &AppState, ui: &Ui, actions: &mut Vec<Action>) {
    let ctx = ui.ctx();
    let key = asked_key(ctx);
    let Some(asked) = ctx.data(|d| d.get_temp::<Asked>(key)) else {
        return;
    };
    if !egui::Popup::is_id_open(ctx, asked.menu) {
        ctx.data_mut(|d| d.remove::<Asked>(key));
        return;
    }
    let popup = egui::Popup::new(asked.menu, ctx.clone(), asked.at, ui.layer_id())
        .kind(egui::PopupKind::Menu)
        .layout(egui::Layout::top_down_justified(egui::Align::Min))
        .style(egui::containers::menu::menu_style)
        .open_memory(None);
    super::context_menu::show(state, popup, asked.which, &Target::Text(asked.text), actions);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, vec2};

    struct Page {
        ctx: Context,
        state: AppState,
        words: egui::Rect,
    }

    impl Page {
        fn frame(&mut self, events: Vec<Event>) -> (Vec<Action>, Vec<String>) {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let out = crate::testing::frame(&self.ctx, raw, |ui| {
                self.words = label(ui, "one two three").rect;
                menu(&self.state, ui, &mut actions);
            });
            let copied = out
                .platform_output
                .commands
                .into_iter()
                .filter_map(|command| match command {
                    egui::OutputCommand::CopyText(text) => Some(text),
                    _ => None,
                })
                .collect();
            (actions, copied)
        }

        fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool) -> (Vec<Action>, Vec<String>) {
            self.frame(vec![Event::PointerMoved(pos), Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }])
        }

        fn copies(&mut self) -> Option<String> {
            let at = self.words.center();
            self.button(at, PointerButton::Secondary, true);
            self.button(at, PointerButton::Secondary, false);
            self.frame(vec![]);
            // The first row of the menu starts under the pointer.
            let row = at + vec2(16.0, 14.0);
            self.button(row, PointerButton::Primary, true);
            self.button(row, PointerButton::Primary, false).0.into_iter().find_map(|action| match action {
                Action::CopyText(text) => Some(text),
                _ => None,
            })
        }
    }

    fn page() -> Page {
        let mut state = AppState::default();
        // Read by a worker otherwise.
        state.menus.widget = vec![crate::user::menus::Entry::Item {
            caption: "Copy".into(),
            command: crate::keymap::command::Command::Copy,
        }];
        let mut page = Page { ctx: Context::default(), state, words: egui::Rect::NOTHING };
        page.frame(vec![]);
        page.frame(vec![]);
        page
    }

    #[test]
    fn a_right_click_offers_to_copy_all_of_it() {
        assert_eq!(page().copies().as_deref(), Some("one two three"));
    }

    #[test]
    fn what_was_dragged_over_is_what_is_copied() {
        let mut page = page();
        let (left, right) = (page.words.left_center(), page.words.right_center());
        page.button(left + vec2(1.0, 0.0), PointerButton::Primary, true);
        let to = left.lerp(right, 0.5);
        page.frame(vec![Event::PointerMoved(to)]);
        page.button(to, PointerButton::Primary, false);
        let (_, copied) = page.frame(vec![Event::Copy]);
        let part = copied.first().cloned().expect("something was selected");
        assert!(!part.is_empty() && part.len() < "one two three".len() && "one two three".starts_with(&part), "{part:?}");
        // The right button leaves the selection for the menu to take.
        assert_eq!(page.copies(), Some(part));
        // And the click on the menu was a press elsewhere, which ends it.
        assert!(page.frame(vec![Event::Copy]).1.is_empty());
    }
}
