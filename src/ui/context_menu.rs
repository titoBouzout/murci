//! Rendering for the data-defined context menus.
//!
//! Recursive over [`Entry`], like every other part of the render pass: reads
//! state, returns intents, mutates nothing. Entries whose command means
//! nothing here are left out, not greyed: "Unpromote" on a folder that
//! is not a root is not a thing you might be able to do here in a moment, it is
//! a thing this row will never offer, and a row of dead words is a menu that is
//! longer than what it can do. One that only has nothing to do *now*, like an
//! undo before anything was done, is greyed where it always is
//! (`AppState::offers`). The separators that then divided nothing come
//! out with them, and a submenu with nothing left in it goes too — otherwise
//! hiding an entry leaves the gap it used to sit in.
//!
//! A menu is exactly as wide as its widest caption. Nothing here sets a
//! minimum: a floor wider than the words is blank space to the right of every
//! entry, and a menu is a list of names, not a panel. Nothing here sets a
//! maximum either — the rows come from [`super::menu`], which is where "a
//! caption is never broken across lines" lives.

use crate::keymap::command::Target;
use crate::state::action::Action;
use crate::state::menu::{MenuAbout, Offer};
use crate::state::AppState;
use crate::user::menus::{Entry, MenuId};

/// What opens a menu besides a right click, and where.
pub enum Asked {
    /// The keyboard goes into it.
    ByKey(egui::Pos2),
    ByPointer(egui::Pos2),
}

/// Attach a menu to a response. Right-click opens it; the actions it produces
/// come back through the same channel every other widget uses.
///
/// A menu is what the JSON file says and nothing else. Answers that could only
/// be known at the pointer — the three things a spell checker suggests for
/// *this* word — are not squeezed in at the top: they are a box of their own
/// (`ui::report`), because a menu row is a caption and a complaint about a
/// sentence is a sentence.
pub fn attach(
    state: &AppState,
    response: &egui::Response,
    id: MenuId,
    // Asked for only while the menu is up: this is called for every row there is.
    target: impl FnOnce() -> Target,
    // What opens it on this frame, when something did.
    asked: Option<Asked>,
    actions: &mut Vec<Action>,
) {
    let popup_id = moved_id(response);
    let ctx = &response.ctx;
    let mut popup = egui::Popup::context_menu(response).id(popup_id);
    // The pointer has no say in where such a menu stands, until it opens one.
    let stands = popup_id.with("stands");
    if let Some(asked) = asked {
        let at = match asked {
            Asked::ByKey(at) => {
                set_step(ctx);
                at
            }
            Asked::ByPointer(at) => at,
        };
        ctx.data_mut(|d| d.insert_temp(stands, at));
        popup = popup.open_memory(Some(egui::SetOpenCommand::Bool(true)));
    } else if response.secondary_clicked() {
        ctx.data_mut(|d| d.remove::<egui::Pos2>(stands));
    }
    if let Some(at) = ctx.data(|d| d.get_temp::<egui::Pos2>(stands)) {
        popup = popup.at_position(at);
    }
    show(state, popup, id, target, actions);
}

/// What a key can find of the menu that is up, if one is.
#[derive(Clone, Copy, Default)]
struct Up {
    /// The last pass it was drawn in.
    pass: u64,
    /// The last pass one of its rows had the keyboard.
    held: u64,
    /// The keyboard goes to its first row.
    is_stepping_in: bool,
}

fn up(ctx: &egui::Context, change: impl FnOnce(&mut Up)) {
    let key = egui::Id::unique(("menu up", ctx.viewport_id()));
    ctx.data_mut(|d| change(d.get_temp_mut_or_default(key)));
}

fn set_step(ctx: &egui::Context) {
    up(ctx, |up| up.is_stepping_in = true);
}

/// Whether the keys struck now are for the menu that is up: the arrows walk it,
/// from wherever the keyboard was, and once in it Enter and Space choose.
pub fn takes_keys(ctx: &egui::Context) -> bool {
    use egui::Key;
    let now = ctx.cumulative_pass_nr();
    let mut menu = Up::default();
    up(ctx, |up| menu = *up);
    if menu.pass == 0 || menu.pass + 1 < now {
        return false;
    }
    let is_in = menu.held > 0 && menu.held + 1 >= now;
    let struck = |keys: &[Key]| {
        ctx.input(|i| i.modifiers.is_none() && keys.iter().any(|key| i.key_pressed(*key)))
    };
    if !is_in && struck(&[Key::ArrowDown, Key::ArrowUp]) {
        set_step(ctx);
    }
    struck(&[Key::ArrowDown, Key::ArrowUp, Key::ArrowLeft, Key::ArrowRight, Key::Escape])
        || (is_in && struck(&[Key::Enter, Key::Space]))
}

