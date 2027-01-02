//! How a window is split: which groups of tabs it shows, and where.
//!
//! A window's tabs stay one list, each saying which group it is in, so what is
//! asked of a window's tabs is asked the same way however it is split. A group
//! is a strip and the page under it. The one worked in is the active tab's, and
//! what any other shows is the last of its tabs to have been in front: neither
//! is written down anywhere else.

use egui::{Pos2, Rect};
use serde::{Deserialize, Serialize};

use super::tab::{Tab, TabId};
use super::window::{Restored, Window};
use super::*;

/// One group of tabs in a window.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct GroupId(pub u32);

impl GroupId {
    /// The one of a window that was never split.
    pub fn is_first(&self) -> bool {
        *self == GroupId::default()
    }
}

/// A side of a page.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Left,
    Right,
    Up,
    Down,
}

/// How much of a page along each of its sides splits it.
const SPLITS: f32 = 0.25;
/// The least of a split either part keeps.
const LEAST: f32 = 0.1;

impl Edge {
    fn is_across(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }

    fn is_before(self) -> bool {
        matches!(self, Edge::Left | Edge::Up)
    }

    /// The side of `page` that `at` is close enough to, the nearest of them.
    pub fn near(page: Rect, at: Pos2) -> Option<Edge> {
        if !page.is_positive() || !page.contains(at) {
            return None;
        }
        let (x, y) = ((at.x - page.left()) / page.width(), (at.y - page.top()) / page.height());
        [(x, Edge::Left), (1.0 - x, Edge::Right), (y, Edge::Up), (1.0 - y, Edge::Down)]
            .into_iter()
            .filter(|(away, _)| *away <= SPLITS)
            .min_by(|(one, _), (other, _)| one.total_cmp(other))
            .map(|(_, edge)| edge)
    }

    /// The half of `page` on this side.
    pub fn half(self, page: Rect) -> Rect {
        let (first, second) = halves(page, self.is_across(), 0.5);
        if self.is_before() { first } else { second }
    }
}

fn halves(area: Rect, is_across: bool, share: f32) -> (Rect, Rect) {
    match is_across {
        true => area.split_left_right_at_fraction(share),
        false => area.split_top_bottom_at_fraction(share),
    }
}

/// The groups of a window, as the tree of splits that places them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Groups {
    One {
        id: GroupId,
        /// How far its strip is scrolled, in points. It has no scrollbar, so
        /// this is what the wheel moves, once the tabs do not fit.
        #[serde(default)]
        scroll: f32,
    },
    Split {
        /// Side by side, or one above the other.
        is_across: bool,
        /// How much of the room the first has.
        share: f32,
        parts: Box<(Groups, Groups)>,
    },
}

impl Default for Groups {
    fn default() -> Self {
        Groups::one(GroupId::default())
    }
}

/// Where one group is drawn.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Place {
    pub group: GroupId,
    pub area: Rect,
}

/// The line between the two parts of a split, by the first group after it: no
/// other split has that one there.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Divider {
    pub after: GroupId,
    pub is_across: bool,
    /// What the split is of.
    pub area: Rect,
    /// Where the line is, across that.
    pub at: f32,
}

impl Groups {
    fn one(id: GroupId) -> Self {
        Groups::One { id, scroll: 0.0 }
    }

    pub fn ids(&self) -> Vec<GroupId> {
        match self {
            Groups::One { id, .. } => vec![*id],
            Groups::Split { parts, .. } => [parts.0.ids(), parts.1.ids()].concat(),
        }
    }

    pub fn first(&self) -> GroupId {
        match self {
            Groups::One { id, .. } => *id,
            Groups::Split { parts, .. } => parts.0.first(),
        }
    }

    pub fn is_split(&self) -> bool {
        matches!(self, Groups::Split { .. })
    }

    fn scroll_mut(&mut self, group: GroupId) -> Option<&mut f32> {
        match self {
            Groups::One { id, scroll } => (*id == group).then_some(scroll),
            Groups::Split { parts, .. } => {
                let (first, second) = &mut **parts;
                first.scroll_mut(group).or_else(|| second.scroll_mut(group))
            }
        }
    }

