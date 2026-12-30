//! The words the interface shows, which can be selected and copied wherever
//! they are: part of them by dragging, all of them by right-clicking.
//!
//! egui's own label selection is not used because any press drops it, the
//! right one included, so there would be nothing left for a menu to copy.

use std::sync::Arc;

use egui::text::{CCursor, CCursorRange};
use egui::text_selection::{TextCursorState, visuals::paint_text_selection};
use egui::{Color32, Context, Galley, Id, PointerButton, Pos2, Response, Sense, Ui};

use crate::keymap::command::{Field, Target};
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
    target: Target,
    /// What was selected in the box it is about.
    range: Option<CCursorRange>,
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
    open(ctx, which, at, Target::Text(text), None);
}

fn open(ctx: &Context, which: MenuId, at: Pos2, target: Target, range: Option<CCursorRange>) {
    // One of its own each time: one that only moved is closed by the click that moved it.
    let menu = Id::unique(("words-menu", ctx.viewport_id(), ctx.cumulative_pass_nr()));
    egui::Popup::open_id(ctx, menu);
    let key = asked_key(ctx);
    ctx.data_mut(|d| d.insert_temp(key, Asked { menu, which, at, target, range }));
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
    let before = actions.len();
    super::context_menu::show(state, popup, asked.which, || asked.target.clone(), actions);
    // What was chosen is done to the box as it was when it was asked about.
    let is_chosen = actions[before..].iter().any(|action| !matches!(action, Action::MenuOpened { .. }));
    if let Target::Field(field) = &asked.target
        && is_chosen
    {
        ctx.memory_mut(|mem| mem.request_focus(field.id));
        select_in(ctx, field.id, asked.range);
    }
}

/// Select this much of a box.
fn select_in(ctx: &Context, id: Id, range: Option<CCursorRange>) {
    let mut held = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    held.cursor.set_char_range(range);
    held.store(ctx, id);
}

fn all() -> CCursorRange {
    CCursorRange::two(CCursor::new(0), CCursor::new(usize::MAX))
}

/// Select all of a box, as long as it turns out to be.
pub fn select_all_in(ctx: &Context, id: Id) {
    select_in(ctx, id, Some(all()));
}

/// The menu of a box that was just drawn, holding `text`, which a number does
/// not say. A right click in what is selected leaves it selected.
pub fn field(ui: &Ui, response: &Response, text: &str) {
    let ctx = ui.ctx();
    let id = response.id;
    // egui takes the keyboard from it for a click on its own menu, or for Escape.
    if response.lost_focus() && menu_of(ctx, id).is_some_and(|menu| is_over(ctx, menu) || ctx.input(|i| i.key_pressed(egui::Key::Escape))) {
        ctx.memory_mut(|mem| mem.request_focus(id));
    }
    let (was_key, held_key) = (id.with("selected before"), id.with("held by a right click"));
    let range = || egui::TextEdit::load_state(ctx, id).and_then(|state| state.cursor.char_range());
    let had = ctx.data(|d| d.get_temp::<CCursorRange>(was_key));
    let (pressed, down) = ctx.input(|i| (i.pointer.secondary_pressed(), i.pointer.secondary_down()));

    if pressed && response.hovered() && response.has_focus()
        && let Some(now) = range()
    {
        let kept = had.filter(|had| !had.is_empty() && had.contains(CCursorRange::one(now.primary)));
        if kept.is_some() {
            ctx.request_discard("a right click left the selection alone");
        }
        ctx.data_mut(|d| d.insert_temp(held_key, kept.unwrap_or(now)));
    }
    // egui drags a selection with any button.
    let held = ctx.data(|d| d.get_temp::<CCursorRange>(held_key));
    if held.is_some() {
        select_in(ctx, id, held);
        if !down {
            ctx.data_mut(|d| d.remove::<CCursorRange>(held_key));
        }
    }

    if response.secondary_clicked()
        && let Some(at) = ctx.input(|i| i.pointer.interact_pos())
    {
        let selected = held.map(|held| held.slice_str(text)).filter(|selected| !selected.is_empty());
        // A number that was not being typed is, from here on, with all of it selected.
        let range = held.unwrap_or_else(all);
        let has_selection = !range.is_empty();
        let words = selected.unwrap_or(text).to_owned();
        ctx.memory_mut(|mem| mem.request_focus(id));
        open(ctx, MenuId::Field, at, Target::Field(Field { id, has_selection, words }), Some(range));
        select_in(ctx, id, Some(range));
    }
    match range().filter(|_| response.has_focus()) {
        Some(range) => {
            ctx.data_mut(|d| d.insert_temp(was_key, range));
        }
        None => ctx.data_mut(|d| d.remove::<CCursorRange>(was_key)),
    }
}