/// What is in one of the menus, in a popup the caller opened.
pub fn show(state: &AppState, popup: egui::Popup<'_>, id: MenuId, target: impl FnOnce() -> Target, actions: &mut Vec<Action>) {
    popup
        // At the pointer: its top-left corner exactly where the click landed,
        // which is where every menu on this desktop comes up and the only
        // position that needs no explaining.
        //
        // The alternatives are turned off, and that is the whole trick. Left
        // on, egui re-*corners* a menu that does not fit — flipping it above
        // the pointer, or to the left of it — and for a long menu opened
        // halfway down the window neither corner fits either, so what is left
        // is the window's edge cutting it short: the file you right-clicked
        // offers eight of its fourteen commands and a scrollbar for the rest.
        // With one alignment and no alternatives, `Area` simply slides the
        // menu back inside the window from where it was put, which moves it as
        // little as it takes to fit and leaves its corner at the pointer
        // whenever it does. Only a menu taller than the whole window has
        // nowhere to slide to, and there `menu::scrolled` still gives it a bar.
        // The status line's is the exception: it stands on the line, which is
        // the edge of the window, and covers none of what it is about.
        .align(match id {
            MenuId::Status => egui::RectAlign::TOP_START,
            _ => egui::RectAlign::BOTTOM_START,
        })
        .align_alternatives(&[])
        .show(|ui| {
            let target = &target();
            let ctx = ui.ctx().clone();
            let now = ctx.cumulative_pass_nr();
            let mut was = 0;
            up(&ctx, |up| was = std::mem::replace(&mut up.pass, now));
            // What was found out for the last one is nothing to go by.
            let about = state.menu.as_ref().filter(|about| was + 1 >= now && about.target == *target);
            if about.is_none() {
                actions.push(Action::MenuOpened { target: target.clone(), is_about_git: is_about_git(state.menus.get(id)) });
            }
            super::menu::scrolled(state, ui, |ui| {
                let list = resolve(state, state.menus.get(id), target, about);
                entries(state, ui, list, actions);
            });
        });
}

/// What a row says of the keyboard, and takes from it.
fn row_keys(row: &egui::Response) {
    let ctx = &row.ctx;
    let now = ctx.cumulative_pass_nr();
    let has_it = row.has_focus();
    let mut takes = false;
    up(ctx, |up| {
        takes = std::mem::take(&mut up.is_stepping_in);
        if takes || has_it {
            up.held = now;
        }
    });
    if takes {
        row.request_focus();
    }
}

/// The id this widget's menu is shown under — a *different* one each time the
/// menu is opened somewhere else on the same widget.
///
/// A right-click while this widget's menu is already up means "that menu, but
/// here": the second click moves it to the new pointer position. egui does move
/// it, and then closes it again on the same frame. Its guard against a menu
/// being shut by the very click that opened it is `was_open_last_frame` —
/// whether the popup's `Area` had a response last frame — and a menu that is
/// *moving* did: it is the same id it was a frame ago, so the click that
/// reopened it is counted as a click on an already-open menu and
/// `CloseOnClick` shuts it. The menu appears at the new position for one frame
/// and vanishes.
///
/// So a menu that moves is a new popup: one number further on, which was not on
/// screen last frame and is therefore not closed by the click that opened it.
/// The one it replaces is simply no longer shown — egui keeps at most one popup
/// open, and opening this one closed that one.
///
/// The number lives in egui's per-frame memory beside the widget's own id, and
/// only advances while the menu is actually open, so a widget right-clicked
/// twice in a row with nothing in between keeps one id and one lot of state.
fn moved_id(response: &egui::Response) -> egui::Id {
    let base = egui::Popup::default_response_id(response);
    let counter = base.with("generation");
    let ctx = &response.ctx;
    let mut generation = ctx.data(|d| d.get_temp::<u64>(counter)).unwrap_or(0);
    if response.secondary_clicked() && egui::Popup::is_id_open(ctx, base.with(generation)) {
        generation = generation.wrapping_add(1);
        ctx.data_mut(|d| d.insert_temp(counter, generation));
    }
    base.with(generation)
}

/// One entry of a menu as it will actually be drawn: the ones that resolve to
/// nothing are already gone, and the command has already been resolved, so the
/// render pass asks each question exactly once.
enum Shown<'a> {
    Separator,
    Item {
        caption: std::borrow::Cow<'a, str>,
        action: Box<Action>,
        is_enabled: bool,
        /// The key that runs the same command, said when the pointer rests on the row.
        chord: Option<crate::keymap::Shortcut>,
        /// A switch, and which way it is set — a tick in front of the caption.
        checked: Option<bool>,
    },
    Submenu {
        caption: &'a str,
        children: Vec<Shown<'a>>,
    },
}

fn is_about_git(list: &[Entry]) -> bool {
    list.iter().any(|entry| match entry {
        Entry::Separator => false,
        Entry::Item { command, .. } => matches!(command, crate::keymap::Command::Git(_)),
        Entry::Submenu { children, .. } => is_about_git(children),
    })
}

