use egui::{Color32, FontId, Pos2, Rect, Sense, Vec2};

use crate::keymap::command::Target;
use crate::state::action::Action;
use crate::state::AppState;
use crate::state::tab::TabId;
use crate::ui::groups::{self, Landing, Spot};
use crate::user::menus::MenuId;

/// Below this a tab has no room for a name, so it does not try to draw one.
const NAMED: f32 = 44.0;
/// Points of wheel travel that count as one notch, for the devices that report
/// their scrolling in points rather than in lines.
const SCROLL_PER_NOTCH: f32 = 60.0;
/// How long a tab takes to slide into a place it was reordered into, in
/// seconds. Long enough to be a movement rather than a jump, short enough that
/// dragging along a full bar never feels like waiting for the animation.
const SLIDE: f32 = 0.12;

/// Horizontal tab strip: dirty markers, close buttons, drag reordering — and
/// no scrollbar.
///
/// Each tab is as wide as its name and close square need. When they do not
/// fit the strip scrolls, under the wheel and two arrows at its end, and a tab
/// that becomes the active one is brought into view.
///
/// The shape is the one every browser settled on: the active tab is a panel
/// with two rounded top corners in the document's own colour, continuous with
/// the text under it; the inactive ones are the same panel a shade above the
/// bar, and they light up under the pointer. Every tab is a box, because a tab
/// squeezed too narrow for its name is otherwise a piece of bar you are
/// expected to know is clickable.
///
/// Everything here is proportional to the tabs in this window — what is on
/// screen — and never to the documents behind them.
///
/// One strip is drawn for each group of tabs, `spot` being where this one is and
/// `spots` where they all are.
pub fn ui(state: &AppState, ui: &mut egui::Ui, spot: &Spot, spots: &[Spot]) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let full = ui.max_rect();
    // Where the tabs of this strip are in the window's list.
    let mine = state.win().tabs_in(spot.group);
    let count = mine.len();
    // The strip is what the panel left us: `tabbar_padding` is already the
    // panel's inner margin, so `max_rect` is the padded rect and taking the
    // padding off a second time would leave a band of bar nothing draws in —
    // which, below the tabs, is exactly the gap that stops the active tab from
    // meeting the document under it.
    let h = full.height().max(1.0);
    // What a tab is worth when there is room, between the two the theme names.
    let (natural_min, natural_max) = (metrics.tab_min_width, metrics.tab_max_width);
    // The air between two tabs, and where it is.
    //
    // While the window floats it is a gap: bar showing between two boxes, the
    // same margin the strip keeps at its left edge. Against the edge of the
    // screen it moves *inside* the tab, as a border along its right — the same
    // width, in the bar's own colour, so it looks exactly like the gap it
    // replaces and reads as one. The difference is what a click on it does: a
    // gap is bar and answers nothing, and a border is part of the tab it is
    // drawn on. Maximized there is then no pixel of the row that is not a tab,
    // which is what "throw the pointer at the top of the screen" is worth —
    // landing between two tabs and having nothing happen is the same miss as
    // landing above them.
    //
    // Only the right, and on every tab including the last: the first tab is
    // against the corner of the screen (`ui::render` drops the strip's left
    // padding with the top one) and a border on both sides would be two gaps
    // between neighbours.
    let flush = spot.is_title && super::fills_screen(ui);
    let (gap, border) = match flush {
        true => (0.0, metrics.tab_spacing),
        false => (metrics.tab_spacing, 0.0),
    };

    // The bar reads left to right: the tabs, then blank bar out to the corner
    // controls. That blank is the part that grows — the room the tabs did not
    // take — and it is what separates the row of tabs from the window's own
    // buttons, and what you drag the window by. `tabbar_grip` is how much of it
    // is kept blank however many tabs are open, because a window with nowhere
    // left to grab is a window that cannot be moved.
    //
    // There is no `+` at the end of the row. A new tab is a command — a chord,
    // the palette, or a double-click on the blank bar, which is how every
    // tabbed program asks for one — so the button was a mark in the chrome that
    // said nothing the bar did not already do, and it took a tab's width of
    // strip away from the tabs to say it.
    //
    // The buttons are centred on the same line the tabs are: `full` is the
    // padded rect, which is exactly the band a tab occupies, so its middle is
    // the tab's middle. They used to be centred on the *unpadded* bar instead,
    // on the argument that it is the one middle nothing disagrees with — but a
    // tab is a box on the screen, and half of `tabbar_padding` is a real offset
    // between that box's centre and the line its name and its close cross were
    // drawn on. The box wins: a mark inside a box is aligned to the box, and
    // the buttons beside it follow the same line so the whole bar reads as one
    // row. Whatever `tabbar_padding` asks for above the tabs is blank chrome
    // over the whole strip, buttons included — and it is nothing at all while
    // the window is against the edge of the screen, which `ui::render` decides.
    //
    // The tab's *name* sits a shade below this, by however much `tab_padding`
    // is taller above than below: a name belongs to the box it is written in
    // and is set against the seam where that box meets the document, while
    // these belong to the strip and are centred in it.
    let buttons_y = full.center().y;
    // The corner controls: the folder list, then the window's own buttons. They
    // belong in the window's top-right corner, and that corner is this bar's
    // whichever side the sidebar is on: the bar runs the full width of the
    // window when the sidebar is on the right, and the sidebar hangs under it.
    // So there is one set of them, in one place on screen, and they do not move
    // about as the sidebar is flipped.
    //
    // In the order a title bar has them, counted back from the corner: close in
    // it, then maximize, then minimize, and the folders button ahead of the
    // three. The window buttons drop out when the desktop is drawing the title
    // bar — its buttons are the window's, and a second set of ours under them
    // would be three icons that do what the three above them already do — but
    // the folders button stays, because nothing else on the desktop draws that
    // one.
    let window_buttons = spot.has_corner && super::sidebar::window_buttons_shown(state);
    let at = |back: f32| corner_button(state, full, back);
    // The gear sits beside the folder list, one place further from the corner:
    // the two of them are what this bar carries about the *program* rather
    // than about the document, and the window's own three buttons stay in the
    // corner where a title bar would have put them.
    let corner_first = if window_buttons { 3.0 } else { 0.0 };
    let settings = spot.has_corner.then(|| at(corner_first + 1.0));
    let folders = spot.has_corner.then(|| at(corner_first));
    // Where the row of tabs has to stop. The tabs never claim the blank the
    // grip needs, so a bar full of tabs is still a window you can move.
    let tail = settings
        .or(folders)
        .map_or(full.right(), |first| first.left());
    let mut strip = Rect::from_min_max(
        full.left_top(),
        Pos2::new(
            (tail - metrics.tabbar_grip).max(full.left()),
            full.top() + h,
        ),
    );

    // A tab is as wide as its name and its close square need, padded the same
    // on every side, and never squeezed below that: a tab that cannot show its
    // name is a tab you have to hover to identify. When they do not fit, the
    // strip scrolls. `tab_max_width` still caps a very long name.
    let font = FontId::proportional(state.ui_font_size());
    // The name's own width, plus the padding at both ends, plus the close
    // square and the air before it — which is a padding too, so the mark is
    // spaced the same from the name as from the edge — and the border, so a
    // tab is the same width whether the air beside it is outside or inside it.
    let reserved =
        metrics.tab_padding.horizontal() + metrics.tab_close_button + metrics.tab_padding.right + border;
    let widths: Vec<f32> = mine
        .iter()
        .map(|&index| {
            let tab = &state.win().tabs[index];
            let cx = super::Ctx {
                state,
                tab: Some(tab.id),
                is_active_tab: false,
            };
            let title = tab.content.title(&cx);
            let text_w = ui
                .ctx()
                .fonts_mut(|f| title.chars().map(|c| f.glyph_width(&font, c)).sum::<f32>());
            (text_w + reserved).clamp(natural_min, natural_max)
        })
        .collect();
    let gaps = count.saturating_sub(1) as f32 * gap;
    let total: f32 = widths.iter().sum::<f32>() + gaps;
    // When the strip will scroll, the arrows take their room out of its end.
    let arrows = (total > strip.width()).then(|| {
        let end = strip.right();
        strip.max.x = (end - metrics.tabbar_button_width * 2.0).max(strip.left());
        let arrow = |back: f32| {
            Rect::from_center_size(
                Pos2::new(end - metrics.tabbar_button_width * (back + 0.5), buttons_y),
                Vec2::new(metrics.tabbar_button_width, h),
            )
        };
        [arrow(1.0), arrow(0.0)]
    });
    let room = strip.width();

    // Where each tab belongs, in the strip's own coordinates — before the
    // scroll, so that sliding the bar is not mistaken for a tab moving. A
    // reorder changes one of these, and the tabs walk to their new numbers
    // instead of appearing at them.
    let mut slot = 0.0;
    let slots: Vec<f32> = widths
        .iter()
        .map(|w| {
            let at = slot;
            slot += w + gap;
            at
        })
        .collect();

    // By its place in this strip.
    let active = state.win().front(spot.group).and_then(|front| mine.iter().position(|index| *index == front));
    // `max_scroll` is how far there is to slide, and it also clamps the offset
    // already stored — a tab closing can leave the strip scrolled further than
    // there is strip.
    let max_scroll = (total - room).max(0.0);
    let scrolled = state.win().groups.scroll(spot.group);
    let mut scroll = scrolled.clamp(0.0, max_scroll);
    // A tab that has just become the active one is brought on screen, by the
    // least the strip can move. Only then: the wheel and the arrows slide the
    // strip away from it, and revealing it every frame would undo them.
    //
    // Off the exact slots, not the animated ones, so a tab still sliding into
    // place is revealed where it is going rather than where it is.
    let revealed = ui.scope_id().with(("tab_revealed", state.win().id));
    let active_id = active.map(|at| state.win().tabs[mine[at]].id);
    let is_whole = |scroll: f32| active.is_some_and(|index| slots[index] >= scroll - 0.5 && slots[index] + widths[index] <= scroll + room + 0.5);
    let is_new = match ui.data(|d| d.get_temp::<(Option<TabId>, f32, bool)>(revealed)) {
        // A strip made narrower does not take it away either.
        Some((last, had, was_whole)) => last != active_id || room < had && was_whole,
        None => true,
    };
    if is_new && let Some(index) = active {
        scroll = scroll.min(slots[index]).max(slots[index] + widths[index] - room).clamp(0.0, max_scroll);
    }
    ui.data_mut(|d| d.insert_temp(revealed, (active_id, room, is_whole(scroll))));
    if scrolled != scroll {
        actions.push(Action::ScrollTabs { group: spot.group, dx: scroll - scrolled });
    }
    if spots.len() > 1 {
        let middles: Vec<(TabId, f32)> = (0..count).map(|at| (state.win().tabs[mine[at]].id, strip.left() - scroll + slots[at] + widths[at] * 0.5)).collect();
        ui.data_mut(|d| d.insert_temp(groups::middles_id(state, spot.group), middles));
    }
    // The command slides the strip worked in, and what is pointed at is this one.
    let slide = |command: crate::keymap::Command| match command.to_action(state) {
        Some(Action::ScrollTabs { dx, .. }) => Some(Action::ScrollTabs { group: spot.group, dx }),
        other => other,
    };
    // Where the row of tabs ends on screen: hard against the last tab while
    // there is room, and against the end of the strip once the tabs have
    // filled it. Everything past it is blank bar.
    let after_tabs = (strip.left() + total - scroll).clamp(strip.left(), strip.right());

    // The wheel over the bar slides the strip, either axis: a tilt wheel means
    // the same here as a plain one. Fractions of a notch slide a fraction of
    // the step, so a trackpad is smooth rather than stepped.
    if arrows.is_some() && ui.ctx().pointer_latest_pos().is_some_and(|p| full.contains(p)) {
        let notches = ui.input(|i| {
            let mut d = 0.0;
            for event in &i.events {
                let egui::Event::MouseWheel { unit, delta, .. } = event else {
                    continue;
                };
                let amount = if delta.x.abs() > delta.y.abs() {
                    -delta.x
                } else {
                    -delta.y
                };
                d += match unit {
                    egui::MouseWheelUnit::Line => amount,
                    egui::MouseWheelUnit::Point => amount / SCROLL_PER_NOTCH,
                    egui::MouseWheelUnit::Page => amount * 3.0,
                };
            }
            d
        });
        if notches != 0.0 {
            actions.extend(slide(crate::keymap::Command::ScrollTabs(1.0).scaled(notches)));
        }
    }

    // Tabs are painted through a painter clipped to the strip, so one scrolled
    // past the end slides under the buttons instead of over them.
    let painter = ui.painter().with_clip_rect(strip);
    // The one the pointer is carrying, if any: it is drawn last, over its
    // neighbours, and it follows the pointer rather than its slot.
    let mut carried: Option<(usize, Rect, egui::Response)> = None;
    // And the one that has been carried out of the bar altogether, which is
    // drawn somewhere else entirely — see `ghost` below.
    let mut ghost: Option<(usize, Rect, egui::Response)> = None;
    // How far the pointer has to take a tab out of the bar's own band before it
    // stops being a tab in this row. One bar's height: far enough that shuffling
    // along the row, or overshooting it by a hair, is still a reorder, and near
    // enough that a tab on its way to another window leaves at once. A number
    // out of the theme rather than one typed here, so it follows the bar it is
    // measured against when the chrome is scaled.
    let detach = metrics.tabbar_height;
    // Held still, a tab is not being taken anywhere: it and those the pointer goes
    // over are chosen together, and letting go brings the menu for them.
    let choosing_id = ui.scope_id().with(CHOOSING);
    let over_id = ui.scope_id().with("tabs_choosing_over");
    // The menu is of one that is still chosen, which the one held may not be.
    let let_go = ui.data(|d| d.get_temp::<TabId>(choosing_id)).filter(|_| !ui.input(|i| i.pointer.primary_down()));
    let asked_of = let_go.and_then(|held| {
        let chosen = &state.win().chosen;
        if chosen.contains(&held) { Some(held) } else { chosen.first().copied() }
    });

    // Those dragged with the one the pointer has are drawn beside it, in the
    // order they will lie in, each with how far along from the first it is.
    let drag_id = |at: usize| ui.scope_id().with(("tab", state.win().tabs[mine[at]].id));
    let held = (0..count).find(|at| ui.ctx().is_being_dragged(drag_id(*at)) && ui.data(|d| d.get_temp::<TabId>(choosing_id)).is_none());
    let together: Vec<(usize, f32)> = held.map_or_else(Vec::new, |held| {
        let ids = state.win().chosen_with(mine[held]);
        let places = ids.iter().filter_map(|id| mine.iter().position(|index| state.win().tabs[*index].id == *id));
        let along = |along: &mut f32, at: usize| Some((at, std::mem::replace(along, *along + widths[at] + gap)));
        places.scan(0.0, along).collect()
    });
    let held_along = together.iter().find(|(at, _)| Some(*at) == held).map_or(0.0, |(_, along)| *along);
    let together_width = together.last().map_or(0.0, |(at, along)| along + widths[*at]);

    for (at, &index) in mine.iter().enumerate() {
        let tab = &state.win().tabs[index];
        let width = widths[at];
        // Only the slide is animated. Everything else about where a tab is —
        // the squeeze, the scroll — is exact, this frame, like the rest of the
        // state: `animate_value_with_time` keyed by the tab's own id, so a tab
        // closing takes its animation with it.
        let x = ui.ctx().animate_value_with_time(
            ui.scope_id().with(("tab_slot", tab.id)),
            slots[at],
            SLIDE,
        ) - scroll
            + strip.left();
        let rect = Rect::from_min_size(Pos2::new(x, full.top()), Vec2::new(width, h));

        let response = ui.interact(
            rect.intersect(strip),
            ui.scope_id().with(("tab", tab.id)),
            Sense::click_and_drag(),
        );

        // A dragged tab is held where it was picked up, so the pointer stays on
        // the same part of it however far it travels.
        let grab_id = ui.scope_id().with(("tab_grab", tab.id));
        if response.drag_started()
            // Where it was pressed: in a late frame the pointer is well past there.
            && let Some(pos) = ui.input(|i| i.pointer.press_origin()) {
                ui.data_mut(|d| d.insert_temp(grab_id, pos.x - rect.left()));
            }
        let mut is_new = false;
        let is_down = response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
        if is_down && !response.dragged() && count > 1 {
            let (now, since) = ui.input(|i| (i.time, i.pointer.press_start_time().unwrap_or(i.time)));
            if now - since >= HOLD && !is_let_go(ui.ctx()) && ui.data(|d| d.get_temp::<TabId>(choosing_id)) != Some(tab.id) {
                let from = ui.input(|i| i.pointer.latest_pos()).unwrap_or(rect.center());
                ui.data_mut(|d| {
                    d.insert_temp(choosing_id, tab.id);
                    d.insert_temp(over_id, (from, Some(at)));
                });
                actions.push(Action::ChooseTabs(vec![tab.id]));
                is_new = true;
            } else if now - since < HOLD {
                ui.ctx().request_repaint_after_secs((HOLD - (now - since)) as f32);
            }
        }
        let is_choosing = ui.data(|d| d.get_temp::<TabId>(choosing_id)) == Some(tab.id);
        if is_choosing && !is_new && is_down {
            let faces: Vec<Rect> = (0..count)
                .map(|at| Rect::from_min_size(Pos2::new(slots[at] - scroll + strip.left(), full.top()), Vec2::new(widths[at], h)).intersect(strip))
                .collect();
            let (from, over) = ui.data(|d| d.get_temp::<(Pos2, Option<usize>)>(over_id)).unwrap_or((rect.center(), Some(at)));
            let path = pointer_path(ui, from);
            let (entered, over) = gone_over(&path, &faces, over);
            ui.data_mut(|d| d.insert_temp(over_id, (path.last().copied().unwrap_or(from), over)));
            if !entered.is_empty() {
                // Gone over once more, one is left out again.
                let win = state.win();
                let is_chosen = |at: usize, tab: &crate::state::tab::Tab| win.chosen.contains(&tab.id) != (entered.iter().filter(|one| **one == at).count() % 2 == 1);
                actions.push(Action::ChooseTabs(mine.iter().map(|index| &win.tabs[*index]).enumerate().filter(|(at, tab)| is_chosen(*at, tab)).map(|(_, tab)| tab.id).collect()));
            }
        }
        let dragging = response.dragged() && !is_choosing;
        // How far out of the bar's band the pointer has taken it. Vertically
        // only: this row runs across the window, so travel *along* it is the
        // reorder the bar is for, and only travel away from it says the tab is
        // going somewhere that is not this row.
        // Asked on the frame the button comes up as well as while it is down —
        // that is the frame the gesture is answered on, and a tab let go of out
        // there is a tab that leaves.
        let away = response.interact_pointer_pos().map_or(0.0, |p| {
            (full.top() - p.y).max(p.y - full.bottom()).max(0.0)
        });
        let is_over_another = response.interact_pointer_pos().is_some_and(|p| groups::over_another(spots, spot.group, p));
        let detached = away > detach || is_over_another;
        let is_let_go = response.drag_stopped();
        // Over this window, where letting go of it there would put it.
        let landing = response
            .interact_pointer_pos()
            .filter(|p| detached && (dragging || is_let_go) && ui.ctx().viewport_rect().contains(*p))
            .map(|p| (groups::landing(state, ui.ctx(), spots, spot.group, p), p));
        if let Some(lit) = landing.filter(|_| dragging).and_then(|(landing, p)| landing.lit(spots, p)) {
            super::light(state, ui, lit);
        }
        let rect = match (dragging, response.interact_pointer_pos()) {
            (true, Some(pos)) => {
                let grab = ui
                    .data(|d| d.get_temp::<f32>(grab_id))
                    .unwrap_or(width * 0.5);
                // Detached it follows the pointer in both axes — it is no
                // longer a tab lying in a strip — and in the strip it stays on
                // the strip's own line, where the row it is being shuffled
                // through is.
                let top = match detached {
                    true => pos.y - h * 0.5,
                    false => full.top(),
                };
                let rect = Rect::from_min_size(Pos2::new(pos.x - grab, top), Vec2::new(width, h));
                // While the pointer has it *in the row*, it is where the tab
                // is: the animation is told so, with no time to take about it,
                // so that letting go eases from where the tab was let go of
                // rather than from wherever it would have slid to on its own.
                // Detached, it is not in the row at all and the slot is left to
                // animate on its own, so the gap it came out of is where it
                // slides back to when the pointer brings it home.
                if !detached {
                    ui.ctx().animate_value_with_time(
                        ui.scope_id().with(("tab_slot", tab.id)),
                        rect.left() + scroll - strip.left(),
                        0.0,
                    );
                }
                rect
            }
            _ => rect,
        };

        // Entirely off either end: nothing to *draw* — the cost of the bar is
        // the tabs you can see. The gestures below still run, because a tab
        // dragged out of the window is exactly a tab whose rect has left the
        // strip, and that is the gesture that opens a window for it.
        let visible = rect.intersects(strip);

        if dragging {
            match detached {
                true => ghost = Some((index, rect, response.clone())),
                false => carried = Some((index, rect, response.clone())),
            }
            actions.extend(carrying(state, ui, &response, detached, landing.map(|(landing, _)| landing)));
        } else if visible && !together.iter().any(|(other, _)| *other == at) {
            actions.extend(paint_tab(
                state,
                ui,
                &painter,
                &font,
                index,
                rect,
                strip,
                border,
                active == Some(at),
                false,
                &response,
            ));

        }

        let released = ui.input(|i| i.pointer.interact_pos()).filter(|_| asked_of == Some(tab.id));
        let asked = released.map(super::context_menu::Asked::ByPointer);
        super::context_menu::attach(
            state,
            &response,
            MenuId::Tab,
            || state.win().tab_target(index),
            asked,
            &mut actions,
        );
        if is_choosing && !is_down {
            ui.data_mut(|d| {
                d.remove::<TabId>(choosing_id);
                d.remove::<(Pos2, Option<usize>)>(over_id);
            });
            if state.win().chosen.len() < 2 {
                actions.push(Action::ChooseTabs(Vec::new()));
            }
            continue;
        }

        if response.middle_clicked() {
            actions.push(Action::CloseTab(index));
        }

        // Let go of away from the bar: the tab leaves with everything it was —
        // its carets, its selection, where it was scrolled to.
        //
        // Outside the window it goes to whichever window it was dropped on, or
        // to one of its own when that was the desktop; which of the two it is
        // takes a moment to find out, so the gesture only says that it happened
        // and `DropTab` resolves it like every other gesture here.
        //
        // Detached but still over this window it splits the page whose side it
        // is near, or joins the group it is over, both lit while it is there.
        // In the middle of its own page there is nothing it could join, and it
        // goes to a window of its own, now, without having to be carried over
        // the window's edge to say so. `TearOffTab`,
        // the same command the menu has, which takes itself out for the only
        // tab of a window: tearing that one off would leave an empty shell
        // behind and a new window saying exactly what this one already said.
        if is_let_go {
            ui.data_mut(|d| d.remove::<f32>(grab_id));
            let outside = response
                .interact_pointer_pos()
                .is_some_and(|p| !ui.ctx().viewport_rect().contains(p));
            let tabs = state.win().chosen_with(index);
            let command = match (outside, landing.map(|(landing, _)| landing)) {
                (true, _) => Some(crate::keymap::Command::DropTab),
                (false, Some(Landing::Away)) => Some(crate::keymap::Command::TearOffTab),
                (false, Some(Landing::Beside(beside, edge))) => {
                    actions.push(Action::SplitTabs { tabs, beside, edge });
                    None
                }
                (false, Some(Landing::In { group, before })) => {
                    actions.push(Action::TabsToGroup { tabs, group, before });
                    None
                }
                (false, None) => None,
            };
            if !outside && !detached && state.win().chosen_with(index).len() > 1 {
                actions.push(Action::GatherTabs(index));
            }
            if let Some(command) = command {
                actions.extend(command.to_action_for(state, &state.win().tab_target(index)));
            }
            // Nothing is in the air any more, whichever way this ends: the
            // windows that were lit go dark on this frame rather than on the
            // one the drop happens to resolve on, which can be a few later.
            // After the drop, which reads where it was let go of.
            if state.carrying().is_some() {
                actions.push(Action::Carrying(None));
            }
        }
    }

    // The carried one, over the top of the row it came out of, and only then
    // asked where it belongs now: reordering off the *floating* rect rather
    // than off the slot is what makes the neighbours move out of the way while
    // the pointer is still travelling.
    let mates = || together.iter().filter(|(at, _)| Some(*at) != held);
    if let Some((index, rect, response)) = carried {
        let left = rect.left() - held_along;
        for &(at, along) in mates() {
            let rect = Rect::from_min_size(Pos2::new(left + along, rect.top()), Vec2::new(widths[at], h));
            actions.extend(paint_tab(state, ui, &painter, &font, mine[at], rect, strip, border, false, true, &response));
            // From where it is let go of, as the one held.
            ui.ctx().animate_value_with_time(ui.scope_id().with(("tab_slot", state.win().tabs[mine[at]].id)), rect.left() + scroll - strip.left(), 0.0);
        }
        actions.extend(paint_tab(
            state, ui, &painter, &font, index, rect, strip, border, true, true, &response,
        ));
        if together.len() > 1 {
            let (mut first, mut last) = (count, 0);
            together.iter().for_each(|(at, _)| (first, last) = (first.min(*at), last.max(*at)));
            let (from, to) = (left + scroll - strip.left(), left + scroll - strip.left() + together_width);
            // One beside another first, and then past a neighbour all at once.
            let past = if !together.is_sorted_by_key(|(at, _)| *at) || last - first + 1 > together.len() {
                Some(index)
            } else if first > 0 && from < slots[first - 1] + widths[first - 1] * 0.5 {
                Some(mine[first - 1])
            } else if last + 1 < count && to > slots[last + 1] + widths[last + 1] * 0.5 {
                Some(mine[last + 1])
            } else {
                None
            };
            if let Some(to) = past {
                actions.extend((to != index).then_some(Action::MoveTab { from: index, to }));
                actions.push(Action::GatherTabs(to));
            }
        } else {
        let centre = rect.center().x + scroll - strip.left();
        // Its neighbour's slot, measured the same way. One step per frame,
        // which is all a pointer can cross in one anyway, and it keeps the
        // reorder a single swap rather than a search.
        let Some(at) = mine.iter().position(|other| *other == index) else { return actions };
        if at > 0 && centre < slots[at - 1] + widths[at - 1] * 0.5 {
            actions.push(Action::MoveTab { from: index, to: mine[at - 1] });
        } else if at + 1 < count && centre > slots[at + 1] + widths[at + 1] * 0.5 {
            actions.push(Action::MoveTab { from: index, to: mine[at + 1] });
        }
        }
    }

    // Carried out of the bar: the tab is drawn under the pointer, wherever the
    // pointer has gone, faded — the dragged image a browser gives you, which
    // says the pointer is holding this particular tab without pretending the
    // tab is still lying in a row it has left. The row does not shuffle for it
    // while it is out there (nothing above pushed a `MoveTab`), and the gap it
    // came out of stays open as the place it drops back into.
    //
    // Its own layer, above the document and clipped to nothing: the strip's
    // painter is clipped to the strip, which is exactly what this is outside
    // of. And past the window's edge that layer cannot reach either, so out
    // there the same tab is drawn into a window of its own that follows the
    // pointer across the desktop — `ui::carried` is the one that decides which,
    // and this code does not know the difference. The cursor still says what
    // letting go would do; it is no longer the only thing left of the tab.
    if let Some((index, rect, response)) = ghost {
        // There is a pointer: `ghost` is only set while one is dragging this.
        let pointer = response.interact_pointer_pos().unwrap_or(rect.center());
        let all = Rect::from_min_size(rect.min - Vec2::new(held_along, 0.0), Vec2::new(together_width.max(rect.width()), h));
        actions.extend(super::carried(
            ui.ctx(),
            state.win().id,
            all,
            pointer,
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            super::Carrying::Tab(index),
            |painter, all| {
                let face = |along: f32, width: f32| Rect::from_min_size(all.min + Vec2::new(along, 0.0), Vec2::new(width, h));
                let mut actions = Vec::new();
                for &(at, along) in mates() {
                    let rect = face(along, widths[at]);
                    actions.extend(paint_tab(state, ui, painter, &font, mine[at], rect, rect, border, false, true, &response));
                }
                let rect = face(held_along, rect.width());
                actions.extend(paint_tab(state, ui, painter, &font, index, rect, rect, border, true, true, &response));
                actions
            },
        ));
    }

    // No hairline under the bar. The browsers draw one and break it at the
    // active tab, but the three shades already say the same thing — bar,
    // inactive tab, then the document's own colour under the tab you are in —
    // and the line only put a seam across the top of the text.

    // Whatever is left of the strip past the tabs, out to the corner controls,
    // is this window's title bar: there is no other one, so dragging blank tab bar
    // drags the window, the way dragging blank title bar does in every program
    // that has a title bar. This is the part that grows — the room the tabs did
    // not take — and `tabbar_grip` of it is *always* there, however many tabs
    // are open, because a window with nowhere left to grab is a window that
    // cannot be moved. There is no handle drawn in it: blank bar is what you
    // drag a window by, and a glyph saying so was one more mark in the chrome.
    let blank = Rect::from_min_max(
        Pos2::new(arrows.map_or(after_tabs, |[_, right]| right.right()), full.top()),
        Pos2::new(tail, full.top() + h),
    );
    if blank.width() > 0.0 {
        let response = ui.interact(blank, ui.scope_id().with("tabbar_blank"), Sense::click_and_drag());
        // The left button only: the right one opens the menu below, and a
        // right-press that wandered a pixel would otherwise hand the window to
        // the compositor to drag while the menu was coming up.
        if spot.is_title && response.drag_started_by(egui::PointerButton::Primary) {
            actions.push(Action::DragWindow(state.win().id));
            crate::ui::handed_over_drag(ui.ctx());
        }
        if state.win().group() != spot.group && response.contains_pointer() && ui.input(|i| i.pointer.any_pressed()) {
            actions.push(Action::FocusGroup(spot.group));
        }
        // And double-clicking it opens an untitled tab, the way double-clicking
        // the strip does in every editor that has one. Not maximize, which is
        // what a title bar answers with and what this blank used to do: the
        // blank is a title bar only in that you drag the window by it, and the
        // three buttons for the window are an inch away at the end of the same
        // bar, while a new file has nowhere else on this strip to be asked
        // for. A command resolved by name, like every other, so the gesture and
        // Ctrl+N are one thing — and nothing is asked on the way: the buffer
        // has no path until it is saved, and `cwd` is what says where that
        // dialog opens, which is the folder last worked in.
        if response.double_clicked() {
            actions.extend(crate::keymap::Command::NewFile.to_action(state));
        }
        // And right-clicking it is the same menu a tab has. `Target::None`
        // rather than a tab index: nothing here was pointed at, so every entry
        // falls back to the active tab, and the ones that need a tab when
        // there is none take themselves out.
        super::context_menu::attach(state, &response, MenuId::Tab, || Target::None, None, &mut actions);
    }

    // Commands, so a chord and the palette reach the same slide.
    if let Some([left, right]) = arrows {
        for (rect, id, glyph, tip, by) in [
            (left, "tabbar_scroll_left", super::icon::CHEVRON_LEFT, "Scroll tabs left", -2.0),
            (right, "tabbar_scroll_right", super::icon::CHEVRON_RIGHT, "Scroll tabs right", 2.0),
        ] {
            if super::button::icon_at(state, ui, rect, ui.scope_id().with(id), glyph, tip).clicked() {
                actions.extend(slide(crate::keymap::Command::ScrollTabs(by)));
            }
        }
    }

    // The folder list, at the head of the corner group: it is the one control
    // here that is about the *program* rather than about this document, so it
    // travels with the window's buttons — to the sidebar's strip when the
    // sidebar is holding the corner, and to this bar's end when it is not.
    // The settings window, ahead of the folder list: the same click wherever
    // the corner is, and a command like everything else — so the chord, the
    // palette and this button are one thing.
    if let Some(rect) = settings
        && super::button::icon_at(
            state,
            ui,
            rect,
            ui.scope_id().with("tabbar_settings"),
            super::icon::SETTINGS,
            "Settings",
        )
        .clicked()
    {
        actions.extend(crate::keymap::Command::Settings.to_action(state));
    }
    if let Some(rect) = folders {
        super::button::icon_menu_at(
            state,
            ui,
            rect,
            ui.scope_id().with("tabbar_folders"),
            super::icon::FOLDERS,
            "Folders",
            |ui| actions.extend(super::sidebar::folders_menu(state, ui)),
        );
    }
    if window_buttons {
        actions.extend(self::window_buttons(state, ui, full));
    }

    actions
}

