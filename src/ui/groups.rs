//! Where the groups of a window go on screen, and where a tab let go of over
//! them lands. What a group is, is [`crate::state::groups`].
//!
//! The strips of the groups along the top are in the window's own bar, so a
//! window split in columns has no more chrome than one that is not; any other
//! has a bar of its own over its page.

use egui::{Pos2, Rect};

use crate::state::action::Action;
use crate::state::groups::{Divider, Edge, GroupId};
use crate::state::tab::TabId;
use crate::state::AppState;

/// Where one group is on screen.
#[derive(Copy, Clone, Debug)]
pub struct Spot {
    pub group: GroupId,
    /// The bar its tabs are in, without the air around them.
    pub strip: Rect,
    /// Everything under it.
    pub page: Rect,
    /// The same with it, which is what a tab is let go of on.
    pub bar: Rect,
    /// Whether that is part of the window's, by whose blank it is dragged.
    pub is_title: bool,
    /// Whether its strip ends in the window's corner, with the buttons there.
    pub has_corner: bool,
}

/// Every group of the window being drawn: `band` is the window's bar, `title`
/// the room for tabs in it, and `area` what is left for the pages.
pub fn spots(state: &AppState, band: Rect, title: Rect, area: Rect) -> (Vec<Spot>, Vec<Divider>) {
    let (places, dividers) = state.win().groups.lay_out(area);
    let metrics = state.metrics();
    let padding = metrics.tabbar_padding;
    let is_along_top = |area_of: &Rect| area_of.top() <= area.top();
    let tops: Vec<f32> = places.iter().filter(|place| is_along_top(&place.area)).map(|place| place.area.left()).collect();
    let mut strips = strips_along(&tops, title, super::tabbar::corner_width(state), metrics.tab_min_width + metrics.tabbar_grip).into_iter().peekable();
    let mut spots = Vec::new();
    for place in places {
        if is_along_top(&place.area) && let Some(across) = strips.next() {
            let strip = Rect::from_x_y_ranges(across, title.y_range());
            let bar = Rect::from_x_y_ranges(across, band.y_range());
            spots.push(Spot { group: place.group, strip, page: place.area, bar, is_title: true, has_corner: strips.peek().is_none() });
            continue;
        }
        let under = (place.area.top() + metrics.tabbar_height).min(place.area.bottom());
        let (bar, page) = place.area.split_top_bottom_at_y(under);
        let strip = Rect::from_min_max(
            bar.min + egui::vec2(padding.left, padding.top),
            bar.max - egui::vec2(padding.right, padding.bottom),
        );
        spots.push(Spot { group: place.group, strip, page, bar, is_title: false, has_corner: false });
    }
    (spots, dividers)
}

/// The strips in the window's bar, each over its page: `lefts` is where those
/// begin. A page too narrow for a tab, or under the buttons in the corner, has
/// its strip reach over the one beside it.
fn strips_along(lefts: &[f32], title: Rect, corner: f32, least: f32) -> Vec<egui::Rangef> {
    let end = (title.right() - corner).max(title.left());
    let least = least.min((end - title.left()) / lefts.len().max(1) as f32);
    let mut cuts = lefts.to_vec();
    let mut most = end;
    for cut in cuts.iter_mut().rev() {
        *cut = cut.min(most - least);
        most = *cut;
    }
    let mut from = title.left();
    for cut in &mut cuts {
        *cut = cut.max(from);
        from = *cut + least;
    }
    if let Some(first) = cuts.first_mut() {
        *first = title.left();
    }
    let ends = cuts.iter().skip(1).copied().chain([title.right()]);
    cuts.iter().zip(ends).map(|(from, to)| egui::Rangef::new(*from, to)).collect()
}

/// What letting go of a tab over its own window does.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Landing {
    /// Splits that group's page, on that side.
    Beside(GroupId, Edge),
    /// Joins that group, before one of its tabs or after them all.
    In { group: GroupId, before: Option<TabId> },
    /// Leaves for a window of its own.
    Away,
}

/// The middle of each tab of a strip as it was last drawn, for one dragged in
/// from another.
pub fn middles_id(state: &AppState, group: GroupId) -> egui::Id {
    egui::Id::unique(("the middles of the tabs", state.win().id.0, group))
}