    pub fn scroll(&self, group: GroupId) -> f32 {
        match self {
            Groups::One { id, scroll } => if *id == group { *scroll } else { 0.0 },
            Groups::Split { parts, .. } => parts.0.scroll(group) + parts.1.scroll(group),
        }
    }

    pub fn set_scroll(&mut self, group: GroupId, to: f32) {
        if let Some(scroll) = self.scroll_mut(group) {
            *scroll = to;
        }
    }

    /// Split a group, with a new one on that side of it.
    fn split(&mut self, group: GroupId, edge: Edge) -> Option<GroupId> {
        let new = GroupId(self.ids().iter().map(|id| id.0).max()?.checked_add(1)?);
        self.split_with(group, edge, new).then_some(new)
    }

    fn split_with(&mut self, group: GroupId, edge: Edge, new: GroupId) -> bool {
        match self {
            Groups::One { id, .. } if *id == group => {
                let (was, new) = (std::mem::take(self), Groups::one(new));
                let parts = if edge.is_before() { (new, was) } else { (was, new) };
                *self = Groups::Split { is_across: edge.is_across(), share: 0.5, parts: Box::new(parts) };
                true
            }
            Groups::One { .. } => false,
            Groups::Split { parts, .. } => parts.0.split_with(group, edge, new) || parts.1.split_with(group, edge, new),
        }
    }

    /// Without the groups that are not to stay: what was beside one has its
    /// room. `None` when none does.
    fn keeping(self, stays: &impl Fn(GroupId) -> bool) -> Option<Groups> {
        match self {
            Groups::One { id, .. } => stays(id).then_some(self),
            Groups::Split { is_across, share, parts } => {
                let (first, second) = *parts;
                match (first.keeping(stays), second.keeping(stays)) {
                    (Some(first), Some(second)) => Some(Groups::Split { is_across, share, parts: Box::new((first, second)) }),
                    (first, second) => first.or(second),
                }
            }
        }
    }

    /// Give the first part of the split with this divider that much of it.
    fn set_share(&mut self, after: GroupId, to: f32) {
        if let Groups::Split { share, parts, .. } = self {
            if parts.1.first() == after {
                *share = to.clamp(LEAST, 1.0 - LEAST);
            } else {
                parts.0.set_share(after, to);
                parts.1.set_share(after, to);
            }
        }
    }

    /// What a file edited by hand said, where it makes sense.
    pub fn checked(mut self) -> Groups {
        let mut ids = self.ids();
        ids.sort();
        ids.dedup();
        if ids.len() != self.ids().len() {
            return Groups::default();
        }
        self.clamp();
        self
    }

    fn clamp(&mut self) {
        match self {
            Groups::One { scroll, .. } => *scroll = if scroll.is_finite() { scroll.max(0.0) } else { 0.0 },
            Groups::Split { share, parts, .. } => {
                *share = if share.is_finite() { share.clamp(LEAST, 1.0 - LEAST) } else { 0.5 };
                parts.0.clamp();
                parts.1.clamp();
            }
        }
    }

    /// Where every group is in `area`, and every line between them.
    pub fn lay_out(&self, area: Rect) -> (Vec<Place>, Vec<Divider>) {
        let (mut places, mut dividers) = (Vec::new(), Vec::new());
        self.lay_out_in(area, &mut places, &mut dividers);
        (places, dividers)
    }

    fn lay_out_in(&self, area: Rect, places: &mut Vec<Place>, dividers: &mut Vec<Divider>) {
        match self {
            Groups::One { id, .. } => places.push(Place { group: *id, area }),
            Groups::Split { is_across, share, parts } => {
                let (first, second) = halves(area, *is_across, *share);
                let at = if *is_across { second.left() } else { second.top() };
                dividers.push(Divider { after: parts.1.first(), is_across: *is_across, area, at });
                parts.0.lay_out_in(first, places, dividers);
                parts.1.lay_out_in(second, places, dividers);
            }
        }
    }
}