/// Where the pointer went since the last frame, that place first. A quick one
/// goes over several tabs in a frame.
fn pointer_path(ui: &egui::Ui, from: Pos2) -> Vec<Pos2> {
    ui.input(|i| {
        let Some(now) = i.pointer.latest_pos() else { return Vec::new() };
        let moves = i.events.iter().filter_map(|event| match event {
            egui::Event::PointerMoved(at) => Some(*at),
            _ => None,
        });
        std::iter::once(from).chain(moves).chain([now]).collect()
    })
}

/// The tabs a pointer comes to along this path, in order and again each time it
/// comes back, `over` being the one it was on; and the one it ends on.
fn gone_over(path: &[Pos2], faces: &[Rect], mut over: Option<usize>) -> (Vec<usize>, Option<usize>) {
    let mut entered = Vec::new();
    for step in path.windows(2) {
        // The edge between two of them is neither's.
        let is_crossed = |at: &usize| faces[*at].width() > 1.0 && crosses(step[0], step[1], faces[*at].shrink2(Vec2::new(0.5, 0.0)));
        let mut crossed: Vec<usize> = (0..faces.len()).filter(is_crossed).collect();
        if step[1].x < step[0].x {
            crossed.reverse();
        }
        for at in crossed {
            if over != Some(at) {
                entered.push(at);
                over = Some(at);
            }
        }
        if !faces.iter().any(|face| face.contains(step[1])) {
            over = None;
        }
    }
    (entered, over)
}