/// Whether `at` is over the strip of a group that is not this one.
pub fn over_another(spots: &[Spot], own: GroupId, at: Pos2) -> bool {
    spots.iter().any(|spot| spot.group != own && spot.bar.contains(at))
}

/// Where a tab of `own` let go of at `at` lands.
pub fn landing(state: &AppState, ctx: &egui::Context, spots: &[Spot], own: GroupId, at: Pos2) -> Landing {
    if let Some(spot) = spots.iter().find(|spot| spot.group != own && spot.bar.contains(at)) {
        let middles = ctx.data(|d| d.get_temp::<Vec<(TabId, f32)>>(middles_id(state, spot.group))).unwrap_or_default();
        let before = middles.into_iter().find(|(_, middle)| *middle > at.x).map(|(tab, _)| tab);
        return Landing::In { group: spot.group, before };
    }
    let Some(spot) = spots.iter().find(|spot| spot.page.contains(at)) else { return Landing::Away };
    match Edge::near(spot.page, at) {
        Some(edge) => Landing::Beside(spot.group, edge),
        None if spot.group != own => Landing::In { group: spot.group, before: None },
        None => Landing::Away,
    }
}

impl Landing {
    /// What is lit while a tab is over it: the room it would have.
    pub fn lit(&self, spots: &[Spot], at: Pos2) -> Option<Rect> {
        let of = |group: GroupId| spots.iter().find(|spot| spot.group == group);
        match self {
            Landing::Beside(group, edge) => Some(edge.half(of(*group)?.page)),
            Landing::In { group, .. } => of(*group).map(|spot| if spot.bar.contains(at) { spot.bar } else { spot.page }),
            Landing::Away => None,
        }
    }
}

/// Work in the group whose page or bar was just pressed.
pub fn pressed(state: &AppState, ui: &egui::Ui, spot: &Spot) -> Option<Action> {
    if state.win().group() == spot.group || state.win().dialog.is_some() {
        return None;
    }
    let at = ui.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten())?;
    // Not through a popup or a menu that is over it.
    let is_top = ui.ctx().layer_id_at(at).is_none_or(|layer| layer == ui.layer_id());
    (is_top && spot.page.contains(at)).then_some(Action::FocusGroup(spot.group))
}

