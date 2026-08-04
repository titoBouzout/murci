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
//! entry, and a menu is a list of names, not a panel.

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
    egui::Popup::context_menu(response)
        .align(egui::RectAlign {
            parent: egui::Align2::LEFT_CENTER,
            child: egui::Align2::LEFT_CENTER,
        })
        .align_alternatives(&[])
        .show(|ui| {
            scrolled(state, ui, |ui| {
                let list = resolve(state, state.menus.get(id), &target);
                entries(state, ui, list, actions);
            });
        });
}

/// One entry of a menu as it will actually be drawn: the ones that resolve to
/// nothing are already gone, and the command has already been resolved, so the
/// render pass asks each question exactly once.
enum Shown<'a> {
    Separator,
    Item {
        caption: std::borrow::Cow<'a, str>,
        action: Action,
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
                    caption: std::borrow::Cow::Borrowed(caption.as_str()),
                    action,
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

/// What a switch that is on wears, and the space a switch that is off keeps,
/// so the captions of both line up with each other.
const TICK: &str = "\u{2713}";
const BLANK: &str = "\u{2007}";

/// A menu no taller than the window it is in.
///
/// A menu is as long as it has entries — nothing here shortens one that fits,
/// and by default nothing shortens one at all until it runs out of window.
/// `menu_max_height` is a ceiling for anyone who wants one, and `0` — the
/// default — means the only ceiling is the window: the scroll area shrinks to
/// its content, so the bar appears solely when the entries genuinely do not
/// fit. Without any cap the entries past the edge are drawn where no pointer
/// can reach them, which is a menu that lies about what it offers.
pub fn scrolled(state: &AppState, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    // The window, less what the menu's own frame is about to add around the
    // rows: margin at both ends and the hairline round it. Measure the rows
    // against the window itself and the frame pushes the last of them past the
    // bottom edge, where the scroll area has already decided nothing needs
    // scrolling — the entries would simply not be there.
    let frame = ui.style().spacing.menu_margin.sum().y + 8.0;
    let window = ui.ctx().viewport_rect().height() - frame;
    let cap = state.theme.metrics.menu_max_height;
    let room = if cap > 0.0 { window.min(cap) } else { window }.max(64.0);
    // The room has to be *given* as well as asked for. A scroll area is no
    // taller than the space its parent offers, and the space a popup offers is
    // whatever egui sized its area to on the frame it opened — 400 points, the
    // default size of an area that has never been measured. That is where the
    // scroll bar on a menu with a screenful of space beneath it came from: not
    // from the ceiling here, from the floor under it.
    ui.set_max_height(room);
    egui::ScrollArea::vertical()
        .max_height(room)
        .show(ui, add);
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
        );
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
        );
        assert!(errors.is_empty(), "{errors:?}");
        let shown = resolve(&state, &entries, &Target::None);
        assert_eq!(shape(&shown), vec!["item"]);
    }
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
                ui.menu_button(caption, |ui| {
                    scrolled(state, ui, |ui| entries(state, ui, children, actions));
                });
            }
            Shown::Item {
                caption,
                action,
                checked,
            } => {
                // A switch says which way it is set where its name is, not by
                // making you remember. The tick is in the caption rather than
                // in a widget of its own so an entry that is a switch is the
                // same shape and the same width as one that is not.
                let label = match checked {
                    Some(true) => format!("{TICK} {caption}"),
                    Some(false) => format!("{BLANK} {caption}"),
                    None => caption.to_string(),
                };
                if ui.button(label).clicked() {
                    ui.close();
                    actions.push(action);
                }
            }
        }
    }
}