impl Window {
    /// The group worked in: the active tab's.
    pub fn group(&self) -> GroupId {
        self.active_tab.and_then(|index| self.tabs.get(index)).map_or_else(|| self.groups.first(), |tab| tab.group)
    }

    /// Where the tabs of a group are in the window's list, in the order of its strip.
    pub fn tabs_in(&self, group: GroupId) -> Vec<usize> {
        self.tabs.iter().enumerate().filter(|(_, tab)| tab.group == group).map(|(index, _)| index).collect()
    }

    /// The groups these tabs are in.
    pub fn groups_of(&self, tabs: &[TabId]) -> Vec<GroupId> {
        self.tabs.iter().filter(|tab| tabs.contains(&tab.id)).map(|tab| tab.group).collect()
    }

    /// The tab a group shows: the active one, else the last that was in front.
    /// None while the one a session had there is on its way.
    pub fn front(&self, group: GroupId) -> Option<usize> {
        let is_awaited = |slot: &Slot| slot.is_front && slot.group == group && slot.is_awaited();
        if self.is_coming_back() && (self.active_tab.is_none() || self.pending_order.iter().any(is_awaited)) {
            return None;
        }
        let is_in = |index: &usize| self.tabs.get(*index).is_some_and(|tab| tab.group == group);
        self.active_tab.filter(is_in).or_else(|| self.last_visited(is_in)).or_else(|| (0..self.tabs.len()).find(is_in))
    }

    /// The tab last in front, of those like this.
    pub(super) fn last_visited(&self, is_like: impl Fn(&usize) -> bool) -> Option<usize> {
        self.visited.iter().rev().filter_map(|id| self.tabs.iter().position(|tab| tab.id == *id)).find(is_like)
    }

    /// The tab every group shows.
    pub fn fronts(&self) -> impl Iterator<Item = TabId> + '_ {
        self.groups.ids().into_iter().filter_map(|group| Some(self.tabs.get(self.front(group)?)?.id))
    }

    /// Put a tab in the group worked in.
    pub fn insert_tab(&mut self, at: usize, tab: Tab) {
        let group = self.group();
        self.tabs.insert(at, Tab { group, ..tab });
    }

    /// What the session had here is not waited for as such any more.
    pub(super) fn forget_slot(&mut self, which: impl Fn(&Restored) -> bool) {
        self.pending_order.iter_mut().filter(|slot| which(&slot.what)).for_each(|slot| slot.what = Restored::Missing);
    }

    /// Whether the tab in front is only there until the one of the session is.
    pub fn is_coming_back(&self) -> bool {
        self.pending_active.is_some() && self.active_tab_id() == self.restored_front
    }

    /// Let go of the groups with nothing in them, but for those a session's
    /// files are still on their way to.
    pub(super) fn drop_empty_groups(&mut self) {
        if !self.groups.is_split() {
            return;
        }
        let awaited = |group| self.pending_order.iter().any(|slot| slot.group == group && slot.is_awaited());
        let stays = |group| awaited(group) || self.tabs.iter().any(|tab| tab.group == group);
        if self.groups.ids().into_iter().all(stays) {
            return;
        }
        self.groups = self.groups.clone().keeping(&stays).unwrap_or_default();
    }
}

impl AppState {
    /// Work in another group: its tab in front is the active one.
    pub(super) fn focus_group(&mut self, group: GroupId, w: &Workers) {
        if self.win().group() != group && let Some(index) = self.win().front(group) {
            self.select_tab(index, w);
        }
    }

    /// Split `beside` on that side, with these tabs in the new part. The only
    /// tabs of a group stay there, and a second view of the first goes: a group
    /// with nothing in it is not one.
    pub(super) fn split_tabs(&mut self, tabs: &[TabId], beside: GroupId, edge: Edge, w: &Workers) {
        let of_this = |tab: &&TabId| self.win().tabs.iter().any(|other| other.id == **tab);
        let mut moving: Vec<TabId> = tabs.iter().filter(of_this).copied().collect();
        let Some(&first) = moving.first() else { return };
        if !self.win().groups.ids().contains(&beside) {
            return;
        }
        if self.win().tabs.iter().filter(|tab| tab.group == beside).all(|tab| moving.contains(&tab.id)) {
            let Some((_, index)) = self.locate_view(first) else { return };
            self.clone_tab(index);
            moving = self.active_tab_id().into_iter().collect();
        }
        if let Some(new) = self.win_mut().groups.split(beside, edge) {
            self.move_to_group(&moving, new, None, w);
        }
    }