/// The lines between the groups, which are what is dragged to share the room.
pub fn dividers(state: &AppState, ui: &egui::Ui, dividers: &[Divider]) -> Vec<Action> {
    let mut actions = Vec::new();
    let metrics = state.metrics();
    let grab = metrics.grip;
    for divider in dividers {
        let Divider { after, is_across, area, at } = *divider;
        let handle = match is_across {
            true => Rect::from_x_y_ranges(at - grab * 0.5..=at + grab * 0.5, area.y_range()),
            // Over the page alone: under the line is a strip, and its tabs.
            false => Rect::from_x_y_ranges(area.x_range(), at - grab..=at),
        };
        if is_across {
            ui.painter().vline(at, area.y_range(), egui::Stroke::new(metrics.border, state.theme().border));
        }
        let id = egui::Id::unique(("a split", state.win().id.0, after));
        let response = ui.interact(handle, id, egui::Sense::click_and_drag());
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(match is_across {
                true => egui::CursorIcon::ResizeHorizontal,
                false => egui::CursorIcon::ResizeVertical,
            });
        }
        if response.double_clicked() {
            actions.push(Action::ShareSplit { after, share: 0.5 });
        } else if response.dragged_by(egui::PointerButton::Primary)
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let (from, room) = match is_across {
                true => (pointer.x - area.left(), area.width()),
                false => (pointer.y - area.top(), area.height()),
            };
            // Each part keeps its strip and as much again under it.
            let least = (metrics.tabbar_height * 2.0 / room.max(1.0)).min(0.5);
            let share = (from / room.max(1.0)).clamp(least, 1.0 - least);
            if response.drag_delta() != egui::Vec2::ZERO {
                actions.push(Action::ShareSplit { after, share });
            }
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workers::Workers;
    use egui::{pos2, vec2, Event, Modifiers, PointerButton};

    struct Shown {
        state: AppState,
        w: Workers,
        _replies: crossbeam_channel::Receiver<Action>,
        ctx: egui::Context,
        time: f64,
    }

    const SCREEN: egui::Vec2 = vec2(1200.0, 800.0);

    impl Shown {
        fn of(names: &[&str]) -> Shown {
            let (w, replies) = Workers::new();
            let mut state = AppState::default();
            for name in names {
                state.apply(Action::FileLoaded { path: format!("/drag/{name}").into(), text: format!("inside {name}").into(), disk: None }, &w);
            }
            let ctx = egui::Context::default();
            crate::ui::icon::install(&ctx, &Default::default(), &[]);
            let mut shown = Shown { state, w, _replies: replies, ctx, time: 0.0 };
            shown.settle();
            shown
        }

        /// One frame, and the texts it drew with where each starts.
        fn frame(&mut self, events: Vec<Event>) -> Vec<(String, Pos2)> {
            let (actions, texts) = self.draw(events);
            for action in actions {
                self.state.apply(action, &self.w);
            }
            texts
        }

        fn draw(&mut self, events: Vec<Event>) -> (Vec<Action>, Vec<(String, Pos2)>) {
            self.time += 0.1;
            self.state.sync_tree_rows();
            self.state.sync_tab_labels();
            self.state.sync_folds();
            let raw = egui::RawInput { time: Some(self.time), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)), events, ..Default::default() };
            let mut actions = Vec::new();
            let out = crate::testing::frame(&self.ctx, raw, |ui| actions.extend(crate::ui::render(&self.state, ui)));
            let texts = out.shapes.into_iter().filter_map(|shape| match shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos)),
                _ => None,
            });
            (actions, texts.collect())
        }

        fn settle(&mut self) -> Vec<(String, Pos2)> {
            (0..6).for_each(|_| drop(self.frame(Vec::new())));
            self.frame(Vec::new())
        }

        /// Where the tab of that name is, the last one drawn where two have it.
        fn tab(&mut self, name: &str) -> Pos2 {
            let shown = self.settle();
            shown.iter().rev().find(|(text, _)| text == name).unwrap_or_else(|| panic!("no {name}: {shown:?}")).1 + vec2(3.0, 5.0)
        }

        fn button(&mut self, at: Pos2, pressed: bool) {
            self.frame(vec![Event::PointerMoved(at), Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
        }

        fn drag(&mut self, name: &str, to: Pos2) {
            let from = self.tab(name);
            self.button(from, true);
            for step in 1..=4 {
                self.frame(vec![Event::PointerMoved(from + (to - from) * (step as f32 / 4.0))]);
            }
            self.frame(vec![Event::PointerMoved(to)]);
            self.button(to, false);
            self.settle();
        }

        fn spots(&self) -> Vec<Spot> {
            let area = self.page_area();
            spots(&self.state, area, area, area).0
        }

        /// Where the pages are: under the bar, beside the sidebar, over the status line.
        fn page_area(&self) -> Rect {
            let metrics = self.state.metrics();
            let sidebar = if self.state.sidebar_visible() { self.state.sidebar_width() } else { 0.0 };
            let (left, right) = match self.state.settings().sidebar_side {
                crate::state::action::Side::Left => (sidebar, 0.0),
                crate::state::action::Side::Right => (0.0, sidebar),
            };
            Rect::from_min_max(pos2(left, metrics.tabbar_height), pos2(SCREEN.x - right, SCREEN.y - metrics.statusbar_height))
        }

        fn strips(&self) -> Vec<Vec<String>> {
            let win = self.state.win();
            let name = |index: usize| self.state.doc_of(win.tabs[index].id).unwrap().title();
            win.groups.ids().into_iter().map(|group| win.tabs_in(group).into_iter().map(name).collect()).collect()
        }
    }

    /// As it was asked for: a tab let go of near the bottom makes a strip there,
    /// and one of that strip near its right side splits the bottom alone.
    #[test]
    fn a_tab_let_go_of_near_a_side_splits_there() {
        let mut shown = Shown::of(&["one.rs", "two.rs", "three.rs", "four.rs"]);
        let area = shown.page_area();
        shown.drag("three.rs", area.center_bottom() - vec2(0.0, 40.0));
        assert_eq!(shown.strips(), [vec!["one.rs", "two.rs", "four.rs"], vec!["three.rs"]]);
        let bottom = shown.spots()[1];
        assert!(bottom.page.top() > area.center().y);
        // Into the strip of the other, and not into a window of its own.
        shown.drag("four.rs", bottom.strip.right_center() - vec2(60.0, 0.0));
        assert_eq!(shown.strips(), [vec!["one.rs", "two.rs"], vec!["three.rs", "four.rs"]]);
        shown.drag("four.rs", bottom.page.right_center() - vec2(40.0, 0.0));
        assert_eq!(shown.strips(), [vec!["one.rs", "two.rs"], vec!["three.rs"], vec!["four.rs"]]);
        let spots = shown.spots();
        assert_eq!(spots[0].page.width(), area.width(), "the top is as it was");
        assert_eq!(spots[1].strip.top(), spots[2].strip.top());
        assert!(spots[1].page.right() <= spots[2].page.left());
        // All of them drawn, each on its own page.
        let texts = shown.settle();
        for (spot, name) in spots.iter().zip(["two.rs", "three.rs", "four.rs"]) {
            let inside = format!("inside {name}");
            assert!(texts.iter().any(|(text, at)| text.contains(&inside) && spot.page.contains(*at)), "{inside}: {texts:?}");
        }
        assert_eq!(shown.state.windows().len(), 1);
    }

    /// Two strips side by side are one bar, and a tab goes along it.
    #[test]
    fn a_tab_goes_from_one_strip_to_the_one_beside_it() {
        let mut shown = Shown::of(&["one.rs", "two.rs", "three.rs"]);
        let area = shown.page_area();
        shown.drag("three.rs", area.right_center() - vec2(30.0, 0.0));
        assert_eq!(shown.strips(), [vec!["one.rs", "two.rs"], vec!["three.rs"]]);
        // Before the one it is let go of in front of.
        let to = shown.tab("three.rs") - vec2(4.0, 0.0);
        shown.drag("one.rs", to);
        assert_eq!(shown.strips(), [vec!["two.rs"], vec!["one.rs", "three.rs"]]);
        // The middle of another page joins it, and the last tab out closes its group.
        let middle = shown.spots()[1].page.center();
        shown.drag("two.rs", middle);
        assert_eq!(shown.strips(), [vec!["one.rs", "three.rs", "two.rs"]]);
        assert_eq!(shown.state.windows().len(), 1);
        // The middle of its own is a window, as ever.
        shown.drag("two.rs", area.center());
        assert_eq!(shown.state.windows().len(), 2);
    }

    /// A press on a page works there, and what is typed lands in it.
    #[test]
    fn a_page_pressed_is_the_one_typed_in() {
        let mut shown = Shown::of(&["one.rs", "two.rs"]);
        let area = shown.page_area();
        shown.drag("two.rs", area.right_center() - vec2(30.0, 0.0));
        for (at, name) in [(0, "one.rs"), (1, "two.rs"), (0, "one.rs")] {
            let page = shown.spots()[at].page;
            shown.button(page.center(), true);
            shown.button(page.center(), false);
            shown.settle();
            assert_eq!(shown.state.active_doc().unwrap().title(), name);
            shown.frame(vec![Event::Text("typed".into())]);
            shown.settle();
            assert!(shown.state.active_doc().unwrap().text.to_string().contains("typed"), "{name}");
            shown.time += 5.0;
        }
        // The line between them gives one more room.
        let line = shown.spots()[1].page.left_center();
        shown.button(line, true);
        (1..=4).for_each(|step| drop(shown.frame(vec![Event::PointerMoved(line - vec2(50.0 * step as f32, 0.0))])));
        shown.button(line - vec2(200.0, 0.0), false);
        shown.settle();
        assert!((shown.spots()[1].page.left() - (line.x - 200.0)).abs() < 2.0);
    }

    fn split_in_two() -> (Shown, Spot, Spot) {
        let mut shown = Shown::of(&["one.rs", "two.rs"]);
        let area = shown.page_area();
        shown.drag("two.rs", area.right_center() - vec2(30.0, 0.0));
        let spots = shown.spots();
        (shown, spots[0], spots[1])
    }

    /// The press that comes to a page is the start of whatever it does there.
    #[test]
    fn a_page_not_worked_in_is_selected_in_and_asked_at_once() {
        let (mut shown, one, _) = split_in_two();
        let texts = shown.settle();
        let start = texts.iter().find(|(text, at)| text.contains("inside") && one.page.contains(*at)).expect("its text").1 + vec2(1.0, 5.0);
        shown.button(start, true);
        (1..=4).for_each(|step| drop(shown.frame(vec![Event::PointerMoved(start + vec2(15.0 * step as f32, 0.0))])));
        shown.button(start + vec2(60.0, 0.0), false);
        shown.settle();
        assert_eq!(shown.state.active_doc().unwrap().title(), "one.rs");
        assert!(shown.state.active_view().unwrap().has_selection(), "nothing was selected");

        let (mut shown, one, _) = split_in_two();
        let at = one.page.center();
        for pressed in [true, false] {
            shown.frame(vec![Event::PointerMoved(at), Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE }]);
        }
        shown.settle();
        assert!(shown.state.menu.is_some(), "no menu came up");
    }

    /// The field of a shelf lets go of the keyboard when another split has it,
    /// for it is still on screen.
    #[test]
    fn a_field_left_for_another_split_is_not_typed_in() {
        use crate::keymap::Command;
        let (mut shown, one, _) = split_in_two();
        let find = Command::parse("find", &serde_json::Value::Null).unwrap().to_action(&shown.state).unwrap();
        shown.state.apply(find, &shown.w);
        shown.settle();
        let field = shown.state.active_shelf().expect("a shelf");
        let next = Command::FocusSplit(1).to_action(&shown.state).unwrap();
        shown.state.apply(next, &shown.w);
        shown.settle();
        shown.frame(vec![Event::Text("typed".into())]);
        shown.settle();
        assert_eq!(shown.state.shelves[&field].query(), "");
        assert!(shown.state.active_doc().unwrap().text.to_string().contains("typed"));
        // And pressed, it is typed in again.
        let _ = one;
        let place = shown.ctx.read_response(crate::ui::shelf::query_field(field)).expect("the field").rect.center();
        shown.button(place, true);
        shown.button(place, false);
        shown.settle();
        shown.frame(vec![Event::Text("sought".into())]);
        shown.settle();
        assert_eq!(shown.state.shelves[&field].query(), "sought");
    }

    /// The buttons in the corner cover the tabs of nobody, however narrow the
    /// page under them, and every strip has room for a tab.
    #[test]
    fn a_narrow_column_keeps_its_tabs_out_of_the_corner() {
        let (mut shown, ..) = split_in_two();
        let after = shown.state.win().groups.ids()[1];
        shown.state.apply(Action::ToggleSidebar, &shown.w);
        assert!(!shown.state.sidebar_visible());
        for share in [0.9, 0.1] {
            shown.state.apply(Action::ShareSplit { after, share }, &shown.w);
            shown.settle();
            let metrics = shown.state.metrics();
            let title = Rect::from_min_size(Pos2::ZERO, vec2(SCREEN.x, metrics.tabbar_height));
            let (spots, _) = spots(&shown.state, title, title, shown.page_area());
            let corner = title.right() - crate::ui::tabbar::corner_width(&shown.state);
            assert!(spots[0].strip.right() <= corner, "{share}");
            assert!(spots[0].strip.width() >= metrics.tab_min_width, "{share}");
            assert!(corner - spots[1].strip.left() >= metrics.tab_min_width, "{share}");
            assert_eq!(spots[0].strip.right(), spots[1].strip.left(), "{share}");
        }
    }

    /// The air around a strip is the strip's.
    #[test]
    fn a_tab_let_go_of_on_the_edge_of_a_bar_joins_it() {
        let mut shown = Shown::of(&["one.rs", "two.rs", "three.rs"]);
        let area = shown.page_area();
        shown.drag("three.rs", area.center_bottom() - vec2(0.0, 40.0));
        let bar = shown.spots()[1].bar;
        shown.drag("two.rs", pos2(bar.center().x, bar.top() + 0.5));
        assert_eq!((shown.strips(), shown.state.windows().len()), (vec![vec!["one.rs".to_string()], vec!["three.rs".into(), "two.rs".into()]], 1));
    }

    /// Split far past what there is room for.
    #[test]
    fn splits_with_no_room_left_are_drawn() {
        let mut shown = Shown::of(&["one.rs"]);
        for edge in [Edge::Down, Edge::Right].repeat(9) {
            let split = crate::keymap::Command::Split(edge).to_action(&shown.state).unwrap();
            shown.state.apply(split, &shown.w);
            shown.frame(Vec::new());
        }
        shown.settle();
        assert_eq!(shown.state.win().groups.ids().len(), 19);
    }

    /// Two splits at the two ends of one file: both are coloured, and asking
    /// for one is not what takes the other away.
    #[test]
    fn both_ends_of_one_file_keep_their_colours() {
        let mut shown = Shown::of(&["one.rs"]);
        let split = crate::keymap::Command::Split(Edge::Down).to_action(&shown.state).unwrap();
        shown.state.apply(split, &shown.w);
        let tabs: Vec<TabId> = shown.state.win().tabs.iter().map(|tab| tab.id).collect();
        shown.state.apply(Action::Edit { tab: tabs[0], op: crate::state::tab::EditOp::Insert("let a = 1;\n".repeat(2000)) }, &shown.w);
        shown.settle();
        for (tab, y) in tabs.iter().zip([0.0, 1900.0]) {
            shown.state.apply(Action::ScrollTo { tab: *tab, y, x: 0.0, follow: false }, &shown.w);
        }
        let doc = shown.state.views[&tabs[0]].doc;
        // Each pass is answered by a map of just what was asked, in place of the thread.
        shown.state.docs[doc].highlights.inflight = false;
        let mut asked = Vec::new();
        for _ in 0..12 {
            for action in shown.draw(Vec::new()).0 {
                if let Action::HighlightWindow { tab, lines } = action {
                    asked.push(tab);
                    shown.state.apply(Action::HighlightWindow { tab, lines }, &shown.w);
                    let version = shown.state.docs[doc].version;
                    let map = crate::syntax::HighlightMap { first: lines.first, lines: vec![Box::from([]); lines.last - lines.first], ..Default::default() };
                    shown.state.apply(Action::Highlights { doc, version, syntax: Some("Rust".into()), rules: None, map, done: true }, &shown.w);
                }
            }
        }
        assert!(tabs.iter().all(|tab| asked.contains(tab)));
        assert!(asked.len() <= 6, "asked in turns: {}", asked.len());
    }

    /// Half a window is narrower than a row of a search likes to be: what is not
    /// beside the field is under it, all of it there, and is pressed.
    #[test]
    fn a_search_fits_in_half_a_window() {
        use crate::keymap::Command;
        let (mut shown, ..) = split_in_two();
        let find = Command::parse("find", &serde_json::Value::Null).unwrap().to_action(&shown.state).unwrap();
        shown.state.apply(find, &shown.w);
        let texts = shown.settle();
        let view = shown.state.active_shelf().expect("a shelf");
        let page = shown.spots().into_iter().find(|spot| spot.group == shown.state.win().group()).unwrap().page;
        let field = shown.ctx.read_response(crate::ui::shelf::query_field(view)).expect("the field").rect;
        let close = texts.iter().filter(|(text, at)| text == crate::ui::icon::CLOSE && page.contains(*at)).map(|(_, at)| *at).next().expect("its button");
        for caption in ["Aa", "Word", "Regexp"] {
            let (_, at) = texts.iter().find(|(text, at)| text == caption && page.contains(*at)).expect(caption);
            let is_beside = at.x > field.right() && at.x < close.x - 20.0;
            assert!(is_beside || at.y > field.bottom(), "{caption} at {at:?}, the field at {field:?} and the button at {close:?}");
        }
        // Worked in or not, it is that row it is about.
        let next = Command::FocusSplit(1).to_action(&shown.state).unwrap();
        shown.state.apply(next, &shown.w);
        shown.settle();
        for pressed in [true, false] {
            shown.button(close + vec2(5.0, 5.0), pressed);
        }
        assert!(!shown.state.shelves.contains_key(&view));
    }
}