/// Whether going straight from one place to the other goes over any of `rect`.
fn crosses(from: Pos2, to: Pos2, rect: Rect) -> bool {
    let (mut enters, mut leaves) = (0.0f32, 1.0f32);
    for (at, by, low, high) in [(from.x, to.x - from.x, rect.left(), rect.right()), (from.y, to.y - from.y, rect.top(), rect.bottom())] {
        if by == 0.0 {
            if at < low || at > high {
                return false;
            }
            continue;
        }
        let (one, other) = ((low - at) / by, (high - at) / by);
        (enters, leaves) = (enters.max(one.min(other)), leaves.min(one.max(other)));
    }
    enters <= leaves
}

/// How long a tab is held still before the ones the pointer goes over are
/// chosen with it, in seconds: longer than a click, and less than what egui
/// takes for a drag.
const HOLD: f64 = 0.4;
/// Which tab that began on, while it lasts.
const CHOOSING: &str = "tabs_choosing";

/// Said by the app where the system can have a button let go of before a frame is told:
/// after a late one, a click would be a hold.
#[cfg(any(test, target_os = "macos"))]
pub fn say_let_go(ctx: &egui::Context, is_let_go: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(LET_GO), is_let_go));
}

fn is_let_go(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp(egui::Id::unique(LET_GO))).unwrap_or(false)
}