    /// Put these tabs in a group of this window, before one of its tabs or
    /// after them all, the first in front.
    pub(super) fn move_to_group(&mut self, tabs: &[TabId], group: GroupId, before: Option<TabId>, w: &Workers) {
        let win = self.win_mut();
        let is_moving = |tab: &Tab| tabs.contains(&tab.id);
        if !win.groups.ids().contains(&group) || !win.tabs.iter().any(is_moving) {
            return;
        }
        let front = win.tabs.iter().filter(|tab| is_moving(tab)).map(|tab| tab.id).min_by_key(|tab| tabs.iter().position(|id| id == tab));
        let before = before.filter(|tab| !tabs.contains(tab));
        let (mut moving, mut rest): (Vec<Tab>, Vec<Tab>) = win.tabs.drain(..).partition(is_moving);
        moving.sort_by_key(|tab| tabs.iter().position(|id| *id == tab.id));
        moving.iter_mut().for_each(|tab| tab.group = group);
        let at = before.and_then(|before| rest.iter().position(|tab| tab.id == before)).unwrap_or(rest.len());
        rest.splice(at..at, moving);
        win.tabs = rest;
        win.active_tab = win.tabs.iter().position(|tab| Some(tab.id) == front);
        // Moved together they stay chosen, to be moved again.
        if !tabs.iter().any(|tab| win.chosen.contains(tab)) {
            win.chosen.clear();
        }
        // A popup hangs off a view that may no longer be where it was.
        self.close_popups_from(0, w);
    }

    /// How much of a split its first part has.
    pub(super) fn share_split(&mut self, after: GroupId, share: f32) {
        self.win_mut().groups.set_share(after, share);
    }

    /// The tabs a window has on show, or will have once its session is back.
    pub(super) fn on_show(&self, win: &Window) -> Vec<TabId> {
        if !win.is_coming_back() {
            return win.fronts().collect();
        }
        if win.pending_order.is_empty() {
            return self.pending_tab(win).into_iter().collect();
        }
        let is_shown = |rank: usize| Some(rank) == win.pending_active || win.pending_order.get(rank).is_some_and(|slot| slot.is_front);
        win.tabs.iter().zip(self.restored_ranks(win)).filter(|(_, rank)| is_shown(*rank)).map(|(tab, _)| tab.id).collect()
    }

    /// Put the tabs of a session that have come back in the groups they were in.
    pub(super) fn place_restored(&mut self, id: WindowId) {
        let Some(win) = self.win_by(id) else { return };
        let ranks = self.restored_ranks(win);
        let Some(win) = self.win_by_mut(id) else { return };
        let groups = win.groups.ids();
        for (tab, rank) in win.tabs.iter_mut().zip(ranks) {
            // Once: from then on it is where the user puts it.
            if let Some(slot) = win.pending_order.get_mut(rank).filter(|slot| !slot.is_placed) {
                slot.is_placed = true;
                tab.group = if groups.contains(&slot.group) { slot.group } else { win.groups.first() };
            }
        }
    }