/// What a menu comes to for this target. Costs one pass over the entries the
/// menu was defined with — a menu is a handful of lines in a JSON file, and
/// this runs only while one is open.
fn resolve<'a>(state: &AppState, list: &'a [Entry], target: &Target, about: Option<&MenuAbout>) -> Vec<Shown<'a>> {
    let mut out: Vec<Shown<'a>> = Vec::with_capacity(list.len());
    for entry in list {
        let shown = match entry {
            Entry::Separator => Shown::Separator,
            Entry::Item { caption, command } => match command.to_action_for(state, target).map(|action| (state.offers(&action, about), action)) {
                Some((offer @ (Offer::Yes | Offer::NotNow), action)) => Shown::Item {
                    // The words the file gave, unless the file asked the
                    // command for them: `{action}` is a row that says what it
                    // is about to do — "Uncomment Lines" on lines that are
                    // commented. A command with no answer for this target
                    // falls back to the name the palette lists it under, and a
                    // command the palette does not list either leaves the
                    // token on screen, which says the file asked for something
                    // that cannot be answered rather than showing a blank row.
                    caption: match caption.as_str() {
                        crate::user::menus::ACTION => std::borrow::Cow::Owned(
                            command
                                .caption_for(state, target)
                                .or_else(|| command.caption())
                                .unwrap_or_else(|| caption.clone()),
                        ),
                        words => std::borrow::Cow::Borrowed(words),
                    },
                    action: Box::new(action),
                    is_enabled: offer == Offer::Yes,
                    chord: state.keymaps.chord_for(command, target),
                    checked: command.checked(state, target),
                },
                // Nothing to act on: not a greyed line, no line.
                Some((Offer::Never, _)) | None => continue,
            },
            Entry::Submenu { caption, children } => {
                let children = resolve(state, children, target, about);
                if children.is_empty() {
                    continue;
                }
                Shown::Submenu { caption, children }
            }
        };
        // A separator divides two things. One that now has nothing above it,
        // or nothing but another separator, divides nothing.
        if matches!(shown, Shown::Separator)
            && matches!(out.last(), None | Some(Shown::Separator))
        {
            continue;
        }
        out.push(shown);
    }
    // And one left at the end divides the menu from the air below it.
    while matches!(out.last(), Some(Shown::Separator)) {
        out.pop();
    }
    out
}