const LET_GO: &str = "button let go of";

/// A button's place on a title bar, `back` places from the end of it.
fn corner_button(state: &AppState, bar: Rect, back: f32) -> Rect {
    let width = state.theme().metrics.tabbar_button_width;
    Rect::from_center_size(
        Pos2::new(bar.right() - width * (back + 0.5), bar.center().y),
        Vec2::new(width, bar.height().max(1.0)),
    )
}

/// How much of the end of a title bar the buttons there take.
pub fn corner_width(state: &AppState) -> f32 {
    let buttons = if super::sidebar::window_buttons_shown(state) { 5.0 } else { 2.0 };
    buttons * state.theme().metrics.tabbar_button_width
}

/// Where the window's own buttons are on a title bar.
pub fn window_buttons_rect(state: &AppState, bar: Rect) -> Rect {
    corner_button(state, bar, 2.0).union(corner_button(state, bar, 0.0))
}

/// Minimize, maximize and close, at the end of whichever strip is the title
/// bar of the window being drawn.
///
/// Which mark the middle one wears is asked of the viewport every frame: the
/// window manager can maximize a window without this button.
pub fn window_buttons(state: &AppState, ui: &egui::Ui, bar: Rect) -> Vec<Action> {
    let window = state.win().id;
    let maximized = ui.ctx().input(|i| i.viewport().maximized).unwrap_or(false);
    let (icon, tip) = match maximized {
        true => (super::icon::RESTORE, "Restore window"),
        false => (super::icon::MAXIMIZE, "Maximize window"),
    };
    [
        (2.0, "window_minimize", super::icon::MINIMIZE, "Minimize window", Action::MinimizeWindow(window)),
        (1.0, "window_maximize", icon, tip, Action::MaximizeWindow(window)),
        (0.0, "window_close", super::icon::CLOSE, "Close window", Action::CloseWindow(window)),
    ]
    .into_iter()
    .filter_map(|(back, id, icon, tip, action)| {
        let rect = corner_button(state, bar, back);
        super::button::icon_at(state, ui, rect, ui.scope_id().with(id), icon, tip).clicked().then_some(action)
    })
    .collect()
}

