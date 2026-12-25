//! Rendering for the data-defined context menus.
//!
//! Recursive over [`Entry`], like every other part of the render pass: reads
//! state, returns intents, mutates nothing. Entries whose command has nothing
//! to act on right now are left out, not greyed: "Unpromote" on a folder that
//! is not a root is not a thing you might be able to do here in a moment, it is
//! a thing this row will never offer, and a row of dead words is a menu that is
//! longer than what it can do. The separators that then divided nothing come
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
use crate::state::AppState;
use crate::user::menus::{Entry, MenuId};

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
    target: Target,
    actions: &mut Vec<Action>,
) {
    show(state, egui::Popup::context_menu(response).id(moved_id(response)), id, &target, actions);
}

/// What is in one of the menus, in a popup the caller opened.
pub fn show(state: &AppState, popup: egui::Popup<'_>, id: MenuId, target: &Target, actions: &mut Vec<Action>) {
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
            super::menu::scrolled(state, ui, |ui| {
                let list = resolve(state, state.menus.get(id), target);
                entries(state, ui, list, actions);
            });
        });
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

/// What a menu comes to for this target. Costs one pass over the entries the
/// menu was defined with — a menu is a handful of lines in a JSON file, and
/// this runs only while one is open.
fn resolve<'a>(state: &AppState, list: &'a [Entry], target: &Target) -> Vec<Shown<'a>> {
    let mut out: Vec<Shown<'a>> = Vec::with_capacity(list.len());
    for entry in list {
        let shown = match entry {
            Entry::Separator => Shown::Separator,
            Entry::Item { caption, command } => match command.to_action_for(state, target) {
                Some(action) => Shown::Item {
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
                    chord: state.keymaps.chord_for(command, target),
                    checked: command.checked(state),
                },
                // Nothing to act on: not a greyed line, no line.
                None => continue,
            },
            Entry::Submenu { caption, children } => {
                let children = resolve(state, children, target);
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
                super::menu::submenu(state, ui, caption, |ui| {
                    entries(state, ui, children, actions)
                });
            }
            Shown::Item {
                caption,
                action,
                chord,
                checked,
            } => {
                // A switch says which way it is set where its name is, not by
                // making you remember.
                let mark = super::menu::Mark::check(checked);
                if super::menu::item(state, ui, mark, &caption, chord).clicked() {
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
        let shown = resolve(&state, &entries, &Target::None);
        assert_eq!(shape(&shown), vec!["item", "-", "item"]);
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
        let shown = resolve(&state, &entries, &Target::None);
        assert_eq!(shape(&shown), vec!["item"]);
    }

    /// No tools, nothing to run; no file, no conflict git left in it.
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
        assert!(resolve(&state, &entries[..1], &row).is_empty());
        assert!(resolve(&state, &entries[1..], &text).is_empty());

        state.settings.tools = vec![Default::default()];
        let doc = state.views[&view].doc;
        state.docs[doc].path = Some(file);
        assert_eq!(shape(&resolve(&state, &entries[..1], &row)), vec!["item"]);
        assert_eq!(shape(&resolve(&state, &entries[1..], &text)), vec!["submenu"]);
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
            line_comment: Some("# ".into()),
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
        let shown = resolve(&state, &entries, &Target::Char { view, pos: 0 });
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
            line_comment: Some("// ".into()),
            block_comment: Some(("/*".into(), "*/".into())),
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
        let captions: Vec<String> = resolve(&state, &entries, &target)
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
        let shown = resolve(&state, &entries[..1], &target);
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
                attach(&state, &page, MenuId::Tree, Target::None, &mut Vec::new());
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
                    attach(&state, &page, MenuId::Tree, Target::None, &mut Vec::new());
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