fn entries(
    state: &AppState,
    ui: &mut egui::Ui,
    list: Vec<Shown<'_>>,
    actions: &mut Vec<Action>,
) {
    for entry in list {
        match entry {
            Shown::Separator => {
                ui.separator();
            }
            Shown::Submenu { caption, children } => {
                let row = super::menu::submenu(state, ui, caption, |ui| {
                    entries(state, ui, children, actions)
                });
                row_keys(&row);
            }
            Shown::Item {
                caption,
                action,
                is_enabled,
                chord,
                checked,
            } => {
                if state.menu_wants_git(&action) {
                    actions.push(Action::MenuAsksGit);
                }
                // A switch says which way it is set where its name is, not by
                // making you remember.
                let mark = super::menu::Mark::check(checked);
                let row = super::menu::item_if(state, ui, is_enabled, mark, &caption, chord);
                if is_enabled {
                    row_keys(&row);
                }
                if row.clicked() {
                    ui.close();
                    actions.push(*action);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user::menus::parse;

    fn shape(list: &[Shown<'_>]) -> Vec<&'static str> {
        list.iter()
            .map(|entry| match entry {
                Shown::Separator => "-",
                Shown::Item { .. } => "item",
                Shown::Submenu { .. } => "submenu",
            })
            .collect()
    }

    /// The entries that cannot act here are gone, and so is every separator
    /// that was only dividing them: no leading rule, no double rule, no rule
    /// left hanging at the bottom.
    #[test]
    fn hiding_an_entry_takes_the_separator_it_left_behind() {
        let state = AppState::default();
        let mut errors = Vec::new();
        // `unpromote` needs a path and there is no target, so it resolves to
        // nothing; `new_file` and `quit` always resolve.
        let entries = parse(
            r#"[
                { "caption": "-" },
                { "caption": "Unpromote", "command": "unpromote" },
                { "caption": "-" },
                { "caption": "New", "command": "new_file" },
                { "caption": "-" },
                { "caption": "-" },
                { "caption": "Quit", "command": "quit" },
                { "caption": "-" },
                { "caption": "Unpromote", "command": "unpromote" },
                { "caption": "-" }
            ]"#,
            "test",
            &mut errors,
        ).expect("a whole menu");
        assert!(errors.is_empty(), "{errors:?}");
        let shown = resolve(&state, &entries, &Target::None, state.menu.as_ref());
        assert_eq!(shape(&shown), vec!["item", "-", "item"]);
    }

    /// Frames of a whole window over some text, with what each gives the
    /// desktop.
    struct Screen {
        state: AppState,
        w: crate::workers::Workers,
        ctx: egui::Context,
    }

    impl Screen {
        fn over(text: &str) -> Self {
            let (w, _rx) = crate::workers::Workers::new();
            let mut state = AppState::default();
            state.apply(Action::NewFile, &w);
            let mut shown = Screen { state, w, ctx: egui::Context::default() };
            let doc = shown.state.views[&shown.tab()].doc;
            shown.state.docs[doc].text = ropey::Rope::from_str(text);
            shown.frames(3);
            shown
        }

        fn tab(&self) -> crate::state::tab::TabId {
            self.state.active_tab_id().unwrap()
        }

        fn frame(&mut self, modifiers: egui::Modifiers, mut events: Vec<egui::Event>) -> egui::PlatformOutput {
            events.insert(0, egui::Event::ModifiersChanged(modifiers));
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 900.0))),
                focused: true,
                events,
                ..Default::default()
            };
            self.state.sync_tree_rows();
            let mut actions = Vec::new();
            let out = crate::testing::frame(&self.ctx, raw, |ui| actions = crate::ui::render(&self.state, ui));
            for action in actions {
                self.state.apply(action, &self.w);
            }
            out.platform_output
        }

        fn frames(&mut self, count: usize) {
            for _ in 0..count {
                self.frame(egui::Modifiers::NONE, Vec::new());
            }
        }

        fn strike(&mut self, key: egui::Key) {
            let event = |pressed| egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(egui::Modifiers::NONE, vec![event(true)]);
            self.frame(egui::Modifiers::NONE, vec![event(false)]);
            self.frames(3);
        }

        fn text(&self) -> String {
            self.state.doc_of(self.tab()).unwrap().text.to_string()
        }

        fn is_menu_up(&self) -> bool {
            egui::Popup::is_any_open(&self.ctx)
        }
    }

    /// The key opens the menu at the caret, the arrows walk it and Enter
    /// chooses, and none of them reaches the text. Escape puts it away.
    #[test]
    fn a_key_opens_the_menu_and_the_keyboard_works_it() {
        let mut shown = Screen::over("one\ntwo\nthree\n");
        let menu = r#"[
            { "caption": "New", "command": "new_file" },
            { "caption": "All", "command": "select_all" }
        ]"#;
        shown.state.menus.editor = parse(menu, "test", &mut Vec::new()).unwrap();
        let tab = shown.tab();
        shown.state.apply(Action::PlaceCursor { tab, pos: 5, extend: false }, &shown.w);
        shown.strike(egui::Key::Menu);
        assert!(shown.is_menu_up() && !shown.state.win().is_menu_due);
        shown.strike(egui::Key::Escape);
        assert!(!shown.is_menu_up());
        shown.strike(egui::Key::ArrowRight);
        assert_eq!(shown.state.views[&tab].cursor(), 6, "the keyboard is back in the text");

        shown.strike(egui::Key::Menu);
        shown.strike(egui::Key::ArrowDown);
        assert_eq!(shown.state.views[&tab].cursor(), 6, "the arrow was the menu's");
        shown.strike(egui::Key::Enter);
        assert!(!shown.is_menu_up());
        assert_eq!(shown.text(), "one\ntwo\nthree\n");
        assert_eq!(shown.state.views[&tab].primary().range(), (0, 14));
        assert_eq!(shown.state.win().tabs.len(), 1);
    }

    /// In the tree it is the menu of the row the keyboard is on, and what is
    /// chosen is done to that row.
    #[test]
    fn a_key_opens_the_menu_of_a_row_in_the_tree() {
        let root = crate::testing::temp_path("menu-key");
        std::fs::create_dir_all(root.join("orchard")).unwrap();
        let root = crate::disk::real(&root).unwrap();
        let (w, rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::OpenFolder(root.clone()), &w);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while state.tree_cache.listing(&root).is_none() {
            assert!(std::time::Instant::now() < end, "the folder was never listed");
            if let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                state.apply(action, &w);
            }
        }
        let mut shown = Screen { state, w, ctx: egui::Context::default() };
        let menu = r#"[{ "caption": "Delete", "command": "delete" }]"#;
        shown.state.menus.tree = parse(menu, "test", &mut Vec::new()).unwrap();
        shown.state.apply(Action::FocusPane(crate::state::window::Pane::Sidebar), &shown.w);
        shown.frames(3);
        shown.strike(egui::Key::ArrowDown);
        shown.strike(egui::Key::ArrowDown);
        let row = shown.state.tree().cursor().unwrap().path.clone();
        assert_eq!(row, root.join("orchard"));
        shown.strike(egui::Key::Menu);
        assert!(shown.is_menu_up());
        shown.strike(egui::Key::Enter);
        assert!(!shown.is_menu_up());
        assert!(shown.state.win().dialog.is_some(), "nothing was asked about the row");
        assert!(row.is_dir());
    }

    /// A middle click pastes what the desktop brought where it lands, and what
    /// is selected here is handed over once, when the selecting is done.
    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    fn a_middle_click_pastes_and_a_selection_is_offered() {
        let mut shown = Screen::over("one two\n");
        let tab = shown.tab();
        let caret = shown.frame(egui::Modifiers::NONE, Vec::new()).ime.unwrap().cursor_rect;
        let pos = caret.left_center() + egui::vec2(1.0, 0.0);
        shown.state.apply(Action::PlaceCursor { tab, pos: 7, extend: false }, &shown.w);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Middle,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let brought = egui::Event::MiddleClickPaste { pos, text: "zero\n".into() };
        shown.frame(egui::Modifiers::NONE, vec![egui::Event::PointerMoved(pos), button(true), brought]);
        shown.frame(egui::Modifiers::NONE, vec![button(false)]);
        assert_eq!(shown.text(), "zero\none two\n");
        // A press that brought nothing pastes nothing, not the last one again.
        shown.frame(egui::Modifiers::NONE, vec![button(true)]);
        shown.frame(egui::Modifiers::NONE, vec![button(false)]);
        assert_eq!(shown.text(), "zero\none two\n");

        let offered = |out: egui::PlatformOutput| -> Vec<String> {
            let told = out.commands.into_iter().filter_map(|command| match command {
                egui::OutputCommand::TextSelectionSettled(text) => Some(text),
                _ => None,
            });
            told.collect()
        };
        shown.state.apply(Action::PlaceCursor { tab, pos: 0, extend: false }, &shown.w);
        shown.state.apply(Action::PlaceCursor { tab, pos: 4, extend: true }, &shown.w);
        assert!(offered(shown.frame(egui::Modifiers::SHIFT, Vec::new())).is_empty(), "still selecting");
        assert_eq!(offered(shown.frame(egui::Modifiers::NONE, Vec::new())), ["zero"]);
        assert!(offered(shown.frame(egui::Modifiers::CTRL, Vec::new())).is_empty());
        assert!(offered(shown.frame(egui::Modifiers::NONE, Vec::new())).is_empty(), "another program may have selected since");
    }

    /// What is selected goes where it is dragged, a copy of it with the key for
    /// one, and only when asked for; the other carets stay.
    #[test]
    fn a_selection_is_dragged_and_text_is_dropped() {
        let ctrl = if cfg!(target_os = "macos") { egui::Modifiers::ALT } else { egui::Modifiers::CTRL };
        let start = |drag_text: bool| {
            let mut shown = Screen::over("one two three\n");
            shown.state.apply(Action::SetSetting { group: crate::state::settings_page::Group::Settings, name: "drag_text".into(), value: drag_text.into() }, &shown.w);
            shown
        };
        let place = |shown: &mut Screen, pos: usize| {
            let tab = shown.tab();
            shown.state.apply(Action::PlaceCursor { tab, pos, extend: false }, &shown.w);
            shown.frame(egui::Modifiers::NONE, Vec::new());
            shown.frame(egui::Modifiers::NONE, Vec::new()).ime.unwrap().cursor_rect.left_center()
        };
        let drag = |shown: &mut Screen, (from, to): (egui::Pos2, egui::Pos2), modifiers: egui::Modifiers| {
            let button = |pos, pressed, modifiers| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers };
            shown.frame(egui::Modifiers::NONE, vec![egui::Event::PointerMoved(from)]);
            shown.frame(egui::Modifiers::NONE, vec![button(from, true, egui::Modifiers::NONE)]);
            shown.frame(modifiers, vec![egui::Event::PointerMoved(from.lerp(to, 0.5))]);
            shown.frame(modifiers, vec![egui::Event::PointerMoved(to)]);
            let pointer = shown.frame(modifiers, Vec::new()).cursor_icon;
            shown.frame(modifiers, vec![button(to, false, modifiers)]);
            shown.frame(egui::Modifiers::NONE, Vec::new());
            pointer
        };
        let select = |shown: &mut Screen| {
            let tab = shown.tab();
            shown.state.apply(Action::SelectWord { tab, pos: Some(9), add: false }, &shown.w);
            shown.state.apply(Action::SelectWord { tab, pos: Some(1), add: true }, &shown.w);
            shown.frame(egui::Modifiers::NONE, Vec::new());
        };
        for (is_on, modifiers, said, carets) in [
            (true, egui::Modifiers::NONE, " twoone three\n", vec![(4, 7), (8, 13)]),
            (true, ctrl, "one twoone three\n", vec![(7, 10), (11, 16)]),
        ] {
            let mut shown = start(is_on);
            let (from, to) = (place(&mut shown, 1) + egui::vec2(2.0, 0.0), place(&mut shown, 7));
            select(&mut shown);
            let meant = if modifiers.is_none() { egui::CursorIcon::Default } else { egui::CursorIcon::Copy };
            assert_eq!(drag(&mut shown, (from, to), modifiers), meant);
            assert_eq!(shown.text(), said);
            let tab = shown.tab();
            let left: Vec<_> = shown.state.view(tab).unwrap().carets().iter().map(|caret| caret.range()).collect();
            assert_eq!(left, carets);
            shown.state.apply(Action::Undo { tab }, &shown.w);
            assert_eq!(shown.text(), "one two three\n");
        }

        // Into itself it goes nowhere, a click is a click, and off, a drag selects.
        let mut shown = start(true);
        let (from, to) = (place(&mut shown, 0) + egui::vec2(2.0, 0.0), place(&mut shown, 2));
        select(&mut shown);
        drag(&mut shown, (from, to), egui::Modifiers::NONE);
        assert_eq!(shown.text(), "one two three\n");
        drag(&mut shown, (to, to), egui::Modifiers::NONE);
        let tab = shown.tab();
        assert_eq!(shown.state.view(tab).unwrap().carets().iter().map(|caret| caret.range()).collect::<Vec<_>>(), [(2, 2)]);
        let mut shown = start(false);
        let (from, to) = (place(&mut shown, 1), place(&mut shown, 7));
        select(&mut shown);
        assert_eq!(drag(&mut shown, (from, to), egui::Modifiers::NONE), egui::CursorIcon::Text);
        let tab = shown.tab();
        assert_eq!(shown.text(), "one two three\n");
        assert_eq!(shown.state.view(tab).unwrap().carets().iter().map(|caret| caret.range()).collect::<Vec<_>>(), [(1, 7)]);

        // From another program, where it was let go of.
        for (is_on, said) in [(true, "one new two three\n"), (false, "one two three\n")] {
            let mut shown = start(is_on);
            let pos = place(&mut shown, 4);
            shown.frame(egui::Modifiers::NONE, vec![egui::Event::PointerMoved(pos)]);
            shown.frame(egui::Modifiers::NONE, vec![egui::Event::PointerMoved(pos), egui::Event::MiddleClickPaste { pos, text: "new ".into() }]);
            shown.frame(egui::Modifiers::NONE, Vec::new());
            assert_eq!(shown.text(), said);
        }
    }

    /// A submenu whose every entry went is a name that opens onto nothing.
    #[test]
    fn a_submenu_left_empty_goes_with_its_entries() {
        let state = AppState::default();
        let mut errors = Vec::new();
        let entries = parse(
            r#"[
                { "caption": "New", "command": "new_file" },
                { "caption": "-" },
                { "caption": "Folder", "children": [
                    { "caption": "Unpromote", "command": "unpromote" }
                ]}
            ]"#,
            "test",
            &mut errors,
        ).expect("a whole menu");
        assert!(errors.is_empty(), "{errors:?}");
        let shown = resolve(&state, &entries, &Target::None, state.menu.as_ref());
        assert_eq!(shape(&shown), vec!["item"]);
    }

    /// No tools, nothing to run; no file, or none in it, no conflict to settle.
    #[test]
    fn rows_about_tools_and_conflicts_need_a_tool_and_a_file() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let view = state.active_tab_id().unwrap();
        let entries = parse(
            r#"[
                { "caption": "Run Tool…", "command": "run_tool" },
                { "caption": "Merge Conflict", "children": [{ "caption": "Take Mine", "command": "take_mine" }] }
            ]"#,
            "test",
            &mut Vec::new(),
        ).expect("a whole menu");
        let file = std::path::PathBuf::from("/p/a.rs");
        let (row, text) = (Target::Paths(vec![file.clone()]), Target::Char { view, pos: 0 });
        state.settings.tools.clear();
        assert!(resolve(&state, &entries[..1], &row, state.menu.as_ref()).is_empty());
        assert!(resolve(&state, &entries[1..], &text, state.menu.as_ref()).is_empty());

        state.settings.tools = vec![Default::default()];
        let doc = state.views[&view].doc;
        state.docs[doc].path = Some(file);
        assert!(resolve(&state, &entries[1..], &text, state.menu.as_ref()).is_empty(), "no conflict where the caret is");
        state.docs[doc].text = ropey::Rope::from_str("<<<<<<< a\n1\n=======\n2\n>>>>>>> b\n");
        state.apply(Action::MenuOpened { target: text.clone(), is_about_git: false }, &w);
        assert_eq!(shape(&resolve(&state, &entries[..1], &row, state.menu.as_ref())), vec!["item"]);
        assert_eq!(shape(&resolve(&state, &entries[1..], &text, state.menu.as_ref())), vec!["submenu"]);
    }

    /// A language with no block comment — Python, every shell — has no row for
    /// one: an entry that will never do anything here is left out, like every
    /// other one, and the separator it was sitting next to goes with it.
    #[test]
    fn a_language_with_no_block_comment_has_no_row_for_one() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        state.apply(crate::state::action::Action::NewFile, &w);
        let view = state.active_tab_id().unwrap();
        let doc = state.views[&view].doc;
        state.docs[doc].text = ropey::Rope::from_str("x = 1\n");
        state.docs[doc].syntax_rules = Some(std::sync::Arc::new(crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["# ".into()], ..Default::default() },
            ..Default::default()
        }));

        let mut errors = Vec::new();
        let entries = parse(
            r#"[
                { "caption": "{action}", "command": "toggle_comment" },
                { "caption": "{action}", "command": "toggle_block_comment" }
            ]"#,
            "test",
            &mut errors,
        ).expect("a whole menu");
        assert!(errors.is_empty(), "{errors:?}");
        let shown = resolve(&state, &entries, &Target::Char { view, pos: 0 }, state.menu.as_ref());
        assert_eq!(shape(&shown), vec!["item"], "the block row is still there");
        let Some(Shown::Item { caption, .. }) = shown.first() else {
            panic!("the line row went too");
        };
        assert_eq!(caption.as_ref(), "Comment Lines");
    }

    /// What the rows actually read: the words the file gave, unless the file
    /// wrote `{action}` and the command has something to say about what is
    /// under the caret.
    #[test]
    fn a_row_can_ask_the_command_what_it_is_about_to_do() {
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = AppState::default();
        state.apply(crate::state::action::Action::NewFile, &w);
        let view = state.active_tab_id().unwrap();
        let doc = state.views[&view].doc;
        state.docs[doc].text = ropey::Rope::from_str("// let x = 1;\n");
        state.docs[doc].syntax_rules = Some(std::sync::Arc::new(crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["// ".into()], block: Some(("/*".into(), "*/".into())), ..Default::default() },
            ..Default::default()
        }));

        let mut errors = Vec::new();
        let entries = parse(
            r#"[
                { "caption": "{action}", "command": "toggle_comment" },
                { "caption": "Toggle Comment", "command": "toggle_comment" },
                { "caption": "{action}", "command": "cut" }
            ]"#,
            "test",
            &mut errors,
        ).expect("a whole menu");
        assert!(errors.is_empty(), "{errors:?}");
        let target = Target::Char { view, pos: 0 };
        let captions: Vec<String> = resolve(&state, &entries, &target, state.menu.as_ref())
            .into_iter()
            .filter_map(|entry| match entry {
                Shown::Item { caption, .. } => Some(caption.into_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(
            captions,
            vec![
                // The command, asked.
                "Uncomment Lines".to_string(),
                // A caption the file wrote is the caption, for good: rename the
                // row and the name you gave it is what shows.
                "Toggle Comment".to_string(),
                // And a command with nothing to say about this target falls
                // back to the name the palette lists it under.
                "Cut".to_string(),
            ]
        );

        // The same row, over lines that are not commented.
        state.docs[doc].text = ropey::Rope::from_str("let x = 1;\n");
        let shown = resolve(&state, &entries[..1], &target, state.menu.as_ref());
        let Some(Shown::Item { caption, .. }) = shown.first() else {
            panic!("the row is gone");
        };
        assert_eq!(caption.as_ref(), "Comment Lines");
    }

    /// A row is its caption; the key that does the same is said on resting there.
    #[test]
    fn a_row_says_its_key_only_when_the_pointer_rests_on_it() {
        use egui::{Event, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
        let mut state = AppState::default();
        state.menus.tree = parse(r#"[{ "caption": "New", "command": "new_file" }]"#, "test", &mut Vec::new()).expect("a whole menu");
        let ctx = egui::Context::default();
        let chord = state.keymaps.chord_for(&crate::keymap::Command::NewFile, &Target::None).expect("a key").text(&ctx);
        let clock = std::cell::Cell::new(0.0);
        let frame = |events: Vec<Event>| -> Vec<(String, Rect)> {
            clock.set(clock.get() + 0.1);
            let raw = egui::RawInput {
                time: Some(clock.get()),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(700.0, 300.0))),
                events,
                ..Default::default()
            };
            let out = crate::testing::frame(&ctx, raw, |ui| {
                let page = ui.interact(ui.max_rect(), egui::Id::unique("page"), egui::Sense::click());
                attach(&state, &page, MenuId::Tree, || Target::None, None, &mut Vec::new());
            });
            out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_owned(), Rect::from_min_size(text.pos, text.galley.size()))),
                _ => None,
            }).collect()
        };
        let at = pos2(100.0, 100.0);
        frame(vec![]);
        for pressed in [true, false] {
            frame(vec![Event::PointerMoved(at), Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE }]);
        }
        frame(vec![]);
        let opened = frame(vec![]);
        let row = opened.iter().find(|(text, _)| text == "New").expect("the menu is not open").1;
        assert!(!opened.iter().any(|(text, _)| *text == chord), "{opened:?}");
        frame(vec![Event::PointerMoved(row.center())]);
        for _ in 0..20 {
            frame(vec![]);
        }
        let rested = frame(vec![]);
        let said = rested.iter().find(|(text, _)| *text == chord).expect("no key said").1;
        assert!(said.left() > row.right(), "over the menu: {rested:?}");
    }

    /// A menu and its submenu in a window too short for either: both stay inside
    /// it, and the wheel reaches the last row from where the click left the
    /// pointer, which is on the border.
    #[test]
    fn a_menu_taller_than_the_window_scrolls_from_where_it_was_opened() {
        use egui::{Event, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
        let row = |n: usize| format!(r#"{{ "caption": "Row {n}", "command": "new_file" }}"#);
        let rows = |from: usize| (from..from + 40).map(row).collect::<Vec<_>>().join(",");
        let json = format!(r#"[{{ "caption": "More", "children": [{}] }}, {}]"#, rows(100), rows(0));
        let mut state = AppState::default();
        state.menus.tree = parse(&json, "test", &mut Vec::new()).expect("a whole menu");
        for (scale, at) in [(1.0, pos2(100.0, 150.0)), (1.9, pos2(101.0 / 1.9, 299.0 / 1.9))] {
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(700.0, 300.0));
            let ctx = egui::Context::default();
            let clock = std::cell::Cell::new(0.0);
            let frame = |events: Vec<Event>| -> Vec<(String, Rect)> {
                clock.set(clock.get() + 0.1);
                let mut raw = egui::RawInput { time: Some(clock.get()), screen_rect: Some(screen), events, ..Default::default() };
                raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(scale);
                let out = crate::testing::frame(&ctx, raw, |ui| {
                    let page = ui.interact(ui.max_rect(), egui::Id::unique("page"), egui::Sense::click());
                    attach(&state, &page, MenuId::Tree, || Target::None, None, &mut Vec::new());
                });
                // What can be seen whole, by its words.
                out.shapes.iter().filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => {
                        let rect = Rect::from_min_size(text.pos, text.galley.size());
                        (shape.clip_rect.contains_rect(rect) && screen.contains_rect(rect)).then(|| (text.galley.text().to_owned(), rect))
                    }
                    _ => None,
                }).collect()
            };
            let find = |shown: &[(String, Rect)], word: &str| shown.iter().find(|(text, _)| text == word).map(|(_, rect)| *rect);
            let wheel = |by: f32| Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, by),
                source: egui::MouseWheelSource::Wheel,
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            };
            let settle = |events: Vec<Event>| {
                frame(events);
                for _ in 0..11 {
                    frame(vec![]);
                }
                frame(vec![])
            };
            frame(vec![]);
            for pressed in [true, false] {
                frame(vec![Event::PointerMoved(at), Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE }]);
            }
            let opened = settle(vec![]);
            let more = find(&opened, "More").expect("the menu is not open");
            assert!(find(&opened, "Row 39").is_none(), "it all fitted: {opened:?}");

            let down = settle(vec![wheel(-5000.0)]);
            assert!(find(&down, "Row 39").is_some(), "the wheel did not reach the end at {scale}: {down:?}");
            let up = settle(vec![wheel(5000.0)]);
            assert_eq!(find(&up, "More"), Some(more));

            // On the row whose submenu is open, which is a scroll area of its own.
            let inside = settle(vec![Event::PointerMoved(more.center())]);
            assert!(find(&inside, "Row 100").is_some(), "no submenu: {inside:?}");
            let down = settle(vec![wheel(-5000.0)]);
            assert!(find(&down, "Row 39").is_some(), "an open submenu kept the wheel at {scale}: {down:?}");
            settle(vec![wheel(5000.0)]);

            // The submenu, on its own border too.
            let inside = settle(vec![Event::PointerMoved(more.center())]);
            let first = find(&inside, "Row 100").unwrap_or_else(|| panic!("no submenu: {inside:?}"));
            settle(vec![Event::PointerMoved(first.center())]);
            let layer = ctx.layer_id_at(first.center()).expect("a submenu");
            let area = ctx.memory(|m| m.area_rect(layer.id)).expect("the submenu's area");
            settle(vec![Event::PointerMoved(pos2(area.right() - 1.0, first.center().y))]);
            let down = settle(vec![wheel(-5000.0)]);
            assert!(find(&down, "Row 139").is_some(), "the submenu did not scroll at {scale}: {down:?}");
            assert!(find(&down, "More").is_some(), "the menu behind it scrolled: {down:?}");
        }
    }
}