/// A tab in the pointer's hand: what the pointer looks like while it holds one,
/// and — once it has left the window — telling the other windows so.
///
/// The cursor is the only thing the user can see while the tab is over another
/// window, because the tab itself is drawn by *this* window and cannot reach
/// past its edge: out there, the pointer is carrying something invisible. So
/// the shape says what letting go here would do — take it somewhere else, or
/// nothing at
/// all, for the only tab of the only window, which has nowhere to go. It is set
/// from the window the drag started in even while the pointer is over another
/// one, which is right: for as long as the button is down that window has the
/// pointer, and the cursor it asks for is the cursor on the screen.
///
/// A detached tab still over this window is the same answer for the same
/// reason: it is leaving the row either way, and only where it lands differs.
/// `landing` is where, over this window.
fn carrying(
    state: &AppState,
    ui: &egui::Ui,
    response: &egui::Response,
    detached: bool,
    landing: Option<Landing>,
) -> Vec<Action> {
    let Some(pos) = response.interact_pointer_pos() else {
        return Vec::new();
    };
    let outside = !ui.ctx().viewport_rect().contains(pos);
    // What letting go here would do, and whether it can: outside, the tab is
    // looking for a window and the last tab of the last window would only find
    // the one it is in; detached over this window it is asking for a window of
    // its own, which the only tab of *this* window cannot be given without
    // leaving an empty one behind. Worked out here and by `TearOffTab` from the
    // same two counts, because the cursor must not promise what the drop then
    // refuses.
    let can_leave = match (outside, landing) {
        (true, _) => state.tab_can_leave(),
        (false, Some(Landing::Beside(..) | Landing::In { .. })) => true,
        (false, _) => state.win().tabs.len() > 1,
    };
    ui.ctx().set_cursor_icon(match (outside || detached, can_leave) {
        (true, true) => egui::CursorIcon::Move,
        (true, false) => egui::CursorIcon::NotAllowed,
        // Still in the row it came from, where the drag is a reorder.
        (false, _) => egui::CursorIcon::Grabbing,
    });

    // Only once it is actually out of the window: a tab being shuffled along
    // its own bar is not on its way anywhere, and the other windows lighting up
    // for every reorder would be a flash of chrome for a gesture that never
    // leaves this one.
    let now = (outside && can_leave).then(|| crate::state::Carried {
        from: state.win().id,
        // Where the pointer is on the desktop: this window's own corner plus
        // where the pointer is inside it. `inner_rect` is what the display
        // server told us, and is `None` on Wayland — see `Carried`.
        at: ui
            .ctx()
            .input(|i| i.viewport().inner_rect)
            .map(|window| window.min + pos.to_vec2()),
    });
    // Only when it changed, so a pointer held still is not an action a frame.
    match now == state.carrying() {
        true => Vec::new(),
        false => vec![Action::Carrying(now)],
    }
}