/// The menu that is up, if it is about this box.
fn menu_of(ctx: &Context, id: Id) -> Option<Id> {
    let asked = ctx.data(|d| d.get_temp::<Asked>(asked_key(ctx)))?;
    let is_about_it = matches!(&asked.target, Target::Field(field) if field.id == id);
    (is_about_it && egui::Popup::is_id_open(ctx, asked.menu)).then_some(asked.menu)
}

fn is_over(ctx: &Context, menu: Id) -> bool {
    ctx.pointer_latest_pos().and_then(|at| ctx.layer_id_at(at)).is_some_and(|layer| layer.id == menu)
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

    /// A box as the settings page has them, and what is done with its menu.
    struct Boxed {
        ctx: Context,
        state: AppState,
        text: String,
        number: f64,
        at: [egui::Rect; 2],
        clock: f64,
    }

    impl Boxed {
        fn new(text: &str) -> Self {
            let mut state = AppState::default();
            state.menus.field = crate::user::menus::parse(MenuId::Field.default_json(), "test", &mut Vec::new()).unwrap();
            let mut boxed = Boxed { ctx: Context::default(), state, text: text.into(), number: 42.0, at: [egui::Rect::NOTHING; 2], clock: 0.0 };
            boxed.frame(vec![]);
            boxed.frame(vec![]);
            boxed
        }

        fn id() -> Id {
            Id::unique("box")
        }

        fn frame(&mut self, events: Vec<Event>) -> (Vec<Action>, Vec<(String, Pos2)>, Vec<String>) {
            self.clock += 0.2;
            let raw = egui::RawInput {
                time: Some(self.clock),
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(600.0, 500.0))),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let out = crate::testing::frame(&self.ctx, raw, |ui| {
                let edit = egui::TextEdit::singleline(&mut self.text).id(Self::id()).desired_width(300.0);
                self.at[0] = crate::ui::caret::text_edit(&self.state, ui, edit).rect;
                self.at[1] = crate::ui::caret::ringed(ui, |ui| ui.add(egui::DragValue::new(&mut self.number))).rect;
                menu(&self.state, ui, &mut actions);
            });
            let said = out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos + text.galley.size() * 0.5)),
                _ => None,
            });
            let copied = out.platform_output.commands.iter().filter_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            });
            (actions, said.collect(), copied.collect())
        }

        fn click(&mut self, pos: Pos2, button: PointerButton) -> Vec<Action> {
            let mut actions = Vec::new();
            for pressed in [true, false] {
                actions.extend(self.frame(vec![Event::PointerMoved(pos), Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }]).0);
            }
            actions
        }

        fn rows(&mut self) -> Vec<(String, Pos2)> {
            self.frame(vec![]);
            self.frame(vec![]).1
        }

        fn choose(&mut self, row: &str) -> Vec<Action> {
            let rows = self.rows();
            let at = rows.iter().find(|(text, _)| text == row).unwrap_or_else(|| panic!("no {row} in {rows:?}")).1;
            self.click(at, PointerButton::Primary)
        }

        fn select(&mut self, from: usize, to: usize) {
            self.ctx.memory_mut(|mem| mem.request_focus(Self::id()));
            select_in(&self.ctx, Self::id(), Some(CCursorRange::two(CCursor::new(from), CCursor::new(to))));
            self.frame(vec![]);
        }

        fn selected(&self) -> (usize, usize) {
            let range = egui::TextEdit::load_state(&self.ctx, Self::id()).unwrap().cursor.char_range().unwrap().as_sorted_char_range();
            (range.start.0, range.end.0)
        }

        fn has_keyboard(&self) -> bool {
            self.ctx.memory(|mem| mem.has_focus(Self::id()))
        }
    }

    fn asks(actions: &[Action], op: crate::state::action::ClipOp) -> bool {
        actions.iter().any(|action| matches!(action, Action::Clipboard(asked) if *asked == op))
    }

    #[test]
    fn a_box_has_a_menu_about_what_is_selected_in_it() {
        use crate::state::action::ClipOp;
        let mut boxed = Boxed::new("one two three");
        boxed.select(0, 7);
        let inside = boxed.at[0].left_center() + vec2(12.0, 0.0);
        boxed.click(inside, PointerButton::Secondary);
        assert_eq!(boxed.selected(), (0, 7), "it is still selected");
        let rows = boxed.rows();
        for row in ["Cut", "Copy", "Paste", "Select All", "Search the Web"] {
            assert!(rows.iter().any(|(text, _)| text == row), "no {row} in {rows:?}");
        }
        let chosen = boxed.choose("Cut");
        assert!(asks(&chosen, ClipOp::Cut));
        assert!(boxed.has_keyboard());
        // What comes of asking is the event the key brings.
        assert_eq!(boxed.frame(vec![Event::Cut]).2, ["one two"]);
        assert_eq!(boxed.text, " three");

        boxed.click(inside, PointerButton::Secondary);
        assert!(asks(&boxed.choose("Paste"), ClipOp::Paste));
        boxed.select(0, 0);
        boxed.frame(vec![Event::Paste("four".into())]);
        assert_eq!(boxed.text, "four three");

        boxed.click(inside, PointerButton::Secondary);
        let chosen = boxed.choose("Select All");
        assert!(chosen.iter().any(|action| matches!(action, Action::SelectField(id) if *id == Boxed::id())));
        select_all_in(&boxed.ctx, Boxed::id());
        assert_eq!(boxed.frame(vec![Event::Copy]).2, ["four three"]);
    }

    #[test]
    fn with_nothing_selected_there_is_nothing_to_cut_and_all_of_it_to_look_up() {
        use crate::state::action::ClipOp;
        let mut boxed = Boxed::new("one two");
        boxed.select(0, 3);
        // Past what is selected: the caret goes there, as with any click.
        let past = boxed.at[0].right_center() - vec2(5.0, 0.0);
        boxed.click(past, PointerButton::Secondary);
        assert_eq!(boxed.selected(), (7, 7));
        assert!(!asks(&boxed.choose("Cut"), ClipOp::Cut));

        let mut boxed = Boxed::new("one two");
        boxed.click(past, PointerButton::Secondary);
        let chosen = boxed.choose("Search the Web");
        let url = chosen.iter().find_map(|action| match action {
            Action::OsOpenUrl(url) => Some(url.clone()),
            _ => None,
        });
        assert_eq!(url, Some(boxed.state.web_search_url("one two")));
    }

    /// A click past the menu is a click past the box; Escape is only about the menu.
    #[test]
    fn putting_the_menu_away_by_key_leaves_the_keyboard_in_the_box() {
        let mut boxed = Boxed::new("one two");
        let at = boxed.at[0].left_center() + vec2(12.0, 0.0);
        boxed.click(at, PointerButton::Secondary);
        assert!(boxed.rows().iter().any(|(text, _)| text == "Paste"));
        let key = |pressed| Event::Key { key: egui::Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        boxed.frame(vec![key(true)]);
        boxed.frame(vec![key(false)]);
        assert!(!boxed.rows().iter().any(|(text, _)| text == "Paste") && boxed.has_keyboard());

        boxed.click(at, PointerButton::Secondary);
        boxed.rows();
        boxed.click(Pos2::new(590.0, 490.0), PointerButton::Primary);
        assert!(!boxed.rows().iter().any(|(text, _)| text == "Paste") && !boxed.has_keyboard());
    }

    /// A number is typed into from the menu on, all of it selected.
    #[test]
    fn a_number_has_the_menu_too() {
        use crate::state::action::ClipOp;
        let mut boxed = Boxed::new("");
        let at = boxed.at[1].center();
        boxed.click(at, PointerButton::Secondary);
        assert!(asks(&boxed.choose("Paste"), ClipOp::Paste));
        boxed.frame(vec![Event::Paste("7".into())]);
        boxed.click(Pos2::new(590.0, 490.0), PointerButton::Primary);
        assert_eq!(boxed.number, 7.0);
    }
}