    /// The other views a session had of what is back by now.
    pub(super) fn restore_copies(&mut self, id: WindowId) {
        let slots = self.win_by(id).map_or(0, |win| win.pending_order.len());
        for at in 0..slots {
            let Some(slot) = self.win_by(id).and_then(|win| win.pending_order.get(at)) else { return };
            let Restored::Copy { of, view, is_pinned } = &slot.what else { continue };
            let (of, group, is_pinned, session) = (*of, slot.group, *is_pinned, view.clone());
            let doc = match self.win_by(id).and_then(|win| win.pending_order.get(of)).map(|slot| &slot.what) {
                Some(Restored::Path(path)) if self.opening.contains_key(path) => continue,
                Some(Restored::Path(path)) => self.doc_by_path(path),
                Some(Restored::Tab(tab)) => self.views.get(tab).map(|view| view.doc),
                _ => None,
            };
            let what = match doc {
                Some(doc) => {
                    let tab = self.next_tab();
                    let mut view = self.new_view(doc);
                    let document = &self.docs[doc];
                    view.restore(&session, document, self.tab_width(document));
                    let content = crate::tabs::content_of(Some(document));
                    self.views.insert(tab, view);
                    if let Some(win) = self.win_by_mut(id) {
                        win.tabs.push(Tab { id: tab, content, is_pinned, group });
                    }
                    Restored::Tab(tab)
                }
                None => Restored::Missing,
            };
            if let Some(slot) = self.win_by_mut(id).and_then(|win| win.pending_order.get_mut(at)) {
                slot.what = what;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Command;

    fn with(names: &[&str]) -> (AppState, Workers, crossbeam_channel::Receiver<Action>) {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        for name in names {
            state.apply(Action::FileLoaded { path: format!("/split/{name}").into(), text: format!("text of {name}").into(), disk: None }, &w);
        }
        (state, w, rx)
    }

    fn run(state: &mut AppState, w: &Workers, command: Command) {
        let action = command.to_action(state).unwrap_or_else(|| panic!("nothing to do: {command:?}"));
        state.apply(action, w);
    }

    /// The names in each strip, in the order the groups are on screen.
    fn strips(state: &AppState) -> Vec<Vec<String>> {
        let win = state.win();
        let name = |index: usize| state.doc_of(win.tabs[index].id).unwrap().title();
        win.groups.ids().into_iter().map(|group| win.tabs_in(group).into_iter().map(name).collect()).collect()
    }

    fn front_of(state: &AppState) -> String {
        state.active_doc().unwrap().title()
    }

    #[test]
    fn a_side_is_a_quarter_of_the_page() {
        let page = Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(400.0, 200.0));
        let near = |x: f32, y: f32| Edge::near(page, page.min + egui::vec2(x, y));
        assert_eq!(near(90.0, 100.0), Some(Edge::Left));
        assert_eq!(near(310.0, 100.0), Some(Edge::Right));
        assert_eq!(near(200.0, 40.0), Some(Edge::Up));
        assert_eq!(near(200.0, 160.0), Some(Edge::Down));
        assert_eq!(near(200.0, 100.0), None);
        assert_eq!(near(110.0, 60.0), None);
        assert_eq!(near(80.0, 10.0), Some(Edge::Up), "the nearest of two");
        assert_eq!(near(-1.0, 100.0), None);
    }

    /// A split is of one group, and those beside it are as they were.
    #[test]
    fn a_split_is_split_again() {
        let (mut state, w, _rx) = with(&["a", "b", "c", "d"]);
        run(&mut state, &w, Command::Split(Edge::Down));
        assert_eq!(strips(&state), [vec!["a", "b", "c"], vec!["d"]]);
        run(&mut state, &w, Command::FocusSplit(1));
        assert_eq!(front_of(&state), "c");
        run(&mut state, &w, Command::TabToSplit(1));
        run(&mut state, &w, Command::Split(Edge::Right));
        assert_eq!(strips(&state), [vec!["a", "b"], vec!["d"], vec!["c"]]);
        let (places, dividers) = state.win().groups.lay_out(Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)));
        let at: Vec<[f32; 4]> = places.iter().map(|place| [place.area.left(), place.area.top(), place.area.right(), place.area.bottom()]).collect();
        assert_eq!(at, [[0.0, 0.0, 800.0, 300.0], [0.0, 300.0, 400.0, 600.0], [400.0, 300.0, 800.0, 600.0]]);
        assert_eq!(dividers.len(), 2);
        let after = dividers[1].after;
        state.apply(Action::ShareSplit { after, share: 0.25 }, &w);
        let (moved, _) = state.win().groups.lay_out(Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)));
        assert_eq!((moved[0].area, moved[1].area.right()), (places[0].area, 200.0), "that split and no other");
        // Each strip shows a tab, and all of those are on screen.
        assert_eq!(state.win().fronts().count(), 3);
        assert!(state.docs.keys().filter(|doc| state.is_shown(*doc)).count() == 3);
    }

    #[test]
    fn a_group_goes_with_its_last_tab() {
        let (mut state, w, _rx) = with(&["a", "b", "c"]);
        run(&mut state, &w, Command::Split(Edge::Left));
        assert_eq!(strips(&state), [vec!["c"], vec!["a", "b"]]);
        run(&mut state, &w, Command::CloseTab);
        assert_eq!(strips(&state), [vec!["a", "b"]]);
        assert_eq!(front_of(&state), "b", "the last one used");
        assert!(!state.win().groups.is_split());
    }

    /// A tab closed in one strip brings forward one of that strip.
    #[test]
    fn a_strip_keeps_to_itself() {
        let (mut state, w, _rx) = with(&["a", "b", "c", "d"]);
        run(&mut state, &w, Command::Split(Edge::Right));
        state.apply(Action::TabsToGroup { tabs: vec![state.win().tabs[0].id], group: state.win().group(), before: None }, &w);
        assert_eq!(strips(&state), [vec!["b", "c"], vec!["d", "a"]]);
        assert_eq!(front_of(&state), "a");
        for expected in ["d", "a"] {
            run(&mut state, &w, Command::NextTab);
            assert_eq!(front_of(&state), expected);
        }
        run(&mut state, &w, Command::SelectTab(1));
        assert_eq!(front_of(&state), "d");
        run(&mut state, &w, Command::MoveTab(5));
        assert_eq!(strips(&state), [vec!["b", "c"], vec!["a", "d"]]);
        run(&mut state, &w, Command::CloseTab);
        assert_eq!(front_of(&state), "a");
        run(&mut state, &w, Command::CloseOtherTabs { force: false });
        assert_eq!(strips(&state), [vec!["b", "c"], vec!["a"]], "the others of its strip");
        // A file opened lands where one is working.
        state.apply(Action::FileLoaded { path: "/split/e".into(), text: "e".into(), disk: None }, &w);
        assert_eq!(strips(&state), [vec!["b", "c"], vec!["a", "e"]]);
    }

    /// The only tab of a group stays, and what goes in the new one is the same
    /// buffer: typed in one, it is in both.
    #[test]
    fn the_only_tab_is_split_from_itself() {
        let (mut state, w, _rx) = with(&["a"]);
        run(&mut state, &w, Command::Split(Edge::Down));
        assert_eq!(strips(&state), [vec!["a"], vec!["a"]]);
        assert_eq!(state.docs.len(), 1);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Insert("typed ".into()) }, &w);
        assert!(state.win().fronts().all(|tab| state.doc_of(tab).unwrap().text.to_string().contains("typed ")));
    }

    /// The splits, which tab each shows, and two views of one file.
    #[test]
    fn a_session_brings_the_splits_back() {
        let folder = crate::testing::temp_path("splits");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = crate::disk::real(&folder).unwrap();
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let wait = |state: &mut AppState, tabs: usize| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while state.win().tabs.len() < tabs || !state.win().pending_order.is_empty() {
                assert!(std::time::Instant::now() < end, "waited too long");
                if let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                    state.apply(action, &w);
                }
            }
        };
        for (at, name) in ["a", "b", "c", "d"].into_iter().enumerate() {
            std::fs::write(folder.join(name), "some\nlines\nof it\n").unwrap();
            state.apply(Action::OpenPath(folder.join(name)), &w);
            wait(&mut state, at + 1);
        }
        run(&mut state, &w, Command::Split(Edge::Down));
        run(&mut state, &w, Command::Split(Edge::Right));
        let copy = state.active_tab_id().unwrap();
        state.views.get_mut(&copy).unwrap().set_cursor(7, false);
        run(&mut state, &w, Command::FocusSplit(1));
        run(&mut state, &w, Command::SelectTab(2));
        run(&mut state, &w, Command::FocusSplit(-1));
        let shape = |state: &AppState| {
            let win = state.win();
            let of = |tab: TabId| (state.doc_of(tab).unwrap().title(), state.views[&tab].cursor());
            (strips(state), win.groups.clone(), win.group(), win.fronts().map(of).collect::<Vec<_>>())
        };
        let was = shape(&state);
        assert_eq!(was.0, [vec!["a", "b", "c"], vec!["d"], vec!["d"]]);
        assert_eq!(was.3[0].0, "b");
        let written = serde_json::to_string(&state.session()).unwrap();
        state = AppState::default();
        state.restore_session(serde_json::from_str(&written).unwrap(), &w);
        // Written down again before the files are here, nothing of it is lost.
        assert_eq!(state.session().tabs.len(), 5);
        wait(&mut state, 5);
        assert_eq!(shape(&state), was);
        assert_eq!(state.docs.len(), 4);
    }

    #[test]
    fn a_split_written_by_hand_is_made_sense_of() {
        let read = |text: &str| serde_json::from_str::<Groups>(text).unwrap().checked();
        let twice = r#"{"split":{"is_across":true,"share":0.5,"parts":[{"one":{"id":1}},{"one":{"id":1}}]}}"#;
        assert_eq!(read(twice), Groups::default());
        let narrow = read(r#"{"split":{"is_across":true,"share":7,"parts":[{"one":{"id":1,"scroll":-3}},{"one":{"id":2}}]}}"#);
        assert!(matches!(narrow, Groups::Split { share, .. } if share < 1.0));
        assert_eq!(narrow.scroll(GroupId(1)), 0.0);
    }

    /// Two views of text no file has are one buffer still.
    #[test]
    fn a_session_brings_back_two_views_of_an_untitled_buffer_as_one() {
        let (mut state, w, _rx) = with(&[]);
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Insert("pear".into()) }, &w);
        run(&mut state, &w, Command::Split(Edge::Right));
        let written = serde_json::to_string(&state.session()).unwrap();
        assert_eq!(written.matches("pear").count(), 1);
        let mut back = AppState::default();
        back.restore_session(serde_json::from_str(&written).unwrap(), &w);
        assert_eq!((back.docs.len(), back.win().tabs.len(), back.win().fronts().count()), (1, 2, 2));
        assert_eq!(back.active_doc().unwrap().text.to_string().trim_end(), "pear");
    }

    /// Whatever is done to splits, each has a tab and shows one of its own, and
    /// the session brings all of it back, written down half way there or not.
    #[test]
    fn splits_hold_together_whatever_is_done_to_them() {
        let folder = crate::testing::temp_path("splits-at-random");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = crate::disk::real(&folder).unwrap();
        let names = ["a", "b", "c", "d", "e"];
        names.iter().for_each(|name| std::fs::write(folder.join(name), format!("text of {name}")).unwrap());
        let (w, rx) = Workers::new();
        let settle = |state: &mut AppState| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !state.opening.is_empty() || !state.win().pending_order.is_empty() {
                assert!(std::time::Instant::now() < end, "waited too long");
                if let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                    state.apply(action, &w);
                }
            }
        };
        let shape = |state: &AppState| {
            let win = state.win();
            let of = |tab: TabId| state.doc_of(tab).unwrap().text.to_string();
            let strips: Vec<Vec<(String, bool)>> = win.groups.ids().into_iter().map(|group| win.tabs_in(group).into_iter().map(|at| (of(win.tabs[at].id), win.tabs[at].is_pinned)).collect()).collect();
            let fronts: Vec<usize> = win.groups.ids().into_iter().map(|group| win.tabs_in(group).iter().position(|at| Some(*at) == win.front(group)).unwrap()).collect();
            (win.groups.clone(), strips, fronts, win.group())
        };
        for seed in 1..=ROUNDS {
            let mut dice = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut roll = |sides: usize| {
                dice ^= dice << 13;
                dice ^= dice >> 7;
                dice ^= dice << 17;
                (dice % sides.max(1) as u64) as usize
            };
            let mut state = AppState::default();
            state.apply(Action::OpenPath(folder.join("a")), &w);
            settle(&mut state);
            for step in 0..40 {
                let tabs: Vec<TabId> = state.win().tabs.iter().map(|tab| tab.id).collect();
                let groups = state.win().groups.ids();
                let some = tabs.get(roll(tabs.len())).copied();
                let group = groups[roll(groups.len())];
                let edge = [Edge::Left, Edge::Right, Edge::Up, Edge::Down][roll(4)];
                let kind = roll(14);
                let action = match (kind, some) {
                    (0, _) => Some(Action::OpenPath(folder.join(names[roll(names.len())]))),
                    (1, _) if tabs.len() < 12 => {
                        state.apply(Action::NewFile, &w);
                        let tab = state.active_tab_id().unwrap();
                        Some(Action::Edit { tab, op: EditOp::Insert(format!("new {step}")) })
                    }
                    (2 | 3, Some(tab)) if groups.len() < 8 => Some(Action::SplitTabs { tabs: vec![tab], beside: group, edge }),
                    (4, Some(tab)) => Some(Action::TabsToGroup { tabs: vec![tab], group, before: tabs.get(roll(tabs.len() + 2)).copied() }),
                    (5, Some(_)) if tabs.len() > 1 => Some(Action::CloseTab(roll(tabs.len()))),
                    (6, _) => Some(Action::FocusGroup(group)),
                    (7, _) => Some(Action::SelectTab(roll(tabs.len()))),
                    (8, _) => Command::MoveTab(roll(5) as isize - 2).to_action(&state),
                    (9, Some(tab)) => Some(Action::PinTabs { tabs: vec![tab], is_pinned: roll(2) == 0 }),
                    (10, _) => Some(Action::ReopenClosedTab),
                    (11, Some(tab)) if roll(3) == 0 => Some(Action::CloseOtherTabs { keep: vec![tab], force: false }),
                    (12, _) if tabs.len() < 12 => Command::CloneTab.to_action(&state),
                    (13, _) => {
                        let written = serde_json::to_string(&state.session()).unwrap();
                        let was = shape(&state);
                        state = AppState::default();
                        state.restore_session(serde_json::from_str(&written).unwrap(), &w);
                        if roll(2) == 0 {
                            let again = serde_json::to_string(&state.session()).unwrap();
                            settle(&mut state);
                            state = AppState::default();
                            state.restore_session(serde_json::from_str(&again).unwrap(), &w);
                        }
                        settle(&mut state);
                        assert_eq!(shape(&state), was, "seed {seed}, step {step}: {written}");
                        None
                    }
                    _ => None,
                };
                let what = format!("seed {seed}, step {step}, of kind {kind}");
                if let Some(action) = action {
                    state.apply(action, &w);
                }
                settle(&mut state);
                if state.win().dialog.is_some() {
                    state.win_mut().dialog = None;
                }
                let win = state.win();
                assert!(win.tabs.iter().all(|tab| state.views.contains_key(&tab.id)), "{what}");
                assert!(win.groups.ids().iter().all(|group| win.front(*group).is_some()) || win.tabs.is_empty(), "a split with nothing in it, {what}");
                assert!(win.tabs.iter().all(|tab| win.groups.ids().contains(&tab.group)), "a tab in no split, {what}");
                assert_eq!(win.active_tab.is_some(), !win.tabs.is_empty(), "{what}");
                let texts: Vec<TabId> = win.tabs.iter().map(|tab| tab.id).collect();
                assert_eq!(texts.iter().collect::<HashSet<_>>().len(), texts.len(), "{what}");
            }
        }
    }

    const ROUNDS: u64 = 60;

    /// A drag whose tab was closed meanwhile takes the front from nobody.
    #[test]
    fn moving_a_tab_that_is_gone_does_nothing() {
        let (mut state, w, _rx) = with(&["a", "b"]);
        let group = state.win().group();
        state.apply(Action::TabsToGroup { tabs: vec![TabId(9999)], group, before: None }, &w);
        assert_eq!(front_of(&state), "b");
    }
}