/// One tab: its shape, its name, and the affordance that closes it.
///
/// Split out so the tab under the pointer can be painted after its neighbours
/// instead of underneath them, without a second copy of what a tab looks like.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn paint_tab(
    state: &AppState,
    ui: &egui::Ui,
    painter: &egui::Painter,
    font: &FontId,
    index: usize,
    rect: Rect,
    // What the tab may draw inside, and what a pointer has to be within for the
    // close mark to answer it. The strip for a tab lying in the row, so a name
    // cannot spill past the end of the bar; the tab's own rect for one carried
    // out of the row, which is drawn on a layer of its own and is deliberately
    // nowhere near the strip.
    clip: Rect,
    border: f32,
    active: bool,
    carried: bool,
    response: &egui::Response,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let theme = state.theme();
    let metrics = &theme.metrics;
    let tab = &state.win().tabs[index];
    // What the tab *is*, and what it is *drawn as*. `rect` is the whole of it,
    // which is what the pointer was tested against; the border along its right
    // is left unpainted, so the bar's own colour shows through it and it reads
    // as the gap between two tabs — see the top of `ui`. They are the same
    // rectangle while the window floats, where the gap is real bar.
    let face = Rect::from_min_max(rect.min, Pos2::new(rect.right() - border, rect.bottom()));
    let cx = super::Ctx {
        state,
        tab: Some(tab.id),
        is_active_tab: false,
    };
    let title = tab.content.title(&cx);
    let dirty = tab.content.is_dirty(&cx);
    let rounding = metrics.top_rounding(metrics.tab_rounding);

    // The panel shape. Every tab has one: an inactive tab used to be a bare
    // name on the bar, separated from its neighbours by a hairline — and a tab
    // with no name yet, or one squeezed past the width that fits a name, was
    // then nothing at all until the pointer found it.
    //
    // Three shades, and they are one ladder from the bar to the document: the
    // bar, then an inactive tab part of the way to the document, then the
    // active tab, which is the document and a hair over. Each step is small — what says which
    // tab you are in is the shape and the highlight along its top, not how
    // bright it is — and the ladder is stated as a walk towards `bg` rather
    // than as a lift towards white, so it runs the same way in a light scheme,
    // where the document is the brightest thing on the screen too.
    if active || carried {
        if carried {
            // Lifted: a shadow around it, so it reads as being above the row
            // it came out of rather than as having changed colour. Centred and
            // in the shade every raised surface here is drawn with
            // (`ui::shadow`), so a carried tab is lit the same way a popup is.
            //
            // A hard edge a point out rather than that shadow's blur, and this
            // is the one place that differs on purpose: the tab is lifted
            // within its own row, not raised over the page, and the picture
            // the compositor carries it in is only `ghost_image::PAD` points
            // bigger than the tab — a blur that reached further would be cut
            // off at the buffer's edge the moment the tab left the window,
            // which is exactly where the drawing must not change.
            painter.rect_filled(
                face.expand(1.0),
                rounding,
                Color32::from_black_alpha(crate::ui::RAISED_ALPHA),
            );
        }
        // The document's colour, lit by a hair. The tab you are in and the text
        // under it are one surface — that is the whole of the shape, and the
        // hairline along the bar is broken at this tab to say so — but the tab
        // is also the thing in force on a bar of things that are not, and at
        // exactly `bg` it says so only by its outline.
        //
        // So: a lift small enough that the edge it puts across the top of the
        // document is a highlight rather than a seam. At six percent it was a
        // seam — a strip that read as bar left showing between the tab and the
        // first line — and half of that is the most this can take. Towards
        // white rather than towards the text, because "lit" has to mean lit in
        // a light scheme too, where a step towards the text darkens.
        // The page the tab opens onto is the color scheme's.
        let page = state.scheme().globals().background;
        painter.rect_filled(face, rounding, page.lerp_to_gamma(Color32::WHITE, 0.03));
        // The line along the top that says which tab you are in: the accent,
        // most of the way back towards the tab's own colour. The accent at full
        // strength is a sky-blue stripe on a bar of grey names and reads as a
        // warning; a third of the way there is the same colour saying the same
        // thing quietly, and it is still the accent — it moves when
        // `colors.json` moves it, rather than being a grey that happens to sit
        // where the accent used to.
        // Only in the group worked in, where the window has several.
        if carried || tab.group == state.win().group() {
            painter.rect_filled(
                Rect::from_min_size(face.left_top(), Vec2::new(face.width(), 2.0)),
                metrics.top_rounding(metrics.tab_rounding),
                page.lerp_to_gamma(theme.accent, 0.35),
            );
        }
    } else {
        painter.rect_filled(
            face,
            rounding,
            match response.hovered() || state.win().chosen.contains(&tab.id) {
                true => theme.chrome_active,
                // Most of the way from the bar to the document, which is where
                // a tab not in force belongs: enough of a box to be plainly one
                // and to be clicked at, and still short of the tab that *is*
                // the document.
                false => theme.tabbar.lerp_to_gamma(theme.bg, 0.6),
            },
        );
    }

    // The close affordance sits a padding in from the tab's right edge, and the
    // name stops a padding short of it — the same number on both sides of it,
    // and no reserve wider than the thing reserved.
    //
    // That number is measured to the *square*, which is a little larger than
    // the dot or the cross drawn in the middle of it, so the mark ends up
    // looking further from the edge than the number says. `tab_padding` is
    // wider on the left than on the right to answer it: what the eye compares
    // is the name's inset against the mark's, and those two are equal only when
    // the numbers behind them are not.
    //
    // Its middle is the middle of the tab's *content* — the box `tab_padding`
    // leaves inside the face — and not the middle of the face itself. That is
    // what lets the name and the mark be nudged off centre together: a taller
    // top padding than bottom drops the pair towards the tab's lower edge,
    // where the tab meets the document, and a tab whose name rides low against
    // that seam reads as attached to the page rather than floating in the bar.
    // Centring on the face instead ignored the padding entirely, so the only
    // way to move the name was to move the whole strip.
    //
    // It used to be offset up by half `tabbar_padding` to sit on the unpadded
    // bar's centre instead, which left every dirty dot and close cross floating
    // a point and a half above the middle of its own tab.
    let content_y = face.top()
        + metrics.tab_padding.top
        + (face.height() - metrics.tab_padding.vertical()) * 0.5;
    let close_center =
        Pos2::new(face.right() - metrics.tab_padding.right - metrics.tab_close_button * 0.5, content_y);
    // Two rects around the same centre: the one the affordance is *drawn* in,
    // which is what the name has to stop short of, and the slightly larger one
    // the pointer is tested against. The name used to stop short of the hit
    // box, which is 3 points wider than anything ever drawn in it — so every
    // tab lost 1.5 points of its title to a target nobody can see, and the
    // `reserved` width the strip is laid out with was quietly a lie.
    let close_box = Rect::from_center_size(close_center, Vec2::splat(metrics.tab_close_button));
    let close_hit = Rect::from_center_size(close_center, Vec2::splat(metrics.tab_close_button + 3.0));
    // And never while the tab is in the pointer's hand: a carried tab travels
    // *under* the pointer, so the cross would light up under it for the whole
    // drag and offer a click that the button being down makes impossible.
    let close_hovered = !carried
        && ui
            .input(|i| i.pointer.hover_pos())
            .map(|p| close_hit.contains(p) && clip.contains(p))
            .unwrap_or(false);

    if face.width() >= NAMED {
        let label_rect = Rect::from_min_max(
            face.left_top() + Vec2::new(metrics.tab_padding.left, metrics.tab_padding.top),
            Pos2::new(
                close_box.left() - metrics.tab_padding.right,
                face.bottom() - metrics.tab_padding.bottom,
            ),
        );
        // The same middle the cross beside it is on, so a tab's name, its close
        // cross and the buttons at the end of the bar all sit on one line.
        super::ink::caption(
            &painter.with_clip_rect(label_rect.intersect(clip)),
            Pos2::new(label_rect.left(), close_center.y),
            egui::Align::Min,
            &title,
            font,
            if active { state.scheme().globals().foreground } else { theme.text_dim },
        );
    }

    // A dot while dirty, an × on hover — and the × wins, because a dirty tab
    // is the one you most need to be able to close.
    //
    // The two take turns in one place, so they have to land in the same place:
    // a cross that sits a pixel above the dot it replaced reads as the tab
    // twitching under the pointer. `ink::mark` centres the glyph on its own ink
    // rather than on its line box, which is a taller thing than the mark drawn
    // in it and is what put the two a pixel apart.
    // The tabs chosen together are lit along the bottom, the one in front too.
    if state.win().chosen.contains(&tab.id) {
        painter.rect_filled(Rect::from_min_max(Pos2::new(face.left(), face.bottom() - 2.0), face.max), 0.0, theme.accent);
    }
    // A pinned tab has its pin where the others have a cross.
    let mark = if tab.is_pinned { super::icon::PIN } else { super::icon::CLOSE };
    if close_hovered {
        painter.rect_filled(
            close_hit,
            metrics.rounding(metrics.row_rounding),
            theme.chrome_active,
        );
        super::ink::mark(painter, close_center, mark, metrics.tab_close_size, theme.text);
    } else if dirty {
        painter.circle_filled(close_center, 3.5, theme.accent);
    } else if (tab.is_pinned || response.hovered()) && face.width() >= NAMED {
        // The dim cross the rest of the tab's hover brings up, but only while
        // the tab is wide enough to have a name beside it. Squeezed past that
        // the tab *is* the close box: a cross appearing the moment the pointer
        // crosses any part of it is a tab that turns into a delete button under
        // the pointer, and the click that was meant to select it lands a pixel
        // from the one that closes it. So a squeezed tab shows the cross only
        // when the pointer is actually on the cross, where the plate behind it
        // says what a click will do.
        // On the tab in force it sits on the color scheme's page.
        let dim = match active {
            true => state.scheme().globals().gutter_foreground,
            false => theme.text_dim,
        };
        super::ink::mark(painter, close_center, mark, metrics.tab_close_size, dim);
    }

    if let Some(hover) = tab.content.tooltip(&cx) {
        super::tooltip::on(state, response, hover);
    }

    // Let go of after choosing, it was held and not clicked.
    let is_choosing = ui.data(|d| d.get_temp::<TabId>(ui.scope_id().with(CHOOSING))).is_some();
    if response.clicked() && !is_choosing {
        if close_hovered && tab.is_pinned {
            actions.extend(crate::keymap::Command::ToggleTabPin.to_action_for(state, &Target::Tab(index)));
        } else if close_hovered {
            actions.push(Action::CloseTab(index));
        } else {
            actions.push(Action::SelectTab(index));
        }
    }

    actions
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    /// The desktop carries it from here on: nothing was let go of in the
    /// window it left, so no window opens and the tab or row stays.
    #[test]
    fn a_drag_handed_to_the_desktop_ends_here_and_does_nothing() {
        use crate::state::action::Action;
        use egui::{Event, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
        let (w, _rx) = crate::workers::Workers::new();
        for held in ["a.rs", "dragged.rs"] {
            let mut state = crate::state::AppState::default();
            let root = std::path::PathBuf::from("/dragged");
            state.apply(Action::ShowTreeRoot { path: root.clone(), window: None, reveal: None }, &w);
            let entry = crate::state::filetree::FsEntry { path: root.join("a.rs"), name: "a.rs".into(), is_dir: false, is_link: false };
            let listing = crate::state::filetree::DirListing { entries: vec![std::sync::Arc::new(entry)], ..Default::default() };
            state.apply(Action::DirListed { path: root.clone(), listing }, &w);
            for name in ["other.rs", "dragged.rs"] {
                state.apply(Action::FileLoaded { path: root.join(name), text: "text".into(), disk: None }, &w);
            }
            let ctx = egui::Context::default();
            crate::ui::icon::install(&ctx, &Default::default(), &[]);
            let clock = std::cell::Cell::new(0.0);
            let frame = |state: &mut crate::state::AppState, events: Vec<Event>| {
                clock.set(clock.get() + 0.1);
                state.sync_tree_rows();
                state.sync_tab_labels();
                let raw = egui::RawInput { time: Some(clock.get()), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0))), events, ..Default::default() };
                let mut actions = Vec::new();
                let out = crate::testing::frame(&ctx, raw, |ui| actions.extend(crate::ui::render(state, ui)));
                for action in actions {
                    state.apply(action, &w);
                }
                out.shapes.into_iter().filter_map(|shape| match shape.shape {
                    egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos + text.galley.size() * 0.5)),
                    _ => None,
                }).collect::<Vec<_>>()
            };
            frame(&mut state, vec![]);
            let shown = frame(&mut state, vec![]);
            let at = shown.iter().find(|(text, _)| text == held).unwrap_or_else(|| panic!("no {held}: {shown:?}")).1;
            let ctrl = if cfg!(target_os = "macos") { Modifiers::ALT } else { Modifiers { ctrl: true, command: true, ..Default::default() } };
            let ghost = || ctx.data(|d| d.get_temp::<crate::ui::Ghost>(crate::ui::ghost_id()));

            frame(&mut state, vec![Event::PointerMoved(at), Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]);
            frame(&mut state, vec![Event::PointerMoved(at + vec2(30.0, 0.0)), Event::ModifiersChanged(ctrl)]);
            frame(&mut state, vec![Event::PointerMoved(pos2(-50.0, 300.0))]);
            assert!(ghost().is_some_and(|ghost| ghost.hand_over), "{held}");

            ctx.data_mut(|d| d.remove::<crate::ui::Ghost>(crate::ui::ghost_id()));
            state.apply(Action::Carrying(None), &w);
            crate::ui::handed_over_drag_of(&ctx, egui::ViewportId::ROOT);
            for _ in 0..3 {
                frame(&mut state, vec![]);
                assert!(ghost().is_none() && state.carrying().is_none() && !state.dropped_waiting(), "{held}");
            }
            // The pointer back over the window, and the next press is a new one.
            frame(&mut state, vec![Event::PointerMoved(at)]);
            assert_eq!((state.windows().len(), state.win().tabs.len()), (1, 2), "{held}");
        }
    }

    /// The tab in front stays on screen as the window is made narrower, unless
    /// the strip had been slid away from it.
    #[test]
    fn a_narrower_window_keeps_the_active_tab_on_the_strip() {
        use crate::state::action::Action;
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        for n in 0..24 {
            state.apply(Action::FileLoaded { path: format!("/strip/a-file-{n}.rs").into(), text: "text".into(), disk: None }, &w);
        }
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let last = "a-file-23.rs";
        let shown = |state: &mut crate::state::AppState, width: f32| {
            let mut at = None;
            for _ in 0..30 {
                state.sync_tab_labels();
                let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 600.0))), ..Default::default() };
                let mut actions = Vec::new();
                let out = crate::testing::frame(&ctx, raw, |ui| actions.extend(crate::ui::render(state, ui)));
                for action in actions {
                    state.apply(action, &w);
                }
                at = out.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == last && text.pos.y < 60.0 => Some((text.pos.x, shape.clip_rect)),
                    _ => None,
                });
            }
            at.is_some_and(|(x, clip)| clip.is_positive() && x >= clip.left() && x < width)
        };
        assert!(shown(&mut state, 1400.0));
        assert!(shown(&mut state, 700.0), "narrower");
        state.apply(Action::ScrollTabs { group: Default::default(), dx: -100_000.0 }, &w);
        assert!(!shown(&mut state, 700.0));
        assert!(!shown(&mut state, 600.0), "slid away from by hand");
    }

    /// A tab held still chooses the ones the pointer goes over, and letting go
    /// brings their menu; one moved at once is dragged as ever.
    #[test]
    fn holding_a_tab_chooses_those_the_pointer_goes_over() {
        use crate::state::action::Action;
        use egui::{Event, Modifiers, PointerButton, Pos2, Rect, vec2};
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        state.menus.tab = crate::user::menus::parse(crate::user::menus::MenuId::Tab.default_json(), "test", &mut Vec::new()).unwrap();
        for name in ["a.rs", "b.rs", "c.rs", "d.rs"] {
            state.apply(Action::FileLoaded { path: format!("/held/{name}").into(), text: "text".into(), disk: None }, &w);
        }
        let ids: Vec<_> = state.win().tabs.iter().map(|tab| tab.id).collect();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let clock = std::cell::Cell::new(0.0);
        let frame = |state: &mut crate::state::AppState, events: Vec<Event>| {
            clock.set(clock.get() + 0.1);
            state.sync_tab_labels();
            let raw = egui::RawInput { time: Some(clock.get()), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0))), events, ..Default::default() };
            let mut actions = Vec::new();
            let out = crate::testing::frame(&ctx, raw, |ui| actions.extend(crate::ui::render(state, ui)));
            for action in actions {
                state.apply(action, &w);
            }
            out.shapes.into_iter().filter_map(|shape| match shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos + text.galley.size() * 0.5)),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let button = |pos: Pos2, pressed: bool| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        // The strip slides its tabs into place.
        (0..5).for_each(|_| drop(frame(&mut state, vec![])));
        let shown = frame(&mut state, vec![]);
        let at = |shown: &[(String, Pos2)], name: &str| shown.iter().find(|(text, _)| text == name).unwrap_or_else(|| panic!("no {name}: {shown:?}")).1;
        let (b, c, d) = (at(&shown, "b.rs"), at(&shown, "c.rs"), at(&shown, "d.rs"));

        // Let go of by now, and the window not told yet: a click, however late.
        for (tab, at) in [(1, b), (3, d)] {
            super::say_let_go(&ctx, true);
            frame(&mut state, vec![Event::PointerMoved(at), button(at, true)]);
            (0..6).for_each(|_| drop(frame(&mut state, vec![])));
            assert!(state.win().chosen.is_empty());
            frame(&mut state, vec![button(at, false)]);
            assert_eq!(state.win().active_tab, Some(tab));
            super::say_let_go(&ctx, false);
            clock.set(clock.get() + 5.0);
        }

        frame(&mut state, vec![Event::PointerMoved(b), button(b, true)]);
        assert!(state.win().chosen.is_empty(), "not yet");
        (0..6).for_each(|_| drop(frame(&mut state, vec![])));
        assert_eq!(state.win().chosen, ids[1..2]);
        // Off the strip there is nothing to choose, however far along it goes.
        for off in [b + vec2(0.0, 80.0), d + vec2(0.0, 80.0), d + vec2(400.0, 80.0), d + vec2(400.0, 0.0), c + vec2(0.0, 80.0)] {
            frame(&mut state, vec![Event::PointerMoved(off)]);
            assert_eq!(state.win().chosen, ids[1..2], "{off:?}");
        }
        // Down on one it is chosen, stays so when the pointer has left it, and is
        // left out when it comes back, the one held as any other.
        let to = |state: &mut crate::state::AppState, at: Pos2, meant: &[crate::state::tab::TabId]| {
            for by in [0.0, 3.0] {
                frame(state, vec![Event::PointerMoved(at + vec2(by, 0.0))]);
                assert_eq!(state.win().chosen, meant, "{at:?} and {by} on");
            }
        };
        to(&mut state, c, &ids[1..3]);
        to(&mut state, c + vec2(0.0, 80.0), &ids[1..3]);
        to(&mut state, c, &ids[1..2]);
        to(&mut state, b, &[]);
        to(&mut state, c, &ids[2..3]);
        to(&mut state, d, &ids[2..4]);
        to(&mut state, c, &ids[3..4]);
        to(&mut state, b, &[ids[1], ids[3]]);
        // Past c and back out of it again in one frame.
        frame(&mut state, vec![Event::PointerMoved(c), Event::PointerMoved(b)]);
        assert_eq!(state.win().chosen, [ids[2], ids[3]]);
        // Let go of now, the menu is of those and not of the one held.
        frame(&mut state, vec![button(b, false)]);
        frame(&mut state, vec![]);
        assert_eq!(state.menu.as_ref().map(|about| about.target.clone()), Some(crate::keymap::command::Target::Tabs(ids[2..4].to_vec())));
        for pressed in [true, false] {
            frame(&mut state, vec![Event::PointerMoved(b + vec2(0.0, 400.0)), button(b + vec2(0.0, 400.0), pressed)]);
        }
        state.apply(Action::ChooseTabs(Vec::new()), &w);
        clock.set(clock.get() + 5.0);
        frame(&mut state, vec![Event::PointerMoved(b), button(b, true)]);
        (0..6).for_each(|_| drop(frame(&mut state, vec![])));
        to(&mut state, c, &ids[1..3]);
        frame(&mut state, vec![button(c, false)]);
        let shown = frame(&mut state, vec![]);
        assert!(!shown.iter().any(|(text, _)| text == "New File" || text == "Undo Close Tab"), "{shown:?}");
        assert_eq!(state.win().active_tab, Some(3), "held and not clicked");
        assert_eq!(state.win().tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(), ids, "nor dragged");
        let row = at(&shown, "Close");
        for pressed in [true, false] {
            frame(&mut state, vec![Event::PointerMoved(row), button(row, pressed)]);
        }
        assert_eq!(state.win().tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(), [ids[0], ids[3]]);
        assert!(state.win().chosen.is_empty());

        (0..5).for_each(|_| drop(frame(&mut state, vec![])));
        let shown = frame(&mut state, vec![]);
        let (a, d) = (at(&shown, "a.rs"), at(&shown, "d.rs"));
        frame(&mut state, vec![Event::PointerMoved(a), button(a, true)]);
        for step in [10.0, 60.0, d.x - a.x + 40.0] {
            (0..3).for_each(|_| drop(frame(&mut state, vec![Event::PointerMoved(a + vec2(step, 0.0))])));
        }
        frame(&mut state, vec![button(d, false)]);
        assert_eq!(state.win().tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(), [ids[3], ids[0]], "dragged");
        assert!(state.win().chosen.is_empty());

        // And when a late frame has the press and the first of the way together.
        clock.set(clock.get() + 5.0);
        (0..5).for_each(|_| drop(frame(&mut state, vec![])));
        frame(&mut state, vec![Event::PointerMoved(a), button(a, true), Event::PointerMoved(a + vec2(10.0, 0.0))]);
        clock.set(clock.get() + 1.0);
        (0..3).for_each(|_| drop(frame(&mut state, vec![Event::PointerMoved(d + vec2(40.0, 0.0))])));
        frame(&mut state, vec![button(d, false)]);
        assert_eq!(state.win().tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(), [ids[0], ids[3]], "dragged back");
        assert!(state.win().chosen.is_empty());
    }

    /// Those chosen together are in the hand together, along the strip and off it,
    /// and lie in the order they had when they are let go of.
    #[test]
    fn all_the_tabs_dragged_are_drawn() {
        use crate::state::action::Action;
        use egui::{Event, Modifiers, PointerButton, Pos2, Rect, vec2};
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        let names = ["a.rs", "b.rs", "c.rs", "d.rs", "e.rs"];
        for name in names {
            state.apply(Action::FileLoaded { path: format!("/together/{name}").into(), text: "text".into(), disk: None }, &w);
        }
        let ids: Vec<_> = state.win().tabs.iter().map(|tab| tab.id).collect();
        let ctx = egui::Context::default();
        crate::ui::icon::install(&ctx, &Default::default(), &[]);
        let clock = std::cell::Cell::new(0.0);
        let frame = |state: &mut crate::state::AppState, events: Vec<Event>| -> Vec<(String, Pos2)> {
            clock.set(clock.get() + 0.1);
            state.sync_tab_labels();
            let raw = egui::RawInput { time: Some(clock.get()), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0))), events, ..Default::default() };
            let mut actions = Vec::new();
            let out = crate::testing::frame(&ctx, raw, |ui| actions.extend(crate::ui::render(state, ui)));
            for action in actions {
                state.apply(action, &w);
            }
            out.shapes.into_iter().filter_map(|shape| match shape.shape {
                egui::Shape::Text(text) if names.contains(&text.galley.text()) => Some((text.galley.text().to_owned(), text.pos + text.galley.size() * 0.5)),
                _ => None,
            }).collect()
        };
        let button = |pos: Pos2, pressed: bool| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let at = |shown: &[(String, Pos2)], name: &str| {
            let places: Vec<Pos2> = shown.iter().filter(|(text, _)| text == name).map(|(_, pos)| *pos).collect();
            assert_eq!(places.len(), 1, "{name} is drawn once: {shown:?}");
            places[0]
        };
        (0..5).for_each(|_| drop(frame(&mut state, vec![])));
        let shown = frame(&mut state, vec![]);
        let (b, d, row) = (at(&shown, "b.rs"), at(&shown, "d.rs"), at(&shown, "a.rs").y);
        let apart = at(&shown, "b.rs").x - at(&shown, "a.rs").x;
        state.apply(Action::ChooseTabs(vec![ids[1], ids[3]]), &w);

        // Held by the second of them, and taken along the strip.
        frame(&mut state, vec![Event::PointerMoved(d), button(d, true)]);
        let mut shown = Vec::new();
        for step in [-10.0, -20.0, -20.0, -20.0] {
            shown = frame(&mut state, vec![Event::PointerMoved(d + vec2(step, 0.0))]);
        }
        let (first, held) = (at(&shown, "b.rs"), at(&shown, "d.rs"));
        // Names of one length are not quite as wide as each other.
        let is_beside = |first: Pos2, held: Pos2| (held.x - first.x - apart).abs() < 2.0 && held.y == first.y;
        assert!(held == Pos2::new(d.x - 20.0, row) && is_beside(first, held), "side by side: {first:?} {held:?}");
        // All the way to the left, both of them go.
        for _ in 0..6 {
            shown = frame(&mut state, vec![Event::PointerMoved(Pos2::new(b.x - apart, row))]);
        }
        names.iter().for_each(|name| _ = at(&shown, name));
        let strip = |state: &crate::state::AppState| state.win().tabs.iter().map(|tab| tab.id).collect::<Vec<_>>();
        assert_eq!(strip(&state), [ids[1], ids[3], ids[0], ids[2], ids[4]]);
        // And off it, both with the pointer.
        let off = Pos2::new(450.0, 300.0);
        (0..2).for_each(|_| shown = frame(&mut state, vec![Event::PointerMoved(off)]));
        let (first, held) = (at(&shown, "b.rs"), at(&shown, "d.rs"));
        assert!((held.x - off.x).abs() < apart && (held.y - off.y).abs() < 20.0, "{held:?}");
        assert!(is_beside(first, held), "{first:?} {held:?}");
        // Back, past the others to the right, and let go of.
        for _ in 0..6 {
            frame(&mut state, vec![Event::PointerMoved(Pos2::new(d.x + apart * 2.0, row))]);
        }
        frame(&mut state, vec![button(Pos2::new(d.x + apart * 2.0, row), false)]);
        assert_eq!(strip(&state), [ids[0], ids[2], ids[4], ids[1], ids[3]]);
        assert_eq!(state.win().chosen, [ids[1], ids[3]], "to be moved again");
        (0..5).for_each(|_| shown = frame(&mut state, vec![]));
        names.iter().for_each(|name| _ = at(&shown, name));
    }

    /// Along the strip however fast, and never beside it.
    #[test]
    fn a_quick_pointer_goes_over_what_is_between() {
        let tab = egui::Rect::from_min_max(egui::pos2(100.0, 0.0), egui::pos2(200.0, 30.0));
        let crosses = |from: (f32, f32), to: (f32, f32)| super::crosses(from.into(), to.into(), tab);
        assert!(crosses((0.0, 10.0), (900.0, 10.0)) && crosses((900.0, 5.0), (0.0, 25.0)));
        assert!(crosses((150.0, 90.0), (150.0, 10.0)) && crosses((150.0, 10.0), (150.0, 10.0)));
        assert!(!crosses((0.0, 40.0), (900.0, 40.0)) && !crosses((0.0, 10.0), (90.0, 10.0)));
        assert!(!crosses((0.0, 10.0), (110.0, 200.0)) && !crosses((250.0, 10.0), (250.0, 10.0)));
    }
}
